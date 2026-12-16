use garcon_eval_protocol::*;
use serde_json::json;
#[cfg(unix)]
use std::{
    io::{Read, Write},
    process::{Child, Command as Process, Stdio},
};
#[cfg(unix)]
const ID: &str = "0123456789abcdef0123456789abcdef";
#[cfg(unix)]
struct Worker(Child, u32);
#[cfg(unix)]
impl Worker {
    fn new(profile: Profile) -> Self {
        let mut child = Process::new(garcon_cases::evaluation_host())
            .arg(garcon_eval_client::WORKER_ARG)
            .env_clear()
            .env("EVAL_PARENT", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let h = header(profile, ID);
        child.stdin.as_mut().unwrap().write_all(&h).unwrap();
        let mut echo = [0; HEADER_LEN];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut echo)
            .unwrap();
        assert_eq!(echo, h);
        Self(child, 0)
    }
    fn send(&mut self, body: Command) -> Event {
        self.1 += 1;
        let b = encode(
            &Packet {
                revision: REVISION,
                pass_id: ID.into(),
                sequence: self.1,
                body,
            },
            BEGIN_LIMIT,
        )
        .unwrap();
        let stdin = self.0.stdin.as_mut().unwrap();
        stdin.write_all(&(b.len() as u32).to_be_bytes()).unwrap();
        stdin.write_all(&b).unwrap();
        let stdout = self.0.stdout.as_mut().unwrap();
        let mut len = [0; 4];
        stdout.read_exact(&mut len).unwrap();
        let mut buf = vec![0; u32::from_be_bytes(len) as usize];
        stdout.read_exact(&mut buf).unwrap();
        let packet: Packet<Event> = decode(&buf, FRAME_LIMIT).unwrap();
        assert_eq!(packet.sequence, self.1);
        packet.body
    }
    fn end(mut self) {
        assert_eq!(self.send(Command::End {}), Event::Closed {});
        assert!(self.0.wait().unwrap().success());
        let mut rest = vec![];
        self.0
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut rest)
            .unwrap();
        assert!(rest.is_empty())
    }
}
#[cfg(windows)]
struct Worker(Box<dyn EvaluatorPass>);
#[cfg(windows)]
impl Worker {
    fn new(profile: Profile) -> Self {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        Self(garcon_eval_client::open(profile, deadline, Default::default()).unwrap())
    }
    fn send(&mut self, body: Command) -> Event {
        self.0.advance(body).unwrap()
    }
    fn end(self) {
        self.0.close().unwrap()
    }
}
impl Worker {
    fn start(&mut self, source: &str) -> Event {
        self.send(Command::Begin {
            input: Box::new(PassInput::Interactive {
                libraries: vec![],
                source: source.into(),
                args: json!({}),
                persist: Some(json!({})),
            }),
        })
    }
}
fn run(source: &str) -> Event {
    let mut w = Worker::new(Profile::Interactive);
    let event = w.start(source);
    w.end();
    event
}
#[test]
fn returns() {
    for (source, silent, value) in [
        ("pass", true, json!(null)),
        ("if True: return", true, json!(null)),
        ("return None", false, json!(null)),
        (
            "def f():\n    return '''a\nb'''\nreturn [f(), [], {}]",
            false,
            json!(["a\nb", [], {}]),
        ),
    ] {
        assert_eq!(
            run(source),
            Event::Finished {
                output: Box::new(PassOutput::Interactive {
                    silent,
                    value,
                    persist: Some(json!({}))
                })
            },
            "{source}"
        )
    }
}
#[test]
fn rejects() {
    for source in [
        "import asyncio",
        "persist = {}",
        "return _g_export(1)",
        "len = 1",
        "return [None]",
        "return 2**80",
        "x=[]\nx.append(x)\nreturn x",
        "return hash(3)",
        "def f(a):\n    return a\nreturn f(**{'a': 1})",
        "return dict(**{'a': 1})",
        "d = {}\nd.update(**{'a': 1})",
    ] {
        assert!(matches!(run(source), Event::Failed { .. }), "{source}")
    }
    for (source, line, column) in [
        ("return tickets.create((title)='Synthetic')", 1, 23),
        ("return start_chat((prompt)='Review')", 1, 19),
        (
            "tickets.create('ok')\nif False:\n    start_chat((prompt)='Review')",
            3,
            16,
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                &event,
                Event::Failed { diagnostic }
                    if diagnostic.code == DiagnosticCode::Syntax
                        && (diagnostic.line, diagnostic.column) == (line, column)
            ),
            "{source}: {event:?}"
        );
    }
    assert!(matches!(
        run("return ['abc' * 1024] * 40"),
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::DataLimit,
                ..
            }
        }
    ))
}
#[test]
fn script() {
    let mut w = Worker::new(Profile::Interactive);
    let e = w.start("persist['seen']=True\nreturn list_chats(limit=2)");
    assert!(
        matches!(&e,Event::Call{request} if request.line==2&&request.args==[Argument::Data{value:json!({"limit":2})}]),
        "{e:?}"
    );
    assert_eq!(
        w.send(Command::Reply {
            call: 1,
            value: HostValue::Data { value: json!([]) }
        }),
        Event::Finished {
            output: Box::new(PassOutput::Interactive {
                silent: false,
                value: json!([]),
                persist: Some(json!({"seen":true}))
            })
        }
    );
    w.end()
}
#[test]
fn workflow() {
    let mut w = Worker::new(Profile::Workflow);
    let source = "from util import label\na = agent(name='a',prompt=label())\nasync def run(wf, inputs):\n    return await wf.run(a, {})\nworkflow(name='w',run=run)";
    let mut e = w.send(Command::Begin {
        input: Box::new(PassInput::Workflow {
            entry: "other.py".into(),
            bundle: Bundle::from([
                ("other.py".into(), source.into()),
                ("util.py".into(), "def label(): return 'task'".into()),
            ]),
            inputs: json!({}),
            run_id: "run".into(),
        }),
    });
    for (call, value) in [
        (
            1,
            HostValue::Ref {
                key: "action".into(),
            },
        ),
        (2, HostValue::Ack {}),
        (3, HostValue::Ref { key: "root".into() }),
    ] {
        assert!(
            matches!(&e,Event::Call{request} if request.call==call),
            "{call} {e:?}"
        );
        e = w.send(Command::Reply { call, value });
    }
    assert!(
        matches!(&e,Event::Call{request} if request.receiver.as_deref()==Some("root")),
        "{e:?}"
    );
    assert_eq!(
        w.send(Command::Park { call: 4 }),
        Event::Waiting { pending: vec![4] }
    );
    assert_eq!(
        w.send(Command::Resolve {
            call: 4,
            value: HostValue::Data { value: json!("ok") }
        }),
        Event::Finished {
            output: Box::new(PassOutput::Workflow { value: json!("ok") })
        }
    );
    w.end()
}
#[test]
fn persisted_root_and_ticket_clear() {
    assert!(matches!(
        run("prior=persist; persist={}; persist=prior"),
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::InvalidPersist,
                ..
            }
        }
    ));
    let mut w = Worker::new(Profile::Interactive);
    let event = w.start(
        "patch = {'assignee': tickets.clear, 'parent_id': tickets.clear}\ntickets.update('T1', 1, patch=patch)\nreturn patch['assignee'] is tickets.clear and patch['parent_id'] is tickets.clear",
    );
    assert!(
        matches!(
            &event,
            Event::Call { request }
                if request.args == [Argument::Patch {
                    value: json!({"ticket_id": "T1", "expected_revision": 1, "patch": {}}),
                    clear: vec!["assignee".into(), "parent_id".into()],
                }]
        ),
        "{event:?}"
    );
    let finished = w.send(Command::Reply {
        call: 1,
        value: HostValue::Data { value: json!({}) },
    });
    assert!(
        matches!(
            &finished,
            Event::Finished { output }
                if matches!(output.as_ref(), PassOutput::Interactive { value, .. } if value == &json!(true))
        ),
        "{finished:?}"
    );
    w.end();
}
#[test]
fn emit() {
    let mut w = Worker::new(Profile::EmitOnly);
    let e = w.send(Command::Begin {
        input: Box::new(PassInput::EmitOnly {
            source: "emit_signal('found',str(1),{'n':1})".into(),
        }),
    });
    assert!(
        matches!(&e,Event::Call{request} if request.method==Method::Emit{}&&request.args.len()==3),
        "{e:?}"
    );
    assert_eq!(
        w.send(Command::Reply {
            call: 1,
            value: HostValue::Ack {}
        }),
        Event::Finished {
            output: Box::new(PassOutput::EmitOnly {})
        }
    );
    w.end()
}
#[test]
fn branch_scope() {
    for body in [
        "return wf",
        "values = [wf]",
        "async def other(branch): return await wf.run(a,{})",
        "x = wf.run",
        "await wf.parallel({'x':wf})",
    ] {
        let mut w = Worker::new(Profile::Inspect);
        let e = w.send(Command::Begin {
            input: Box::new(PassInput::Inspect {
                entry: "workflow.py".into(),
                bundle: Bundle::from([(
                    "workflow.py".into(),
                    format!("async def run(wf, inputs):\n    {body}\nworkflow(name='w',run=run)"),
                )]),
            }),
        });
        assert!(
            matches!(
                e,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{body} {e:?}"
        );
        w.end()
    }
}
#[test]
fn parallel_waits_and_checkpoint_projection() {
    let mut worker = Worker::new(Profile::Workflow);
    let source = "async def run(wf, inputs):
    async def read(branch):
        return await branch.checkpoint('chat')
    return await wf.parallel({'second':read,'first':read})
workflow(name='w',run=run)";
    let event = worker.send(Command::Begin {
        input: Box::new(PassInput::Workflow {
            entry: "workflow.py".into(),
            bundle: Bundle::from([("workflow.py".into(), source.into())]),
            inputs: json!({}),
            run_id: "run".into(),
        }),
    });
    assert!(matches!(event, Event::Call { .. }), "{event:?}");
    for (call, value) in [
        (1, HostValue::Ack {}),
        (2, HostValue::Ref { key: "root".into() }),
        (
            3,
            HostValue::Refs {
                keys: vec!["a".into(), "b".into()],
            },
        ),
    ] {
        let event = worker.send(Command::Reply { call, value });
        assert!(matches!(event, Event::Call { .. }), "{event:?}");
    }
    let e = worker.send(Command::Park { call: 4 });
    assert!(
        matches!(&e,Event::Call{request} if request.receiver.as_deref()==Some("b")),
        "{e:?}"
    );
    assert_eq!(
        worker.send(Command::Park { call: 5 }),
        Event::Waiting {
            pending: vec![4, 5]
        }
    );
    for (call, done) in [(5, 6), (4, 7)] {
        let event = worker.send(Command::Resolve {
            call,
            value: HostValue::Checkpoint {
                value: None,
                key: format!("opaque{call}"),
                display: format!("point{call}"),
            },
        });
        assert!(
            matches!(&event,Event::Call{request} if request.method==Method::BranchDone{}),
            "{event:?}"
        );
        let event = worker.send(Command::Reply {
            call: done,
            value: HostValue::Ack {},
        });
        if call == 5 {
            assert_eq!(event, Event::Waiting { pending: vec![4] })
        } else {
            assert_eq!(
                event,
                Event::Finished {
                    output: Box::new(PassOutput::Workflow {
                        value: json!({"first":{"$checkpoint":"point4"},"second":{"$checkpoint":"point5"}})
                    })
                }
            )
        }
    }
    worker.end()
}
#[test]
fn diagnostics_stay_in_user_source() {
    for (source, code, line) in [
        ("chat_id()\nif 'private'", DiagnosticCode::Syntax, 2),
        ("n = 1\nreturn 'private'[500]", DiagnosticCode::Runtime, 2),
    ] {
        let event = run(source);
        assert!(
            matches!(&event,Event::Failed{diagnostic} if diagnostic.line==line && diagnostic.code==code && !diagnostic.message.contains("private")),
            "{event:?}"
        );
    }
    let mut w = Worker::new(Profile::Inspect);
    let e = w.send(Command::Begin {
        input: Box::new(PassInput::Inspect {
            entry: "workflow.py".into(),
            bundle: Bundle::from([
                ("workflow.py".into(), "import util".into()),
                ("util.py".into(), "x = 1\nimport asyncio".into()),
            ]),
        }),
    });
    assert!(
        matches!(&e,Event::Failed{diagnostic} if diagnostic.file=="util.py"&&diagnostic.line==2),
        "{e:?}"
    );
    w.end()
}
fn inspect(entry: &str, bundle: Bundle) -> Event {
    let mut w = Worker::new(Profile::Inspect);
    let e = w.send(Command::Begin {
        input: Box::new(PassInput::Inspect {
            entry: entry.into(),
            bundle,
        }),
    });
    w.end();
    e
}
#[test]
fn inspection_requires_a_bound_entry_coroutine() {
    for definition in [
        "run=None",
        "def run(wf,inputs): return 1",
        "async def run(wf): return 1",
        "async def run(wf,inputs,other): return 1",
        "async def run(wf,inputs=None): return 1",
        "async def outer(wf,inputs):\n    async def run(branch,item): return 1",
        "async def run(wf,inputs): return 1\nrun=None",
    ] {
        let e = inspect(
            "work.py",
            Bundle::from([(
                "work.py".into(),
                format!("{definition}\nworkflow(name='test',run=run)"),
            )]),
        );
        assert!(
            matches!(
                e,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{definition} {e:?}"
        );
    }
}
#[test]
fn long_paths_map_to_the_exact_manifest_source() {
    let prefix = "m".repeat(300);
    let entry = format!("{}.py", "e".repeat(509));
    for suffix in ["a", "b"] {
        let name = format!("{prefix}{suffix}");
        let path = format!("{name}.py");
        for (source, code) in [
            ("x=0\ny=1/x", DiagnosticCode::Runtime),
            ("x=0\ny=)", DiagnosticCode::Syntax),
        ] {
            let mut bundle = Bundle::from([
                (
                    entry.clone(),
                    format!(
                        "import {prefix}a\nimport {prefix}b\nasync def run(wf,inputs): return 1\nworkflow(name='test',run=run)"
                    ),
                ),
                (format!("{prefix}a.py"), "x=1".into()),
                (format!("{prefix}b.py"), "x=2".into()),
            ]);
            bundle.insert(path.clone(), source.into());
            let e = inspect(&entry, bundle);
            assert!(
                matches!(&e,Event::Failed{diagnostic} if diagnostic.file==path&&diagnostic.line==2&&diagnostic.code==code),
                "{e:?}"
            );
        }
    }
    let e = inspect(
        &entry,
        Bundle::from([(
            entry.clone(),
            "async def run(wf, inputs): return 1\nworkflow(name='entry',run=run)".into(),
        )]),
    );
    assert!(
        matches!(&e,Event::Call{request} if request.file==entry&&request.line==2),
        "{e:?}"
    );
}
#[test]
fn modulo_preserves_arithmetic_and_rejects_object_formatting() {
    let event = run("return [i % 2 for i in range(4)]");
    assert!(
        matches!(&event,Event::Finished{output} if matches!(output.as_ref(),PassOutput::Interactive{value,..} if *value==json!([0,1,0,1]))),
        "{event:?}"
    );
    for source in [
        "fmt = '%s'\nreturn fmt % tickets.clear",
        "fmt = '%s'\nfmt %= tickets.clear\nreturn fmt",
    ] {
        assert!(matches!(run(source), Event::Failed { .. }));
    }
}
fn workflow_pass(profile: Profile, source: &str) -> (Worker, Event) {
    let mut worker = Worker::new(profile);
    let entry = "main.py".to_string();
    let bundle = Bundle::from([(entry.clone(), source.into())]);
    let input = if profile == Profile::Inspect {
        PassInput::Inspect { entry, bundle }
    } else {
        PassInput::Workflow {
            entry,
            bundle,
            inputs: json!({}),
            run_id: "run".into(),
        }
    };
    let e = worker.send(Command::Begin {
        input: Box::new(input),
    });
    (worker, e)
}
#[test]
fn package_import_and_large_bundled_text() {
    let mut w = Worker::new(Profile::Inspect);
    let source = "from lib.helpers import title\nwriter = agent(name='write', prompt=bundled_text('prompts/write.md'))\nasync def run(wf, inputs): pass\nworkflow(name=title(),run=run)";
    let e = w.send(Command::Begin {
        input: Box::new(PassInput::Inspect {
            entry: "main.py".into(),
            bundle: Bundle::from([
                ("main.py".into(), source.into()),
                (
                    "lib/helpers.py".into(),
                    "def title(): return 'Bundled'".into(),
                ),
                ("prompts/write.md".into(), "x".repeat(300000)),
            ]),
        }),
    });
    assert!(
        matches!(&e,Event::Call{request} if request.call==1),
        "{e:?}"
    );
    let e = w.send(Command::Reply {
        call: 1,
        value: HostValue::Data {
            value: json!("x".repeat(300000)),
        },
    });
    assert!(matches!(&e,Event::Call{request} if request.call==2));
    let e = w.send(Command::Reply {
        call: 2,
        value: HostValue::Ref {
            key: "writer".into(),
        },
    });
    assert!(
        matches!(&e,Event::Call{request} if request.args==[Argument::Data{value:json!({"name":"Bundled","inputs":{}})}]),
        "{e:?}"
    );
    w.end()
}
#[test]
fn program_limit_charges_repeated_declarations() {
    let mut source = "prompt='x'*240000\n".to_owned();
    for i in 0..200 {
        source.push_str(&format!("a{i}=agent(name='a{i}', prompt=prompt)\n"))
    }
    source.push_str("async def run(wf, inputs): pass\nworkflow(name='Main', run=run)");
    for profile in [Profile::Inspect, Profile::Workflow] {
        let (mut worker, mut e) = workflow_pass(profile, &source);
        for call in 1..=4 {
            assert!(matches!(&e,Event::Call{request} if request.call==call));
            e = worker.send(Command::Reply {
                call,
                value: HostValue::Ref {
                    key: format!("ref{call}"),
                },
            });
        }
        assert!(matches!(
            e,
            Event::Failed {
                diagnostic: EvalDiagnostic {
                    code: DiagnosticCode::DataLimit,
                    ..
                }
            }
        ));
        worker.end()
    }
}
#[test]
fn wide_decision_uses_program_budget() {
    let fields = (0..200)
        .map(|i| format!("'field_{i}':'text'"))
        .collect::<Vec<_>>()
        .join(",");
    let choices = (0..120)
        .map(|i| format!("{{'id':'choice_{i}','fields':fields}}"))
        .collect::<Vec<_>>()
        .join(",");
    let members = (0..600)
        .map(|i| format!("'m{i:03}':ask"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        "fields={{{fields}}}\nchoices=[{choices}]\nreview=user_decision(name='review',prompt='Review',choices=choices)\nasync def run(wf, inputs):\n    async def ask(branch): return await branch.ask(review)\n    await wf.parallel({{{members}}})\nworkflow(name='Main',run=run)"
    );
    for profile in [Profile::Inspect, Profile::Workflow] {
        let (mut worker, e) = workflow_pass(profile, &source);
        assert!(
            matches!(&e,Event::Call{request} if encode(&request.args,FRAME_LIMIT).unwrap().len()>300000),
            "expected a wide declaration"
        );
        assert!(matches!(
            worker.send(Command::Reply {
                call: 1,
                value: HostValue::Ref {
                    key: "review".into()
                }
            }),
            Event::Call { .. }
        ));
        let event = worker.send(Command::Reply {
            call: 2,
            value: HostValue::Ack {},
        });
        if profile == Profile::Inspect {
            assert!(matches!(event, Event::Finished { .. }), "{event:?}");
        } else {
            assert!(matches!(event, Event::Call { .. }), "{event:?}");
            let event = worker.send(Command::Reply {
                call: 3,
                value: HostValue::Ref { key: "root".into() },
            });
            assert!(
                matches!(&event,Event::Call{request} if matches!(request.method,Method::Group{..})),
                "{event:?}"
            );
            let keys = (0..600).map(|i| format!("{i:032x}")).collect();
            let mut event = worker.send(Command::Reply {
                call: 4,
                value: HostValue::Refs { keys },
            });
            for call in 5..605 {
                assert!(
                    matches!(&event,Event::Call{request} if request.call==call && matches!(&request.method,Method::Operation{name} if name=="ask")),
                    "{event:?}"
                );
                event = worker.send(Command::Park { call });
            }
            assert_eq!(
                event,
                Event::Waiting {
                    pending: (5..605).collect()
                }
            );
        }
        worker.end()
    }
}
#[test]
fn duplicate_parallel_keys_are_invalid() {
    let source = "async def run(wf, inputs):\n    async def member(branch): return 1\n    return await wf.parallel({'a':member,'a':member})\nworkflow(name='Main',run=run)";
    let (worker, event) = workflow_pass(Profile::Inspect, source);
    assert!(matches!(
        event,
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::Syntax,
                ..
            }
        }
    ));
    worker.end()
}
#[test]
fn repeated_containers_still_pay_expanded_size() {
    let event = run("x=['a'*900]\nreturn [x]*100");
    assert!(matches!(
        event,
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::DataLimit,
                ..
            }
        }
    ));
    let (mut worker, e) = workflow_pass(
        Profile::Workflow,
        "async def run(wf,inputs): return 'x'*300000\nworkflow(name='w',run=run)",
    );
    assert!(matches!(e, Event::Call { .. }));
    assert!(matches!(
        worker.send(Command::Reply {
            call: 1,
            value: HostValue::Ack {}
        }),
        Event::Call { .. }
    ));
    assert!(matches!(
        worker.send(Command::Reply {
            call: 2,
            value: HostValue::Ref { key: "root".into() }
        }),
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::DataLimit,
                ..
            }
        }
    ));
    worker.end()
}
#[test]
fn call_limit_errors_are_profile_specific() {
    for (profile, max, code) in [
        (Profile::Interactive, 16, DiagnosticCode::InvalidArgument),
        (Profile::EmitOnly, 64, DiagnosticCode::DataLimit),
    ] {
        let mut w = Worker::new(profile);
        let mut event = if profile == Profile::Interactive {
            w.start("for i in range(17): chat_id()")
        } else {
            w.send(Command::Begin {
                input: Box::new(PassInput::EmitOnly {
                    source: "for i in range(65): emit_signal('s',str(i),{})".into(),
                }),
            })
        };
        for call in 1..=max {
            assert!(
                matches!(&event,Event::Call{request} if request.call==call),
                "{event:?}"
            );
            event = w.send(Command::Reply {
                call,
                value: HostValue::Ack {},
            });
        }
        assert!(
            matches!(&event,Event::Failed{diagnostic} if diagnostic.code==code),
            "{event:?}"
        );
        w.end()
    }
}
#[test]
fn preflight_errors_are_not_host_calls() {
    for source in [
        "persist['x']=None",
        "persist['x']='a'*70000",
        "persist['x']=persist",
        "persist['x']=2**80",
    ] {
        let e = run(source);
        assert!(
            matches!(&e,Event::Failed{diagnostic} if diagnostic.code==DiagnosticCode::InvalidPersist),
            "{e:?}"
        );
    }
    let mut w = Worker::new(Profile::Interactive);
    let mut event = w.start("for i in range(16): chat_id()\nreturn 'a'*70000");
    for call in 1..=16 {
        assert!(matches!(event, Event::Call { .. }));
        event = w.send(Command::Reply {
            call,
            value: HostValue::Ack {},
        });
    }
    assert!(
        matches!(&event,Event::Failed{diagnostic} if diagnostic.code==DiagnosticCode::DataLimit),
        "{event:?}"
    );
    w.end()
}
#[test]
fn no_epilogue_diagnostics() {
    let e = run("return 1 / 0");
    assert!(
        matches!(&e,Event::Failed{diagnostic} if diagnostic.line==1&&diagnostic.code==DiagnosticCode::Runtime),
        "{e:?}"
    );
}
#[test]
fn callback_bindings_are_lexical_and_immutable() {
    for body in [
        "def steal(branch): return branch\n    async def member(branch): return 1\n    member=steal\n    await wf.parallel({'a':member})",
        "def steal(branch): return branch\n    async def outer(other):\n        async def steal(branch): return 1\n    await wf.parallel({'a':steal})",
        "async def member(branch): return 1\n    alias=member\n    await wf.parallel({'a':alias})",
        "async def member(branch): return 1\n    async def other(branch):\n        nonlocal member\n        member=other\n    await wf.parallel({'a':member,'b':other})",
        "async def member(branch): return 1\n    async def other(branch):\n        def member(x): return x\n        return await member(branch)\n    await wf.parallel({'a':member,'b':other})",
        "async def member(branch): return 1\n    return [member for member in []]",
        "async def member(branch): return 1\n    return await member(wf, **{})",
        "async def member(branch): return 1\n    return await wf.parallel({'a':member,**{}})",
        "async def member(wf): return 1\n    return await wf.parallel({'a':member})",
        "async def member(branch):\n        return [branch]\n    await wf.parallel({'a':member})",
        "async def member(branch): return 1\n    return await wf.parallel({'a':member},**{})",
    ] {
        let source = format!("async def run(wf, inputs):\n    {body}\nworkflow(name='w',run=run)");
        let e = inspect("main.py", Bundle::from([("main.py".into(), source)]));
        assert!(
            matches!(
                e,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{body} {e:?}"
        );
    }
    let source = "async def run(wf, inputs):
    async def first(branch): return 1
    async def second(branch): return 2
    branch = 3
    return await wf.parallel({'a':first,'b':second})
workflow(name='w',run=run)";
    let e = inspect("main.py", Bundle::from([("main.py".into(), source.into())]));
    assert!(matches!(e, Event::Call { .. }), "{e:?}");
}
#[test]
fn helpers_disallow_cycles_and_raw_string_conversion() {
    for helper in [
        "from second import f\ndef title(): return f()",
        "def title(): return str(1)",
    ] {
        let e=inspect("main.py",Bundle::from([("main.py".into(),"from first import title\nasync def run(wf,inputs): pass\nworkflow(name=title(),run=run)".into()),("first.py".into(),helper.into()),("second.py".into(),"import first\ndef f(): return 'x'".into())]));
        assert!(
            matches!(
                e,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{e:?}"
        );
    }
}
#[test]
fn invalid_initial_persistence_precedes_host_calls() {
    for persist in [
        json!([]),
        json!({"invalid":[null]}),
        json!({"large":"a".repeat(70000)}),
    ] {
        let mut w = Worker::new(Profile::Interactive);
        let event = w.send(Command::Begin {
            input: Box::new(PassInput::Interactive {
                libraries: vec![],
                source: "chat_id()".into(),
                args: json!({}),
                persist: Some(persist),
            }),
        });
        assert!(
            matches!(&event,Event::Failed{diagnostic} if diagnostic.code==DiagnosticCode::InvalidPersist),
            "{event:?}"
        );
        w.end()
    }
}
#[test]
fn dotted_import_cannot_replace_a_callback() {
    let source = "async def run(wf,inputs):\n    async def member(branch): return 1\n    import member.util\n    return await wf.parallel({'a':member})\nworkflow(name='w',run=run)";
    let event = inspect(
        "main.py",
        Bundle::from([
            ("main.py".into(), source.into()),
            ("member/util.py".into(), "x=1".into()),
        ]),
    );
    assert!(matches!(
        event,
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::Syntax,
                ..
            }
        }
    ));
}
#[test]
fn nested_workflow_calls_retain_their_own_sites() {
    let source = "writer = agent(
    name='a',
    prompt=bundled_text('p.md'))
async def run(wf, inputs):
    return await wf.run(writer, {})
workflow(name='w',run=run)";
    for profile in [Profile::Inspect, Profile::Workflow] {
        let (mut worker, mut event) = workflow_pass(profile, source);
        for (call, name, line, column, value) in [
            (
                1,
                "bundled_text",
                3,
                12,
                HostValue::Data {
                    value: json!("draft"),
                },
            ),
            (
                2,
                "agent",
                1,
                10,
                HostValue::Ref {
                    key: "writer".into(),
                },
            ),
            (3, "workflow", 6, 1, HostValue::Ack {}),
        ] {
            let Event::Call { request } = event else {
                panic!("{event:?}")
            };
            assert_eq!(request.method, Method::Declaration { name: name.into() });
            assert_eq!((request.line, request.column), (line, column), "{name}");
            event = worker.send(Command::Reply { call, value });
        }
        worker.end()
    }
}
#[test]
fn nested_call_validation_reports_the_outer_declaration() {
    for invalid in ["[None]", "1e999"] {
        let source = format!(
            "writer = agent(\n    name='a',\n    prompt=bundled_text('p.md'),\n    settings={invalid})\nasync def run(wf,inputs): pass\nworkflow(name='w',run=run)"
        );
        let (mut worker, event) = workflow_pass(Profile::Inspect, &source);
        assert!(
            matches!(&event,Event::Call{request} if (request.line,request.column)==(3,12)),
            "{event:?}"
        );
        let event = worker.send(Command::Reply {
            call: 1,
            value: HostValue::Data {
                value: json!("draft"),
            },
        });
        assert!(
            matches!(&event,Event::Failed{diagnostic} if (diagnostic.line,diagnostic.column)==(1,10)&&diagnostic.code==DiagnosticCode::InvalidArgument),
            "{event:?}"
        );
        worker.end()
    }
}
#[test]
fn dotted_modules_share_an_immutable_package_root() {
    let entry = "import pkg.sub\nimport pkg.more\nasync def run(wf, inputs): pass\nworkflow(name=pkg.sub.fn()+pkg.more.fn(),run=run)";
    let mut bundle = Bundle::from([
        ("main.py".into(), entry.into()),
        ("pkg/sub.py".into(), "def fn(): return 'left'".into()),
        ("pkg/more.py".into(), "def fn(): return 'right'".into()),
    ]);
    let event = inspect("main.py", bundle.clone());
    assert!(
        matches!(&event,Event::Call{request} if request.args==[Argument::Data{value:json!({"name":"leftright","inputs":{}})}]),
        "{event:?}"
    );
    for replacement in [
        "pkg = {}",
        "def pkg(): pass",
        "pkg.sub = {}",
        "from pkg.sub import pkg",
        "def shadow(pkg): return pkg",
    ] {
        bundle.insert("main.py".into(),format!("import pkg.sub\n{replacement}\nasync def run(wf, inputs): pass\nworkflow(name='x',run=run)"));
        let event = inspect("main.py", bundle.clone());
        assert!(
            matches!(
                event,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{replacement} {event:?}"
        );
    }
}
#[test]
fn keyword_callback_sites_preserve_signature_checks() {
    for (call, valid) in [
        ("parallel(members={'a':member})", true),
        ("each(writer,'s',{},subscribers={'a':consume})", true),
        (
            "each_signal(signal='s',data={},producer=writer,callback=consume)",
            true,
        ),
        ("parallel(members={'a':consume})", false),
        ("parallel({'a':member},members={'b':member})", false),
        ("each_signal(writer,'s',{},callback=member)", false),
        ("each_signal(writer,'s',{},callback=consume,extra=1)", false),
        ("each(writer,'s',subscribers={'a':consume})", false),
    ] {
        let source = format!(
            "writer=agent(name='write',prompt='write')\nasync def run(wf, inputs):\n    async def member(branch): return 1\n    async def consume(branch,item): return 1\n    return await wf.{call}\nworkflow(name='w',run=run)"
        );
        let (mut w, mut e) = workflow_pass(Profile::Workflow, &source);
        if valid {
            for (call, value) in [
                (
                    1,
                    HostValue::Ref {
                        key: "writer".into(),
                    },
                ),
                (2, HostValue::Ack {}),
                (3, HostValue::Ref { key: "root".into() }),
            ] {
                assert!(matches!(e, Event::Call { .. }), "{e:?}");
                e = w.send(Command::Reply { call, value });
            }
            assert!(
                matches!(&e,Event::Call{request} if matches!(request.method,Method::Group{..})&&request.receiver.as_deref()==Some("root")),
                "{call} {e:?}"
            );
        } else {
            assert!(
                matches!(
                    e,
                    Event::Failed {
                        diagnostic: EvalDiagnostic {
                            code: DiagnosticCode::Syntax,
                            ..
                        }
                    }
                ),
                "{call} {e:?}"
            );
        }
        w.end();
    }
}
#[test]
fn traceback_columns_follow_original_unicode_after_rewrites() {
    for line in [
        "a = agent(name='a', prompt={}[0])",
        "a = agent(name='café界', prompt=str(1) + {}[0])",
    ] {
        let source = format!(
            "title = 'é'\r\n{line}\r\nasync def run(wf, inputs): pass\r\nworkflow(name=title,run=run)"
        );
        for profile in [Profile::Inspect, Profile::Workflow] {
            let (worker, event) = workflow_pass(profile, &source);
            check_failure_column(event, 2, line);
            worker.end();
        }
    }
    let line = "return list_chats(filter=str('é'), limit={}[0])";
    check_failure_column(run(line), 1, line);
    let unpack_line = "return start_chat('é', **{'title': 'x'}, notify={}[0])";
    check_failure_column(run(unpack_line), 1, unpack_line);
    let col0_line = "**{'filter':'é界'},limit=5%2+{}[0])";
    check_failure_column(
        run(&format!("return list_chats(\n{col0_line}")),
        2,
        col0_line,
    );
    let lib = library(
        "col0",
        &format!("def run_list():\n    return list_chats(\n{col0_line}"),
        "run_list",
    );
    let lib_event = with_libraries("return run_list()", vec![lib], None);
    assert!(
        matches!(
            &lib_event,
            Event::Failed { diagnostic }
                if diagnostic.code == DiagnosticCode::Runtime
                    && diagnostic.file == "col0.py"
                    && diagnostic.line == 3
                    && diagnostic.column == 29
        ),
        "{lib_event:?}"
    );
}
fn check_failure_column(event: Event, number: u32, line: &str) {
    let Event::Failed { diagnostic } = event else {
        panic!("{event:?}")
    };
    assert_eq!(diagnostic.code, DiagnosticCode::Runtime);
    assert_eq!(diagnostic.line, number);
    let start = line.find("{}[0]").unwrap();
    assert_eq!(
        diagnostic.column,
        line[..start].chars().count() as u32 + 1,
        "{line}"
    );
    assert_eq!(
        line.char_indices()
            .nth(diagnostic.column as usize - 1)
            .unwrap()
            .0,
        start
    );
}

fn library(id: &str, source: &str, export: &str) -> ScriptLibrary {
    ScriptLibrary {
        id: id.into(),
        group: "member".into(),
        source: source.into(),
        exports: vec![export.into()],
    }
}

fn with_libraries(
    source: &str,
    libraries: Vec<ScriptLibrary>,
    persist: Option<serde_json::Value>,
) -> Event {
    let mut worker = Worker::new(Profile::Interactive);
    let event = worker.send(Command::Begin {
        input: Box::new(PassInput::Interactive {
            source: source.into(),
            args: json!({}),
            persist,
            libraries,
        }),
    });
    worker.end();
    event
}

#[test]
fn unpack_before_named_keywords_preserves_evaluation_order() {
    let event = run(
        "values = ['body', '1700000000000002']\nreturn send_message(**{'recipients': values.pop()}, body=values.pop())",
    );
    assert!(
        matches!(&event, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"recipients": "1700000000000002", "body": "body"})
        }]),
        "{event:?}"
    );
    let col0 = run("extra = {'prompt': 'ok'}\nreturn start_chat(\n**extra,\nnotify=True,\n)");
    assert!(
        matches!(&col0, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"prompt": "ok", "notify": true})
        }]),
        "{col0:?}"
    );
    let two_unpacks =
        run("a = {'prompt': 'ok'}\nb = {'notify': True}\nreturn start_chat(**a, **b)");
    assert!(
        matches!(&two_unpacks, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"prompt": "ok", "notify": true})
        }]),
        "{two_unpacks:?}"
    );
}

#[test]
fn failed_unpack_prevents_later_host_calls() {
    for source in [
        "return start_chat(**{}['missing'], prompt=tickets.create('unexpected')['ticket_id'])",
        "bad = 1\nreturn start_chat(**bad, prompt=tickets.create('unexpected')['ticket_id'])",
        "return start_chat(notify=True, **1, prompt=tickets.create('unexpected')['ticket_id'])",
        "return start_chat(**{1: 'a'}, prompt=tickets.create('unexpected')['ticket_id'])",
        "x = {'model': 'm'}\nreturn start_chat('a', **x, **x, title=tickets.create('unexpected')['ticket_id'])",
    ] {
        let event = run(source);
        assert!(
            matches!(&event, Event::Failed { diagnostic } if diagnostic.code == DiagnosticCode::Runtime),
            "{source}: {event:?}"
        );
    }
}

#[test]
fn a_nested_keyword_error_keeps_its_own_location_after_a_host_reply() {
    let mut worker = Worker::new(Profile::Interactive);
    let first = worker.start("return start_chat(chat_id(),\n    title=str([]))");
    assert!(matches!(first, Event::Call { .. }));
    let event = worker.send(Command::Reply {
        call: 1,
        value: HostValue::Data {
            value: json!("1700000000000001"),
        },
    });
    assert!(
        matches!(&event, Event::Failed { diagnostic }
            if diagnostic.code == DiagnosticCode::InvalidArgument
                && (diagnostic.line, diagnostic.column) == (2, 11)),
        "{event:?}"
    );
    worker.end();

    let mut outer = Worker::new(Profile::Interactive);
    let inner = outer.start("return start_chat(\n    chat_id(),\n    prompt='dup',\n)");
    assert!(matches!(inner, Event::Call { .. }));
    let event = outer.send(Command::Reply {
        call: 1,
        value: HostValue::Data {
            value: json!("1700000000000001"),
        },
    });
    assert!(
        matches!(&event, Event::Failed { diagnostic }
            if diagnostic.code == DiagnosticCode::InvalidArgument
                && (diagnostic.line, diagnostic.column) == (1, 8)),
        "{event:?}"
    );
    outer.end();
}

#[test]
fn keyword_binding_preserves_evaluation_order_and_the_callers_mapping() {
    let mut worker = Worker::new(Profile::Interactive);
    let first = worker.start(
        "values = ['second', 'first']\nsettings = {'notify': True}\nresume_chat(prompt=values.pop(), chat_id=values.pop(), **settings)\nstart_chat('task', **settings)\nreturn settings",
    );
    assert!(
        matches!(&first, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"chat_id": "second", "prompt": "first", "notify": true})
        }]),
        "{first:?}"
    );
    let reply = |call| Command::Reply {
        call,
        value: HostValue::Data { value: json!({}) },
    };
    let second = worker.send(reply(1));
    assert!(
        matches!(&second, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"prompt": "task", "notify": true})
        }]),
        "{second:?}"
    );
    let result = worker.send(reply(2));
    assert!(
        matches!(&result, Event::Finished { output } if matches!(output.as_ref(), PassOutput::Interactive { value, .. } if value == &json!({"notify": true}))),
        "{result:?}"
    );
    worker.end();
}

#[test]
fn library_helpers_are_private_and_bound_to_their_own_file() {
    let a = library(
        "a",
        "def first():\n    return helper()\nVALUE = 1\ndef helper():\n    return VALUE",
        "first",
    );
    let b = library(
        "b",
        "VALUE = 2\ndef helper():\n    return VALUE\ndef second():\n    return helper()",
        "second",
    );
    assert_eq!(
        with_libraries(
            "VALUE = 3\nreturn [first(), second(), VALUE]",
            vec![a.clone(), b],
            None
        ),
        Event::Finished {
            output: Box::new(PassOutput::Interactive {
                silent: false,
                value: json!([1, 2, 3]),
                persist: None
            })
        }
    );
    for source in ["return helper()", "first = 2", "def first():\n    pass"] {
        assert!(
            matches!(with_libraries(source,vec![a.clone()],None),Event::Failed{diagnostic:EvalDiagnostic{code:DiagnosticCode::Syntax,file,..}} if file=="main.py")
        );
    }
}

#[test]
fn library_access_to_persist_is_checked_before_host_calls() {
    let lib = library("parent", "\n\ndef save():\n    persist['key'] = 1", "save");
    assert!(
        matches!(with_libraries("return chat_id()",vec![lib.clone()],None),Event::Failed{diagnostic:EvalDiagnostic{line:4,file,..}} if file=="parent.py")
    );
    assert!(
        matches!(with_libraries("save()\nreturn 1",vec![lib],Some(json!({}))),Event::Finished{output} if matches!(*output,PassOutput::Interactive{persist:Some(ref p),..} if p==&json!({"key":1})))
    );
}

#[test]
fn libraries_cannot_run_initializers_or_replace_bindings() {
    for source in [
        "chat_id()\ndef role():\n    pass",
        "x = chat_id()\ndef role():\n    pass",
        "def role(x=chat_id()):\n    pass",
        "def role(*, setting=chat_id()):\n    pass",
        "def role(args):\n    pass",
        "def reply_parent():\n    pass\ndef role():\n    pass",
        "def other():\n    pass",
    ] {
        assert!(
            matches!(
                with_libraries("return chat_id()", vec![library("a", source, "role")], None),
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        ..
                    }
                }
            ),
            "{source}"
        );
    }
    let role = |id| library(id, "def role():\n    pass", "role");
    assert!(matches!(
        with_libraries("pass", vec![role("a"), role("b")], None),
        Event::Failed { .. }
    ));
}

#[test]
fn library_sites_preserve_authored_lines_and_host_arity() {
    for call in [
        "tickets.list()",
        "tickets.edit_comment(1,2,3,body='edited')",
        "reply_parent('ok')",
        "retire_child('child')",
        "watch_turns([])",
        "watch_turns(turns=[], archive=True)",
        "get_turn('chat','turn')",
        "get_turn(turn_id='turn',chat_id='chat',offset=0)",
    ] {
        let lib = library(
            "child",
            &format!("\n\ndef report():\n    return {call}"),
            "report",
        );
        assert!(
            matches!(with_libraries("return report()",vec![lib],None),Event::Call{request} if request.file=="child.py" && request.line==4 && request.column==12),
            "{call}"
        );
    }
    for call in [
        "tickets.list({}, {})",
        "tickets.edit_comment()",
        "reply_parent()",
        "retire_child(1,2)",
        "watch_turns()",
        "get_turn(1)",
        "1 / 0",
    ] {
        let lib = library(
            "child",
            &format!("\n\ndef report():\n    return {call}"),
            "report",
        );
        assert!(
            matches!(with_libraries("return report()",vec![lib],None),Event::Failed{diagnostic:EvalDiagnostic{file,line:4,..}} if file=="child.py"),
            "{call}"
        );
    }
}

#[test]
fn library_source_budgets_are_independent_of_the_snippet() {
    let padded = |id, size| {
        library(
            id,
            &format!("def f{id}():\n    pass\n{}", " ".repeat(size)),
            &format!("f{id}"),
        )
    };
    for libraries in [
        vec![padded("a", MAX_LIBRARY_BYTES)],
        vec![padded("a", 50000), padded("b", 50000), padded("c", 50000)],
    ] {
        assert!(matches!(
            with_libraries("pass", libraries, None),
            Event::Failed {
                diagnostic: EvalDiagnostic {
                    code: DiagnosticCode::DataLimit,
                    ..
                }
            }
        ));
    }
}

#[test]
fn snippet_locations_resume_after_a_library_host_call() {
    let mut worker = Worker::new(Profile::Interactive);
    let event = worker.send(Command::Begin {
        input: Box::new(PassInput::Interactive {
            source: "identify()\nreturn 1 / 0".into(),
            args: json!({}),
            persist: None,
            libraries: vec![library(
                "role",
                "\ndef identify():\n    return chat_id()",
                "identify",
            )],
        }),
    });
    let Event::Call { request } = event else {
        panic!("{event:?}")
    };
    assert_eq!(request.file, "role.py");
    assert_eq!(request.line, 3);
    let event = worker.send(Command::Reply {
        call: request.call,
        value: HostValue::Data {
            value: json!("child"),
        },
    });
    let Event::Failed { diagnostic } = event else {
        panic!("{event:?}")
    };
    assert_eq!(diagnostic.file, "main.py");
    assert_eq!(diagnostic.line, 2);
    worker.end()
}
