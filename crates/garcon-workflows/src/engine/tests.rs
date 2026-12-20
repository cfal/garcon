use super::*;
use garcon_contract::workflows::{WorkflowBundle, WorkflowSemanticsVersion};
use garcon_eval_protocol::Argument;
use std::sync::{Arc, atomic::AtomicBool};
#[test]
fn long_simulated_chat_ids_hash_raw_operation_bytes() {
    let operation = format!("sim/1:verify:{}/1", "%C3%A9".repeat(20));
    let chat = simulated_chat(&operation, 2).expect("valid simulated chat");
    assert_eq!(
        chat.as_str(),
        "sim:sim/hash:de528cd6a888d9346d5818b95c0a83f5f29b5578f6221c325ddcfa28d7db0ccd:2"
    );
}

thread_local! {
    static CLOSED: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
    static OPENED: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}
struct Mock {
    next: u32,
    action: String,
    members: Vec<String>,
}
fn open(
    profile: Profile,
    _: Instant,
    _: Arc<AtomicBool>,
) -> Result<Box<dyn EvaluatorPass>, PassFailure> {
    assert_eq!(profile, Profile::Workflow);
    OPENED.set(OPENED.get() + 1);
    Ok(Box::new(Mock {
        next: 0,
        action: String::new(),
        members: Vec::new(),
    }))
}
impl EvaluatorPass for Mock {
    fn close(self: Box<Self>) -> Result<(), PassFailure> {
        CLOSED.set(CLOSED.get() + 1);
        Ok(())
    }
    fn advance(&mut self, cmd: Command) -> Result<Event, PassFailure> {
        self.next += 1;
        let data = |value| Argument::Data { value };
        let (method, receiver, args) = match (self.next, cmd) {
            (1, Command::Begin { .. }) => (
                Wire::Declaration {
                    name: "agent".into(),
                },
                None,
                vec![data(json!({"name":"write","prompt":"Draft."}))],
            ),
            (
                2,
                Command::Reply {
                    value: HostValue::Ref { key },
                    ..
                },
            ) => {
                self.action = key;
                (
                    Wire::Declaration {
                        name: "workflow".into(),
                    },
                    None,
                    vec![data(json!({"name":"Release"}))],
                )
            }
            (3, Command::Reply { .. }) => (
                Wire::Group {
                    name: "root".into(),
                },
                None,
                vec![],
            ),
            (
                4,
                Command::Reply {
                    value: HostValue::Ref { key },
                    ..
                },
            ) => (
                Wire::Group {
                    name: "parallel".into(),
                },
                Some(key),
                vec![data(json!(["a", "b"]))],
            ),
            (
                5,
                Command::Reply {
                    value: HostValue::Refs { keys },
                    ..
                },
            ) => {
                self.members = keys;
                (
                    Wire::Operation { name: "run".into() },
                    Some(self.members[0].clone()),
                    vec![
                        Argument::Ref {
                            key: self.action.clone(),
                        },
                        data(json!({})),
                    ],
                )
            }
            (6, Command::Park { call: 5 }) => (
                Wire::Operation { name: "run".into() },
                Some(self.members[1].clone()),
                vec![
                    Argument::Ref {
                        key: self.action.clone(),
                    },
                    data(json!({})),
                ],
            ),
            (7, Command::Park { call: 6 }) => {
                return Ok(Event::Waiting {
                    pending: vec![6, 5],
                });
            }
            (8, Command::Resolve { call: 6, .. }) => {
                (Wire::BranchDone {}, Some(self.members[1].clone()), vec![])
            }
            (9, Command::Reply { call: 7, .. }) => return Ok(Event::Waiting { pending: vec![5] }),
            (10, Command::Resolve { call: 5, .. }) => {
                (Wire::BranchDone {}, Some(self.members[0].clone()), vec![])
            }
            (11, Command::Reply { call: 8, .. }) => {
                return Ok(Event::Finished {
                    output: Box::new(PassOutput::Workflow {
                        value: json!("b,a"),
                    }),
                });
            }
            _ => return Err(PassFailure::Protocol),
        };
        Ok(Event::Call {
            request: Box::new(ProposedCall {
                call: match self.next {
                    8 => 7,
                    10 => 8,
                    n => n,
                },
                method,
                receiver,
                args,
                file: "workflow.py".into(),
                line: 1,
                column: 1,
            }),
        })
    }
}
fn loaded_engine() -> Engine {
    CLOSED.set(0);
    OPENED.set(0);
    let source = WorkflowBundle {
        run_defaults: None,
        entry: "workflow.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("workflow.py".into(), "pass".into())]),
    };
    let bundle = Bundle::capture(&source, &Limits::SERVER).expect("bundle");
    let engine = Engine::load_with(
        &bundle,
        Domain::Simulation,
        &WorkflowData::new(),
        &Limits::SERVER,
        &Interrupt::new(),
        open,
    )
    .ok()
    .expect("workflow declarations");
    assert_eq!(OPENED.get(), 1);
    engine
}

#[test]
fn trace_budget_counts_encoded_bytes_and_accepts_the_exact_limit() {
    let mut engine = loaded_engine();
    let data = WorkflowData::from([("résumé".into(), json!(["a\nb", "\"", "火"]))]);
    let cause = WorkflowCause::Entry;
    let limit = record_value(&data).to_string().len() + serde_json::to_vec(&cause).unwrap().len();
    engine.limits.max_trace_bytes = limit;

    assert!(engine.charge_trace(&data, engine.trace_size(&cause)));
    assert_eq!(engine.trace_bytes, limit);
    assert!(!engine.charge_bytes(1));
    assert_eq!(engine.diagnostics[0].code, "trace-limit");
}

#[test]
fn changed_approval_closes_before_the_root_receiver_is_released() {
    let mut engine = loaded_engine();
    let mut approved = engine.program.clone();
    approved.actions[0].prompt = Some("Changed.".into());
    engine.begin(&WorkflowData::new(), Some(&approved), BTreeMap::new());
    assert!(engine.command.is_none());
    assert!(engine.branches.is_empty());
    let result = engine.finish(0);
    assert_eq!(result.status, EvaluationStatus::Invalid);
    assert_eq!(result.diagnostics[0].code, "history-mismatch");
    assert!(result.operations.is_empty());
    assert_eq!(CLOSED.get(), 1);
}
fn waiting_engine() -> Engine {
    let mut engine = loaded_engine();
    engine.begin(&WorkflowData::new(), None, BTreeMap::new());
    engine.drive();
    assert_eq!(engine.ops.len(), 2);
    assert_eq!(engine.ops[0].id, "sim/1:a/1");
    assert_eq!(engine.ops[1].id, "sim/1:b/1");
    engine
}
#[test]
fn replay_resumes_only_observed_member_and_reaps_one_workflow_pass() {
    let mut engine = waiting_engine();
    for index in [1, 0] {
        let op = &engine.ops[index];
        let entry = JournalEntry {
            operation: op.key.clone(),
            intent: op.intent.clone(),
            attempt: 1,
            observation: WorkflowObservation::Agent {
                text: "draft".into(),
            },
            agent_chat_id: None,
            admitted_turn_id: None,
            checkpoint: None,
            occurrence_id: None,
        };
        engine.apply(&entry).expect("recorded answer");
        engine.drive();
        assert_eq!(engine.is_finished(), index == 0);
    }
    let evaluation = engine.finish(2);
    assert_eq!(evaluation.result, Some(json!("b,a")));
    assert_eq!(CLOSED.get(), 1);
}

#[test]
fn operational_failures_are_distinct_from_content_limits() {
    for fault in [
        PassFailure::Unavailable,
        PassFailure::Busy,
        PassFailure::Crash,
        PassFailure::Io,
        PassFailure::Protocol,
    ] {
        assert_eq!(pass::failure(fault).code, "evaluator-unavailable");
    }
    assert_eq!(pass::failure(PassFailure::MemoryLimit).code, "memory-limit");
    assert_eq!(pass::failure(PassFailure::Cancelled).code, "cancelled");
}

#[test]
fn advance_failure_discards_speculative_operations_without_a_second_close() {
    let mut engine = waiting_engine();
    engine.command = Some(Command::Resolve {
        call: 99,
        value: HostValue::Ack {},
    });
    engine.drive();
    let evaluation = engine.finish(0);
    assert_eq!(evaluation.status, EvaluationStatus::Error);
    assert!(evaluation.operations.is_empty());
    assert_eq!(evaluation.diagnostics[0].code, "evaluator-unavailable");
    assert_eq!(CLOSED.get(), 0);
}

#[test]
fn failed_member_stays_parked_while_sibling_completes() {
    let mut engine = waiting_engine();
    for (index, observation) in [
        WorkflowObservation::Failure {
            message: "failed".into(),
        },
        WorkflowObservation::Agent {
            text: "draft".into(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let op = &engine.ops[index];
        engine
            .apply(&JournalEntry {
                operation: op.key.clone(),
                intent: op.intent.clone(),
                attempt: 1,
                observation,
                agent_chat_id: None,
                admitted_turn_id: None,
                checkpoint: None,
                occurrence_id: None,
            })
            .expect("observation");
        engine.drive();
    }
    assert!(!engine.groups[0].joined);
    let evaluation = engine.finish(2);
    assert_eq!(evaluation.status, EvaluationStatus::Failed);
    assert_eq!(evaluation.operations.len(), 2);
    assert!(evaluation.result.is_none());
}

#[test]
fn source_ranges_follow_original_utf8_and_crlf_bytes() {
    let source = WorkflowBundle {
        run_defaults: None,
        entry: "workflow.py".into(),
        files: BTreeMap::from([("workflow.py".into(), "é\r\n文x\n".into())]),
        semantics_version: WorkflowSemanticsVersion::Monty,
    };
    let bundle = Bundle::capture(&source, &Limits::SERVER).expect("bundle");
    let mut index = SourceIndex::default();
    let range = index
        .source(&bundle, "workflow.py", 2, 2)
        .and_then(|r| r.range)
        .expect("range");
    assert_eq!((range.start, range.end), (7, 8));
    assert!(index.source(&bundle, "workflow.py", 0, 1).is_none());
    assert!(index.source(&bundle, "other.py", 1, 1).is_none());
}

struct FailedPass {
    advance_error: Option<PassFailure>,
    close_result: Result<(), PassFailure>,
}
impl EvaluatorPass for FailedPass {
    fn advance(&mut self, _: Command) -> Result<Event, PassFailure> {
        if let Some(e) = self.advance_error {
            return Err(e);
        }
        Ok(Event::Failed {
            diagnostic: garcon_eval_protocol::EvalDiagnostic {
                code: garcon_eval_protocol::DiagnosticCode::DataLimit,
                file: "workflow.py".into(),
                line: 1,
                column: 1,
                message: "Too large".into(),
            },
        })
    }
    fn close(self: Box<Self>) -> Result<(), PassFailure> {
        assert!(self.advance_error.is_none());
        self.close_result
    }
}

#[test]
fn declaration_diagnostics_require_a_clean_close_and_advance_errors_are_final() {
    let bundle = Bundle::capture(
        &WorkflowBundle {
            run_defaults: None,
            entry: "workflow.py".into(),
            files: BTreeMap::from([("workflow.py".into(), "pass".into())]),
            semantics_version: WorkflowSemanticsVersion::Monty,
        },
        &Limits::SERVER,
    )
    .expect("bundle");
    let cases: [(pass::Factory, EvaluationStatus, &str); 5] = [
        (
            |_, _, _| {
                Ok(Box::new(FailedPass {
                    advance_error: Some(PassFailure::Cancelled),
                    close_result: Err(PassFailure::Protocol),
                }))
            },
            EvaluationStatus::Cancelled,
            "cancelled",
        ),
        (
            |_, _, _| {
                Ok(Box::new(FailedPass {
                    advance_error: Some(PassFailure::DeadlineExceeded),
                    close_result: Err(PassFailure::Protocol),
                }))
            },
            EvaluationStatus::Error,
            "deadline-exceeded",
        ),
        (
            |_, _, _| {
                Ok(Box::new(FailedPass {
                    advance_error: None,
                    close_result: Ok(()),
                }))
            },
            EvaluationStatus::Invalid,
            "invalid-declaration",
        ),
        (
            |_, _, _| {
                Ok(Box::new(FailedPass {
                    advance_error: None,
                    close_result: Err(PassFailure::Crash),
                }))
            },
            EvaluationStatus::Error,
            "evaluator-unavailable",
        ),
        (
            |_, _, _| {
                Ok(Box::new(FailedPass {
                    advance_error: None,
                    close_result: Err(PassFailure::Protocol),
                }))
            },
            EvaluationStatus::Error,
            "evaluator-unavailable",
        ),
    ];
    for (open, status, code) in cases {
        let halt = pass::load(
            &bundle,
            &Limits::SERVER,
            &Interrupt::new(),
            PassInput::Inspect {
                entry: "workflow.py".into(),
                bundle: bundle.files().clone(),
            },
            open,
        )
        .err()
        .expect("failed inspection");
        assert_eq!(halt.status, status);
        assert_eq!(halt.diagnostics[0].code, code);
    }
}

#[test]
fn repeated_prompts_stop_at_the_aggregate_program_budget() {
    let bundle = Bundle::capture(
        &WorkflowBundle {
            run_defaults: None,
            entry: "workflow.py".into(),
            files: BTreeMap::from([("workflow.py".into(), "pass".into())]),
            semantics_version: WorkflowSemanticsVersion::Monty,
        },
        &Limits::SERVER,
    )
    .expect("bundle");
    let mut decl = Declarations::default();
    for index in 0..5 {
        let call = ProposedCall {
            call: index + 1,
            file: "workflow.py".into(),
            line: 1,
            column: 1,
            receiver: None,
            method: Wire::Declaration {
                name: "agent".into(),
            },
            args: vec![Argument::Data {
                value: json!({"name":format!("a{index}"),"prompt":"x".repeat(240000)}),
            }],
        };
        let result = decl.register(
            &bundle,
            &call,
            "agent",
            None,
            Limits::SERVER.max_program_bytes,
        );
        assert_eq!(result.is_ok(), index < 4);
    }
    assert_eq!(decl.actions.len(), 4);
}

#[test]
fn execution_diagnostic_is_discarded_on_nonzero_exit_or_trailing_output() {
    for fault in [PassFailure::Crash, PassFailure::Protocol] {
        let mut engine = loaded_engine();
        let session = engine
            .session
            .replace(Box::new(FailedPass {
                advance_error: None,
                close_result: Err(fault),
            }))
            .expect("loaded");
        session.close().expect("close declaration fixture");
        engine.begin(&WorkflowData::new(), None, BTreeMap::new());
        engine.drive();
        assert_eq!(engine.diagnostics[0].code, "runtime");
        let evaluation = engine.finish(0);
        assert_eq!(evaluation.status, EvaluationStatus::Error);
        assert_eq!(evaluation.diagnostics.len(), 1);
        assert_eq!(evaluation.diagnostics[0].code, "evaluator-unavailable");
        assert!(evaluation.operations.is_empty());
        assert!(evaluation.result.is_none());
    }
}

#[test]
fn bundled_text_checks_json_escaping_before_replying() {
    let request = ProposedCall {
        call: 1,
        file: "main.py".into(),
        line: 1,
        column: 1,
        receiver: None,
        method: Wire::Declaration {
            name: "bundled_text".into(),
        },
        args: vec![Argument::Data {
            value: json!("data.txt"),
        }],
    };
    let limit = Limits::SERVER.max_program_bytes;
    let reply = |text: String| {
        let bundle = Bundle::capture(
            &WorkflowBundle {
                run_defaults: None,
                entry: "main.py".into(),
                files: BTreeMap::from([
                    ("main.py".into(), "bundled_text('data.txt')".into()),
                    ("data.txt".into(), text),
                ]),
                semantics_version: WorkflowSemanticsVersion::Monty,
            },
            &Limits::SERVER,
        )
        .expect("captured");
        Declarations::default().register(&bundle, &request, "bundled_text", None, limit)
    };
    let mut text = "\u{1}".repeat(limit / 6);
    let size = garcon_eval_protocol::encode(&text, limit)
        .expect("encoded text")
        .len();
    text.push_str(&"x".repeat(limit - size));
    assert_eq!(
        garcon_eval_protocol::encode(&text, limit)
            .expect("exact limit")
            .len(),
        limit
    );
    assert_eq!(
        reply(text.clone()),
        Ok(HostValue::Data { value: json!(text) })
    );
    text.push('x');
    for too_large in [text, "\u{1}".repeat(350_000)] {
        assert!(
            reply(too_large)
                .expect_err("oversized text")
                .contains("bundled_text")
        );
    }
}
