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
                answered: 0,
                libraries: vec![],
                source: source.into(),
                args: json!({}),
                chat_data: Some(json!({})),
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
            "return [None, (1, 2), {'a': (None,)}]",
            false,
            json!([null, [1, 2], {"a": [null]}]),
        ),
        ("return 1, 2", false, json!([1, 2])),
        (
            "def pair():\n    return 1, None\nvalue = pair()\nreturn (value, value[1:])",
            false,
            json!([[1, null], [null]]),
        ),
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
                    chat_data: Some(json!({}))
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
        "chat_data = {}",
        "return _g_export(1)",
        "len = 1",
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
        ("return start_child_chat((prompt)='Review')", 1, 25),
        (
            "tickets.create('ok')\nif False:\n    start_child_chat((prompt)='Review')",
            3,
            22,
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
fn syntax_refusals_name_the_construct_and_location() {
    for (source, construct, name, line, column) in [
        (
            "print('x')",
            ScriptSyntaxConstruct::Call,
            Some("print"),
            1,
            1,
        ),
        (
            "return type({}) == dict",
            ScriptSyntaxConstruct::Call,
            Some("type"),
            1,
            8,
        ),
        (
            "return isinstance({}, dict)",
            ScriptSyntaxConstruct::Call,
            Some("isinstance"),
            1,
            8,
        ),
        ("return f'{1}'", ScriptSyntaxConstruct::FString, None, 1, 8),
        (
            "try:\n    pass\nexcept:\n    pass",
            ScriptSyntaxConstruct::Statement,
            Some("try"),
            1,
            1,
        ),
        (
            "import os",
            ScriptSyntaxConstruct::Statement,
            Some("import"),
            1,
            1,
        ),
        ("x = lambda: 1", ScriptSyntaxConstruct::Lambda, None, 1, 5),
        (
            "return (x for x in [1])",
            ScriptSyntaxConstruct::Generator,
            None,
            1,
            8,
        ),
        (
            "def show(chat_id):\n    return chat_id",
            ScriptSyntaxConstruct::Parameter,
            Some("chat_id"),
            1,
            10,
        ),
        (
            "return f()\ndef f():\n    return 1",
            ScriptSyntaxConstruct::CallBeforeDefinition,
            Some("f"),
            1,
            8,
        ),
        (
            "chat = {\"title\": \"x\"}\nreturn chat.title",
            ScriptSyntaxConstruct::Attribute,
            Some("chat.title"),
            2,
            8,
        ),
        (
            "n = 1\nn %= 3",
            ScriptSyntaxConstruct::AugmentedAssign,
            None,
            2,
            1,
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                &event,
                Event::Failed { diagnostic }
                    if diagnostic.code == DiagnosticCode::Syntax
                        && diagnostic.detail.as_ref() == Some(&ScriptFailureDetail::Syntax {
                            construct,
                            name: name.map(str::to_owned),
                        })
                        && (diagnostic.line, diagnostic.column) == (line, column)
            ),
            "{source}: {event:?}"
        );
    }
}

#[test]
fn syntax_replacements_execute() {
    for (source, expected) in [
        ("return \"text\"", json!("text")),
        (
            "def show(value):\n    return value\nreturn show(\"ok\")",
            json!("ok"),
        ),
        (
            "def show(value=1, *, label=2):\n    return [value, label]\nreturn show()",
            json!([1, 2]),
        ),
        ("def f():\n    return 1\nreturn f()", json!(1)),
        (
            "chat = {\"title\": \"x\"}\nreturn chat[\"title\"]",
            json!("x"),
        ),
        ("n = 1\nn = n % 3\nreturn n", json!(1)),
        ("return \"value: \" + str(1)", json!("value: 1")),
        ("return [x for x in [1, 2]]", json!([1, 2])),
        (
            "value = [1]\nif value == [1]:\n    return \"ok\"\nreturn \"bad\"",
            json!("ok"),
        ),
        ("return len([1])", json!(1)),
        ("return {\"a\": 1}", json!({"a": 1})),
        (
            "def outer():\n    def inner():\n        return 1\n    return inner()\nreturn outer()",
            json!(1),
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                event,
                Event::Finished { output }
                    if matches!(&*output, PassOutput::Interactive { value, .. } if value == &expected)
            ),
            "{source}"
        );
    }
}

#[test]
fn workflow_still_refuses_tuple_results() {
    let (mut worker, event) = workflow_pass(
        Profile::Workflow,
        "async def run(wf, inputs):\n    return (1, 2)\nworkflow(name='w',run=run)",
    );
    let event = match event {
        Event::Call { request } => worker.send(Command::Reply {
            call: request.call,
            value: HostValue::Ack {},
        }),
        other => other,
    };
    let event = match event {
        Event::Call { request } => worker.send(Command::Reply {
            call: request.call,
            value: HostValue::Ref { key: "root".into() },
        }),
        other => other,
    };
    worker.end();
    assert!(matches!(event, Event::Failed { .. }), "{event:?}");
}

#[test]
fn refused_values_name_their_type_and_line() {
    let value_type = |name: &str, key: bool| {
        Some(ScriptFailureDetail::ValueType {
            name: name.into(),
            key,
        })
    };
    for (source, code, line, column, detail) in [
        (
            "x = {1: 2}\nreturn [x]",
            DiagnosticCode::InvalidResult,
            2,
            8,
            value_type("int", true),
        ),
        (
            "return range(3)",
            DiagnosticCode::InvalidResult,
            1,
            8,
            value_type("range", false),
        ),
        (
            "return 2**80",
            DiagnosticCode::InvalidResult,
            1,
            8,
            Some(ScriptFailureDetail::IntegerRange),
        ),
        (
            "return len",
            DiagnosticCode::InvalidResult,
            1,
            8,
            value_type("builtin_function_or_method", false),
        ),
        (
            "tickets.update('T1', 1, {'title': 2**80})",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::IntegerRange),
        ),
        (
            "send_message([None], 'x')",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::CallValueType {
                function: "send_message".into(),
                name: "NoneType".into(),
                key: false,
            }),
        ),
        (
            "send_message(('1700000000000001',), 'x')",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::CallValueType {
                function: "send_message".into(),
                name: "tuple".into(),
                key: false,
            }),
        ),
        (
            "send_message({1: 'x'}, 'x')",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::CallValueType {
                function: "send_message".into(),
                name: "int".into(),
                key: true,
            }),
        ),
        (
            "chat_id(None)",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::Arguments {
                function: "chat_id".into(),
            }),
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                &event,
                Event::Failed { diagnostic }
                    if diagnostic.code == code
                        && (diagnostic.line, diagnostic.column) == (line, column)
                        && diagnostic.detail == detail
            ),
            "{source}: {event:?}"
        );
    }
    for (source, detail) in [
        ("chat_data['x'] = None", value_type("NoneType", false)),
        ("chat_data['x'] = range(3)", value_type("range", false)),
        (
            "for i in range(2):\n    chat_data[str(i)] = 2**80",
            Some(ScriptFailureDetail::IntegerRange),
        ),
        (
            "x = chat_data\nx['a'] = len\nreturn 1",
            value_type("builtin_function_or_method", false),
        ),
        ("chat_data['x'] = 'a' * 70000", None),
        (
            "chat_data['x'] = 1e999",
            Some(ScriptFailureDetail::NonFiniteNumber),
        ),
        (
            "if True:\n    chat_data['x'] = None",
            value_type("NoneType", false),
        ),
        (
            "if False:\n    chat_data['x'] = 1\nelse:\n    chat_data['x'] = None",
            value_type("NoneType", false),
        ),
        (
            "def save():\n    chat_data['x'] = None\nsave()",
            value_type("NoneType", false),
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                &event,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::InvalidChatData,
                        line: 0,
                        column: 0,
                        detail: found_detail,
                        ..
                    }
                } if found_detail == &detail
            ),
            "{source}: {event:?}"
        );
    }
}
#[test]
fn conversion_failures_carry_their_type_and_location() {
    for (source, code, line, column, detail) in [
        (
            "return str(None)",
            DiagnosticCode::InvalidArgument,
            1,
            8,
            Some(ScriptFailureDetail::StringConversion {
                name: "NoneType".into(),
            }),
        ),
        (
            "return str([1])",
            DiagnosticCode::InvalidArgument,
            1,
            8,
            Some(ScriptFailureDetail::StringConversion {
                name: "list".into(),
            }),
        ),
        (
            "return \"%s\" % 1",
            DiagnosticCode::InvalidArgument,
            1,
            8,
            Some(ScriptFailureDetail::NumberOperand { name: "str".into() }),
        ),
        (
            "list_child_chats(limit=None)",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::CallValueType {
                function: "list_child_chats".into(),
                name: "NoneType".into(),
                key: false,
            }),
        ),
        (
            "list_child_chats(limit=1e999)",
            DiagnosticCode::InvalidArgument,
            1,
            1,
            Some(ScriptFailureDetail::NonFiniteNumber),
        ),
        (
            "return 1e999",
            DiagnosticCode::InvalidResult,
            0,
            0,
            Some(ScriptFailureDetail::NonFiniteNumber),
        ),
        (
            "return '\\n' * 40000",
            DiagnosticCode::DataLimit,
            0,
            0,
            None,
        ),
    ] {
        let event = run(source);
        assert!(
            matches!(
                &event,
                Event::Failed { diagnostic }
                    if diagnostic.code == code
                        && diagnostic.detail == detail
                        && (diagnostic.line, diagnostic.column) == (line, column)
            ),
            "{source}: {event:?}"
        );
    }
}

#[test]
fn replayed_changes_do_not_validate_or_send_the_dictionary() {
    let mut w = Worker::new(Profile::Interactive);
    let e = w.send(Command::Begin {
        input: Box::new(PassInput::Interactive {
            answered: 1,
            libraries: vec![],
            source: "chat_data['temporary']=None\nadd_row(body='example')".into(),
            args: json!({}),
            chat_data: Some(json!({})),
        }),
    });
    assert!(
        matches!(&e, Event::Call{request} if matches!(request.method, Method::Script{chat_data:None,..})),
        "{e:?}"
    );
    w.end();
}

#[test]
fn script() {
    let mut w = Worker::new(Profile::Interactive);
    let e = w.start("chat_data['seen']=True\nreturn list_chats(limit=2)");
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
                chat_data: Some(json!({"seen":true}))
            })
        }
    );
    w.end()
}
#[test]
fn workflow() {
    let mut w = Worker::new(Profile::Workflow);
    let source = "from util import label\nasync def run(wf, inputs):\n    return await wf.start_chat(label(), name='a', model=inputs['reviewer'])\nworkflow(name='w',run=run,inputs={'reviewer':'model'})";
    let mut e = w.send(Command::Begin {
        input: Box::new(PassInput::Workflow {
            entry: "other.py".into(),
            bundle: Bundle::from([
                ("other.py".into(), source.into()),
                ("util.py".into(), "def label(): return 'task'".into()),
            ]),
            inputs: json!({"reviewer":{"kind":"model","executorId":"remote","agentId":"claude","model":"m"}}),
            run_id: "run".into(),
        }),
    });
    assert!(matches!(&e, Event::Call { request }
        if request.args == [Argument::Data { value: json!({"method":"start_chat","line":3,"column":18,"name":"a","model_dynamic":true}) }]));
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
        matches!(&e,Event::Call{request} if request.receiver.as_deref()==Some("root") && request.args[1]==Argument::Data{value:json!({"prompt":"task","model":{"kind":"model","executor_id":"remote","agent_id":"claude","model":"m","provider_id":null,"endpoint_id":null,"reasoning_effort":null}})}),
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
        run("prior=chat_data; chat_data={}; chat_data=prior"),
        Event::Failed {
            diagnostic: EvalDiagnostic {
                code: DiagnosticCode::InvalidChatData,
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
        "async def other(branch): return await wf.list_chats(limit=1)",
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
    let source = "from lib.helpers import title\nwriter = bundled_text('prompts/write.md')\nasync def run(wf, inputs): pass\nworkflow(name=title(),run=run)";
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
    assert!(
        matches!(&e,Event::Call{request} if request.args==[Argument::Data{value:json!({"name":"Bundled","inputs":{}})}]),
        "{e:?}"
    );
    w.end()
}
#[test]
fn program_limit_charges_repeated_declarations() {
    let mut source = "async def run(wf, inputs): pass\nprompt='x'*240000\n".to_owned();
    for i in 0..200 {
        source.push_str(&format!(
            "workflow(name='a{i}',run=run,inputs={{'prompt':prompt}})\n"
        ))
    }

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
        .map(|i| format!("{{'id':'choice_{i}','fields':{{{fields}}}}}"))
        .collect::<Vec<_>>()
        .join(",");
    let members = (0..600)
        .map(|i| format!("'m{i:03}':ask"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        "async def run(wf, inputs):\n    async def ask(branch): return await branch.ask('Review', choices=[{choices}])\n    await wf.parallel({{{members}}})\nworkflow(name='Main',run=run)"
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
            matches!(&event,Event::Failed{diagnostic: EvalDiagnostic{code: found, detail, ..}} if *found==code && *detail==if profile==Profile::Interactive {Some(ScriptFailureDetail::CallLimit)} else {None}),
            "{event:?}"
        );
        w.end()
    }
}
#[test]
fn preflight_errors_are_not_host_calls() {
    for source in [
        "chat_data['x']=None",
        "chat_data['x']='a'*70000",
        "chat_data['x']=chat_data",
        "chat_data['x']=2**80",
    ] {
        let e = run(source);
        assert!(
            matches!(&e,Event::Failed{diagnostic} if diagnostic.code==DiagnosticCode::InvalidChatData),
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
    for chat_data in [
        json!([]),
        json!({"invalid":[null]}),
        json!({"large":"a".repeat(70000)}),
    ] {
        let mut w = Worker::new(Profile::Interactive);
        let event = w.send(Command::Begin {
            input: Box::new(PassInput::Interactive {
                answered: 0,
                libraries: vec![],
                source: "chat_id()".into(),
                args: json!({}),
                chat_data: Some(chat_data),
            }),
        });
        assert!(
            matches!(&event,Event::Failed{diagnostic} if diagnostic.code==DiagnosticCode::InvalidChatData),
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
    let source = "writer = bundled_text('p.md')
async def run(wf, inputs):
    if False:
        return await wf.run_shell_blocking('echo test')
    return await wf.start_chat(writer)
workflow(name='w',run=run)";
    for profile in [Profile::Inspect, Profile::Workflow] {
        let (mut worker, mut event) = workflow_pass(profile, source);
        for (call, name, line, column, value) in [
            (
                1,
                "site",
                4,
                22,
                HostValue::Ref {
                    key: "tests".into(),
                },
            ),
            (
                2,
                "site",
                5,
                18,
                HostValue::Ref {
                    key: "writer".into(),
                },
            ),
            (
                3,
                "bundled_text",
                1,
                10,
                HostValue::Data {
                    value: json!("draft"),
                },
            ),
            (4, "workflow", 6, 1, HostValue::Ack {}),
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
    for invalid in ["[1e999]", "1e999"] {
        let source = format!(
            "async def run(wf,inputs): pass\nworkflow(run=run,\n    name=bundled_text('p.md'),\n    inputs={invalid})"
        );
        let (mut worker, event) = workflow_pass(Profile::Inspect, &source);
        assert!(
            matches!(&event,Event::Call{request} if (request.line,request.column)==(3,10)),
            "{event:?}"
        );
        let event = worker.send(Command::Reply {
            call: 1,
            value: HostValue::Data {
                value: json!("draft"),
            },
        });
        assert!(
            matches!(&event,Event::Failed{diagnostic} if (diagnostic.line,diagnostic.column)==(2,1)&&diagnostic.code==DiagnosticCode::InvalidArgument),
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
        (
            "each('go',signal='s',schema={},subscribers={'a':consume})",
            true,
        ),
        (
            "each_signal('go',signal='s',schema={},data={},callback=consume)",
            true,
        ),
        ("parallel(members={'a':consume})", false),
        ("parallel({'a':member},members={'b':member})", false),
        (
            "each_signal('go',signal='s',schema={},callback=member)",
            false,
        ),
        ("each(writer,'s',subscribers={'a':consume})", false),
    ] {
        let source = format!(
            "async def run(wf, inputs):\n    async def member(branch): return 1\n    async def consume(branch,item): return 1\n    return await wf.{call}\nworkflow(name='w',run=run)"
        );
        let (mut w, mut e) = workflow_pass(Profile::Workflow, &source);
        if valid {
            let mut replies = vec![HostValue::Ack {}, HostValue::Ref { key: "root".into() }];
            if !call.starts_with("parallel") {
                replies.insert(
                    0,
                    HostValue::Ref {
                        key: "writer".into(),
                    },
                )
            }
            for (i, value) in replies.into_iter().enumerate() {
                let call = (i + 1) as u32;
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
        "a = create_project_spec(executor_id='a', project_path={}[0])",
        "a = create_project_spec(executor_id='café界', project_path=str(1) + {}[0])",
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
    let unpack_line = "return start_child_chat('é', **{'title': 'x'}, copy_history={}[0])";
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
        data_unavailable: false,
        data: None,
        id: id.into(),
        group: "member".into(),
        source: source.into(),
        exports: vec![export.into()],
    }
}

fn with_libraries(
    source: &str,
    libraries: Vec<ScriptLibrary>,
    chat_data: Option<serde_json::Value>,
) -> Event {
    let mut worker = Worker::new(Profile::Interactive);
    let event = worker.send(Command::Begin {
        input: Box::new(PassInput::Interactive {
            answered: 0,
            source: source.into(),
            args: json!({}),
            chat_data,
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
    let col0 =
        run("extra = {'prompt': 'ok'}\nreturn start_child_chat(\n**extra,\ncopy_history=True,\n)");
    assert!(
        matches!(&col0, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"prompt": "ok", "copy_history": true})
        }]),
        "{col0:?}"
    );
    let two_unpacks =
        run("a = {'prompt': 'ok'}\nb = {'copy_history': True}\nreturn start_child_chat(**a, **b)");
    assert!(
        matches!(&two_unpacks, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"prompt": "ok", "copy_history": true})
        }]),
        "{two_unpacks:?}"
    );
}

#[test]
fn failed_unpack_prevents_later_host_calls() {
    for source in [
        "return start_child_chat(**{}['missing'], prompt=tickets.create('unexpected')['ticket_id'])",
        "bad = 1\nreturn start_child_chat(**bad, prompt=tickets.create('unexpected')['ticket_id'])",
        "return start_child_chat(copy_history=True, **1, prompt=tickets.create('unexpected')['ticket_id'])",
        "return start_child_chat(**{1: 'a'}, prompt=tickets.create('unexpected')['ticket_id'])",
        "x = {'model': 'm'}\nreturn start_child_chat('a', **x, **x, title=tickets.create('unexpected')['ticket_id'])",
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
    for (source, expected) in [
        (
            "return start_child_chat(chat_id(),\n    title=str([]))",
            (2, 11),
        ),
        (
            "return start_child_chat(\n    chat_id(),\n    prompt='dup',\n)",
            (1, 8),
        ),
    ] {
        let mut worker = Worker::new(Profile::Interactive);
        let first = worker.start(source);
        assert!(matches!(first, Event::Call { .. }), "{source}: {first:?}");
        let event = worker.send(Command::Reply {
            call: 1,
            value: HostValue::Data {
                value: json!("1700000000000001"),
            },
        });
        assert!(
            matches!(&event, Event::Failed { diagnostic }
                if diagnostic.code == DiagnosticCode::InvalidArgument
                    && (diagnostic.line, diagnostic.column) == expected),
            "{source}: {event:?}"
        );
        worker.end();
    }
}

#[test]
fn keyword_binding_preserves_evaluation_order_and_the_callers_mapping() {
    let mut worker = Worker::new(Profile::Interactive);
    let first = worker.start(
        "values = ['second', 'first']\nsettings = {'copy_history': True}\nresume_child_chat(prompt=values.pop(), chat_id=values.pop())\nstart_child_chat('task', **settings)\nreturn settings",
    );
    assert!(
        matches!(&first, Event::Call { request } if request.args == [Argument::Data {
            value: json!({"chat_id": "second", "prompt": "first"})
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
            value: json!({"prompt": "task", "copy_history": true})
        }]),
        "{second:?}"
    );
    let result = worker.send(reply(2));
    assert!(
        matches!(&result, Event::Finished { output } if matches!(output.as_ref(), PassOutput::Interactive { value, .. } if value == &json!({"copy_history": true}))),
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
                chat_data: None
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
fn library_access_to_chat_data_is_checked_before_host_calls() {
    let lib = library(
        "parent",
        "\n\ndef save():\n    chat_data['key'] = 1",
        "save",
    );
    assert!(
        matches!(with_libraries("return chat_id()",vec![lib.clone()],None),Event::Failed{diagnostic:EvalDiagnostic{line:4,file,..}} if file=="parent.py")
    );
    assert!(
        matches!(with_libraries("save()\nreturn 1",vec![lib],Some(json!({}))),Event::Finished{output} if matches!(*output,PassOutput::Interactive{chat_data:Some(ref p),..} if p==&json!({"key":1})))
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
        "archive_child_chat('child')",
        "watch_child_turns([])",
        "watch_child_turns(turns=[], ref='batch')",
        "get_child_turn({'chat_id':'chat','turn_id':'turn'})",
        "get_child_turn(turn={'chat_id':'chat','turn_id':'turn'},offset=0)",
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
        "archive_child_chat(1,2)",
        "watch_child_turns()",
        "get_child_turn('chat','turn')",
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
    let three = |size| {
        ["a", "b", "c"]
            .into_iter()
            .map(|id| padded(id, size))
            .collect::<Vec<_>>()
    };
    assert!(matches!(
        with_libraries("pass", three(170_000), None),
        Event::Finished { .. }
    ));
    for libraries in [vec![padded("a", MAX_LIBRARY_BYTES)], three(190_000)] {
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
            answered: 0,
            source: "identify()\nreturn 1 / 0".into(),
            args: json!({}),
            chat_data: None,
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

fn workflow_operation(expression: &str) -> Event {
    let source = format!(
        "async def run(wf, inputs):\n    return await wf.{expression}\nworkflow(name='w',run=run)"
    );
    let (mut worker, mut event) = workflow_pass(Profile::Workflow, &source);
    for (call, value) in [
        (1, HostValue::Ack {}),
        (2, HostValue::Ref { key: "root".into() }),
    ] {
        if matches!(event, Event::Failed { .. }) {
            break;
        }
        event = worker.send(Command::Reply { call, value });
    }
    worker.end();
    event
}

#[test]
fn workflow_keywords_preserve_workspace_arguments() {
    for (expression, values) in [
        ("list_chats(limit=10)", json!([{"limit":10}])),
        ("list_chats({'limit':10})", json!([{"limit":10}])),
        ("read_chat('c', limit=5)", json!(["c",{"limit":5}])),
        (
            "search_transcripts(query='q', snippet_limit=2)",
            json!(["q",{"snippet_limit":2}]),
        ),
        (
            "schedule('c', after='4h', busy='skip', body='go')",
            json!(["c",{"after":"4h","busy":"skip","body":"go"}]),
        ),
        ("tickets.list()", json!([{}])),
        (
            "tickets.read(ticket_id='t', comment_limit=2)",
            json!([{"ticket_id":"t","comment_limit":2}]),
        ),
        ("tickets.create(title='task')", json!([{"title":"task"}])),
    ] {
        let event = workflow_operation(expression);
        let args: Vec<_> = values
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .map(|value| Argument::Data { value })
            .collect();
        assert!(
            matches!(&event, Event::Call {request} if request.line == 2 && request.column == 18 && request.receiver.as_deref() == Some("root") && request.args == args),
            "{expression}: {event:?}"
        );
    }
}

#[test]
fn workflow_rejects_mixed_duplicate_and_unsupported_options() {
    for expression in [
        "list_chats({}, limit=1)",
        "list_chats(limit=1, limit=2)",
        "list_chats(unknown=1)",
        "read_chat('c', chat_id='d')",
        "read_chat('c', include=[])",
        "search_transcripts('q', sort='time')",
        "tickets.list(options={}, limit=2)",
        "tickets.create(title='a', ref='other')",
        "schedule('c', every='4h')",
        "send_message('c', 'hi')",
        "start_chat(spec={})",
        "run_blocking('a')",
    ] {
        let event = workflow_operation(expression);
        assert!(
            matches!(event, Event::Failed { .. }),
            "{expression}: {event:?}"
        );
    }
}

#[test]
fn workflow_ticket_comments_preserve_method_and_options() {
    for (method, keywords, options) in [
        (
            "tickets.comment_edit",
            "ticket_id='t', expected_revision=2, comment_id='c', body='updated'",
            json!({"ticket_id":"t","expected_revision":2,"comment_id":"c","body":"updated"}),
        ),
        (
            "tickets.comment_delete",
            "ticket_id='t', expected_revision=2, comment_id='c'",
            json!({"ticket_id":"t","expected_revision":2,"comment_id":"c"}),
        ),
    ] {
        for arguments in [options.to_string(), keywords.to_owned()] {
            let event = workflow_operation(&format!("{method}({arguments})"));
            assert!(
                matches!(&event, Event::Call { request }
                    if matches!(&request.method, Method::Operation { name } if name == method)
                    && request.args == [Argument::Data { value: options.clone() }]),
                "{method}({arguments}): {event:?}"
            );
        }
    }
}

#[test]
fn former_declaration_names_are_variables_without_builtin_calls() {
    for name in ["shell", "agent", "user_decision"] {
        let source = format!(
            "async def run(wf, inputs):
    async def review(branch):
        {name} = await branch.run_shell('echo synthetic')
        return await branch.get_turn({name})
    return await wf.parallel({{'review': review}})
workflow(name='w', run=run)"
        );
        let event = inspect("main.py", Bundle::from([("main.py".into(), source)]));
        assert!(
            matches!(&event, Event::Call { request } if request.line == 3),
            "{name}: {event:?}"
        );

        let source = format!(
            "step = {name}(name='old')\nasync def run(wf, inputs): pass\nworkflow(name='w', run=run)"
        );
        let event = inspect("main.py", Bundle::from([("main.py".into(), source)]));
        assert!(
            matches!(&event, Event::Failed { diagnostic } if diagnostic.code == DiagnosticCode::Syntax && diagnostic.line == 1),
            "{name}: {event:?}"
        );
    }
}

#[test]
fn direct_calls_require_inspectable_settings_even_when_unreachable() {
    for expr in [
        "run_shell(inputs['cmd'])",
        "fork(inputs['point'], 'go', check=False)",
        "start_chat(inputs['cmd'], agent_id='shell')",
        "start_chat('ok', agent_id=inputs['agent'])",
        "start_chat('ok', permission_mode=inputs['mode'])",
        "start_chat('ok', script_permissions={'mode':inputs['mode']})",
        "ask('choose', fields=inputs['fields'])",
        "ask('choose', fields={'x':'text'}, choices=[{'id':'y'}])",
        "collect_signals('go', signal='name', schema=inputs['schema'])",
        "run('writer')",
        "send_message('id','body')",
    ] {
        let source = format!(
            "async def run(wf, inputs):\n    if False: await wf.{expr}\nworkflow(name='w',run=run)"
        );
        let (worker, event) = workflow_pass(Profile::Inspect, &source);
        assert!(
            matches!(
                event,
                Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: DiagnosticCode::Syntax,
                        line: 2,
                        ..
                    }
                }
            ),
            "{expr}: {event:?}"
        );
        worker.end();
    }
}

fn resolve_prior_turn(worker: &mut Worker, mut event: Event, next: &str) -> Event {
    for (call, value) in [
        (
            1,
            HostValue::Ref {
                key: "start".into(),
            },
        ),
        (2, HostValue::Ref { key: next.into() }),
        (3, HostValue::Ack {}),
        (4, HostValue::Ref { key: "root".into() }),
        (
            5,
            HostValue::Checkpoint {
                key: "secret".into(),
                display: "display".into(),
                value: Some(json!({"error":null})),
            },
        ),
    ] {
        assert!(matches!(event, Event::Call { .. }), "{event:?}");
        event = if call == 5 {
            assert_eq!(
                worker.send(Command::Park { call }),
                Event::Waiting {
                    pending: vec![call]
                }
            );
            worker.send(Command::Resolve { call, value })
        } else {
            worker.send(Command::Reply { call, value })
        };
    }
    event
}

#[test]
fn signal_producer_data_projects_nested_checkpoints_without_granting_authority() {
    for (method, callback, subscriber) in [
        ("collect_signals", "", "item"),
        ("each_signal", ", callback=consume", "item"),
        ("each", ", subscribers={'review':consume}", "review"),
    ] {
        let source = format!("async def run(wf, inputs):
    async def consume(branch, item): return item
    prior = await wf.start_chat_blocking('go')
    data = {{'prior':[prior, None], 'literal':{{'$checkpoint':'authored'}}}}
    return await wf.{method}('produce', signal='finding', schema={{'value':'json'}}, data=data{callback})
workflow(name='w',run=run)");
        let (mut worker, event) = workflow_pass(Profile::Workflow, &source);
        let event = resolve_prior_turn(&mut worker, event, "producer");
        let Event::Call { request } = event else {
            panic!("{method}: {event:?}")
        };
        assert_eq!(
            request.method,
            Method::Group {
                name: "each".into()
            }
        );
        assert_eq!(
            request.args,
            [
                Argument::Ref {
                    key: "producer".into()
                },
                Argument::Data {
                    value: json!("finding")
                },
                Argument::Data {
                    value: json!({
                        "prompt":"produce",
                        "data":{
                            "prior":[{"error":null,"checkpoint":{"$checkpoint":"display"}},null],
                            "literal":{"$checkpoint":"authored"}
                        }
                    })
                },
                Argument::Data {
                    value: json!([subscriber])
                },
            ],
            "{method}"
        );
        worker.end();
    }
}

#[test]
fn only_unconditional_single_literal_assignments_fix_a_project() {
    let spec = "create_project_spec(executor_id='local', project_path='/src')";
    for (assignment, fixed) in [
        (format!("p = {spec}"), true),
        (format!("p = {spec}\n    p['project_path'] = '/dst'"), false),
        (format!("p = {spec}\n    alias = p"), false),
        (format!("p = {spec}\n    use = p['executor_id']"), false),
        (format!("p = {spec}\n    p = inputs['next']"), false),
        (format!("if True: p = {spec}"), false),
        (format!("for i in [0]: p = {spec}"), false),
        (
            "p = create_project_spec(executor_id='local', project_path=inputs['path'])".into(),
            false,
        ),
    ] {
        let source = format!(
            "async def main(wf, inputs):\n    {assignment}\n    return await wf.run_shell('pwd', project=p)\nworkflow(name='w',run=main)"
        );
        let (worker, event) = workflow_pass(Profile::Inspect, &source);
        assert!(
            matches!(&event,Event::Call{request} if matches!(&request.args[0],Argument::Data{value} if value.get("project").is_some()==fixed && value.get("project_dynamic").is_none()==fixed)),
            "{assignment}: {event:?}"
        );
        worker.end();
    }
}

#[test]
fn checkpoint_is_opaque_for_fork_and_projected_inside_data() {
    let source="async def run(wf, inputs):
    turn = await wf.start_chat_blocking('go', project=create_project_spec(executor_id='remote', project_path='/src'))
    return await wf.fork(turn['checkpoint'], 'next', data={'turns':[turn, None]})
workflow(name='w', run=run)";
    let (mut worker, mut event) = workflow_pass(Profile::Workflow, source);
    assert!(
        matches!(&event,Event::Call{request} if matches!(&request.args[0],Argument::Data{value} if value["project"]==json!({"kind":"project","executor_id":"remote","project_path":"/src"}))),
        "{event:?}"
    );
    event = resolve_prior_turn(&mut worker, event, "fork");
    assert!(
        matches!(&event,Event::Call{request} if request.args==[Argument::Ref{key:"fork".into()},Argument::Ref{key:"secret".into()},Argument::Data{value:json!({"prompt":"next","data":{"turns":[{"error":null,"checkpoint":{"$checkpoint":"display"}},null]}})}]),
        "{event:?}"
    );
    worker.end();
}

#[test]
fn signal_collection_returns_ordered_payloads_without_revealing_refs() {
    let source = "async def run(wf, inputs):
    return await wf.collect_signals('go', signal='finding', schema={'value':'json'})
workflow(name='w',run=run)";
    let (mut worker, mut event) = workflow_pass(Profile::Workflow, source);
    for (call, value) in [
        (
            1,
            HostValue::Ref {
                key: "producer".into(),
            },
        ),
        (2, HostValue::Ack {}),
        (3, HostValue::Ref { key: "root".into() }),
        (
            4,
            HostValue::Ref {
                key: "stream".into(),
            },
        ),
        (
            5,
            HostValue::Delivery {
                value: json!({"key":"k","data":{"value":[null]}}),
                keys: vec!["child".into()],
            },
        ),
    ] {
        assert!(matches!(event, Event::Call { .. }), "{event:?}");
        event = if call == 5 {
            assert_eq!(
                worker.send(Command::Park { call }),
                Event::Waiting {
                    pending: vec![call]
                }
            );
            worker.send(Command::Resolve { call, value })
        } else {
            worker.send(Command::Reply { call, value })
        };
    }
    for call in 6..=7 {
        assert!(
            matches!(&event,Event::Call{request} if matches!(request.method,Method::BranchDone{}|Method::Delivery{})),
            "{event:?}"
        );
        event = if matches!(&event,Event::Call{request} if matches!(request.method,Method::Delivery{}))
        {
            worker.send(Command::Park { call })
        } else {
            worker.send(Command::Reply {
                call,
                value: HostValue::Ack {},
            })
        };
    }
    let Event::Waiting { pending } = event else {
        panic!("{event:?}")
    };
    let event = worker.send(Command::Resolve {
        call: pending[0],
        value: HostValue::Ack {},
    });
    assert_eq!(
        event,
        Event::Finished {
            output: Box::new(PassOutput::Workflow {
                value: json!([{"key":"k","data":{"value":[null]}}])
            })
        }
    );
    worker.end();
}

#[test]
fn model_constructor_checks_route_and_keeps_nullable_keys() {
    for invalid in [
        "executor_id='  ',agent_id='a',model='m'",
        "executor_id='e',agent_id='a',model='m',endpoint_id='orphan'",
        "'e','a','m'",
    ] {
        let source = format!(
            "async def run(wf, inputs): return await wf.start_chat('go',model=create_model_spec({invalid}))\nworkflow(name='w',run=run)"
        );
        let (worker, event) = workflow_pass(Profile::Inspect, &source);
        assert!(matches!(event, Event::Failed { .. }), "{event:?}");
        worker.end();
    }
    let source="async def run(wf, inputs):
    model = create_model_spec(executor_id='remote',agent_id='a',model='m',provider_id='p',endpoint_id='x')
    return [executor_of(model),model]
workflow(name='w',run=run)";
    let (mut worker, event) = workflow_pass(Profile::Workflow, source);
    assert!(matches!(event, Event::Call { .. }), "{event:?}");
    let event = worker.send(Command::Reply {
        call: 1,
        value: HostValue::Ack {},
    });
    assert!(matches!(event, Event::Call { .. }), "{event:?}");
    let event = worker.send(Command::Reply {
        call: 2,
        value: HostValue::Ref { key: "root".into() },
    });
    assert_eq!(
        event,
        Event::Finished {
            output: Box::new(PassOutput::Workflow {
                value: json!(["remote",{"kind":"model","executor_id":"remote","agent_id":"a","model":"m","provider_id":"p","endpoint_id":"x","reasoning_effort":null}])
            })
        }
    );
    worker.end();
}

#[test]
fn workflow_stub_matches_direct_calls() {
    use ruff_python_ast::Stmt;
    use ruff_text_size::Ranged;
    use std::collections::BTreeSet;

    let stub = include_str!("../../../docs/garcon_workflow.pyi");
    let module = ruff_python_parser::parse_module(stub).unwrap();
    fn class_body<'a>(body: &'a [Stmt], name: &str) -> &'a [Stmt] {
        body.iter()
            .find_map(|stmt| match stmt {
                Stmt::ClassDef(c) if c.name.as_str() == name => Some(&c.body[..]),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    let body = &module.syntax().body;
    let text = |expr: &ruff_python_ast::Expr| &stub[expr.start().to_usize()..expr.end().to_usize()];
    let runtime = ruff_python_parser::parse_module(include_str!("../src/workflow.py")).unwrap();
    let tickets = class_body(&runtime.syntax().body, "_g_tickets")
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::FunctionDef(f) if f.is_async => Some(f.name.as_str()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let option_types = body
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::ClassDef(c)
                if c.name.as_str().starts_with("Ticket")
                    && c.name.as_str().ends_with("Options") =>
            {
                Some(c.name.as_str())
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let mut positional = BTreeSet::new();
    let mut keywords = BTreeSet::new();
    for stmt in class_body(body, "_Tickets") {
        let Stmt::FunctionDef(f) = stmt else { continue };
        let name = f.name.as_str();
        let args = &f.parameters;
        assert!(
            f.is_async
                && matches!(&f.decorator_list[..], [d] if text(&d.expression) == "overload")
                && args.posonlyargs.is_empty()
                && args.vararg.is_none()
                && args.kwonlyargs.is_empty(),
            "{name}"
        );
        let result = text(f.returns.as_deref().unwrap());
        match (&args.args[..], args.kwarg.as_ref()) {
            ([_, options], None) => {
                let ty = text(options.parameter.annotation.as_deref().unwrap());
                assert!(
                    options.default.is_none() && option_types.contains(ty),
                    "{name}"
                );
                positional.insert((name, format!("Unpack[{ty}]"), result));
            }
            ([_], Some(options)) => {
                let ty = text(options.annotation.as_deref().unwrap());
                keywords.insert((name, ty.to_owned(), result));
            }
            _ => panic!("unexpected ticket arguments for {name}"),
        }
    }
    assert_eq!(positional, keywords);
    assert_eq!(
        positional
            .iter()
            .map(|entry| entry.0)
            .collect::<BTreeSet<_>>(),
        tickets
    );

    let mut methods = BTreeSet::new();
    let mut signatures = BTreeSet::new();
    for stmt in class_body(body, "Workflow") {
        let Stmt::FunctionDef(f) = stmt else { continue };
        let name = f.name.as_str();
        methods.insert(name);
        assert!(f.is_async, "{name}");
        let args = &f.parameters;
        let resume = matches!(name, "resume_chat" | "resume_chat_blocking");
        let keyword = |key: &str| {
            args.kwonlyargs
                .iter()
                .find(|a| a.parameter.name.as_str() == key)
        };
        let optional = |key: &str, ty: &str| {
            keyword(key).is_some_and(|a| {
                a.default.is_some() && a.parameter.annotation.as_deref().map(text) == Some(ty)
            })
        };
        for (key, expected) in [
            ("check", name.ends_with("_blocking") || name == "get_turn"),
            ("wait", name == "get_turn"),
            ("allow_steer", resume),
        ] {
            assert_eq!(keyword(key).is_some(), expected, "{name}.{key}");
            if expected {
                assert!(optional(key, "bool"), "{name}.{key}");
            }
        }
        if name == "ask"
            || resume
            || name.starts_with("start_chat")
            || name.starts_with("run_shell")
        {
            assert!(optional("data", "dict[str, Value]"), "{name}.data");
        }
        if name.starts_with("start_chat") || name.starts_with("run_shell") {
            assert!(optional("project", "ProjectSpec"), "{name}.project");
        }
        let result = text(f.returns.as_deref().unwrap());
        for a in args.args.iter().skip(1) {
            let key = a.parameter.name.as_str();
            let ty = text(a.parameter.annotation.as_deref().unwrap());
            signatures.insert((name, key, ty, result));
        }
    }
    let names = "start_chat start_chat_blocking resume_chat resume_chat_blocking get_turn run_shell run_shell_blocking fork ask parallel each each_signal collect_signals checkpoint stop_chat list_chats read_chat search_transcripts schedule sleep_until";
    assert_eq!(methods, names.split_whitespace().collect());
    for signature in [
        ("start_chat", "prompt", "str", "ChatReceipt"),
        ("start_chat", "prompt", "LiteralString", "ShellReceipt"),
        ("start_chat_blocking", "prompt", "str", "ChatTurnResult"),
        (
            "start_chat_blocking",
            "prompt",
            "LiteralString",
            "ShellTurnResult",
        ),
        ("resume_chat", "chat_id", "str", "ChatReceipt"),
        ("resume_chat", "prompt", "str", "ChatReceipt"),
        ("resume_chat_blocking", "prompt", "str", "ChatTurnResult"),
        ("resume_chat_blocking", "chat_id", "str", "ChatTurnResult"),
        ("run_shell", "command", "LiteralString", "ShellReceipt"),
        (
            "run_shell_blocking",
            "command",
            "LiteralString",
            "ShellTurnResult",
        ),
        ("get_turn", "receipt", "ChatReceipt", "ChatTurnResult"),
        ("get_turn", "receipt", "ShellReceipt", "ShellTurnResult"),
        ("get_turn", "receipt", "TurnReceipt", "TurnResult"),
        ("fork", "checkpoint", "Checkpoint", "ChatTurnResult"),
    ] {
        assert!(signatures.contains(&signature), "{signature:?}");
    }
}

#[test]
fn literal_selections_reach_the_workflow_declaration() {
    let source = "async def run(wf, inputs):
    return await wf.start_chat('go', model='small', project=None)
workflow(name='w',run=run)";
    let (worker, event) = workflow_pass(Profile::Workflow, source);
    assert!(
        matches!(&event, Event::Call { request }
            if matches!(request.args.as_slice(), [Argument::Data { value }]
                if value["model"] == "small" && value.get("project") == Some(&json!(null)))),
        "{event:?}"
    );
    worker.end();
}
