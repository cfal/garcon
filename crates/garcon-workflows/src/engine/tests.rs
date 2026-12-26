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
                    name: "site".into(),
                },
                None,
                vec![data(
                    json!({"method":"start_chat_blocking","name":"write","prompt":"Draft."}),
                )],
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
                    Wire::Operation {
                        name: "start_chat_blocking".into(),
                    },
                    Some(self.members[0].clone()),
                    vec![
                        Argument::Ref {
                            key: self.action.clone(),
                        },
                        data(json!({"prompt":"Draft."})),
                    ],
                )
            }
            (6, Command::Park { call: 5 }) => (
                Wire::Operation {
                    name: "start_chat_blocking".into(),
                },
                Some(self.members[1].clone()),
                vec![
                    Argument::Ref {
                        key: self.action.clone(),
                    },
                    data(json!({"prompt":"Draft."})),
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
                detail: None,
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
                name: "site".into(),
            },
            args: vec![Argument::Data {
                value: json!({"method":"start_chat_blocking","name":format!("a{index}"),"prompt":"x".repeat(240000)}),
            }],
        };
        let result = decl.register(
            &bundle,
            &call,
            "site",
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

fn observation_for(op: &Op, observation: WorkflowObservation) -> JournalEntry {
    JournalEntry {
        operation: op.key.clone(),
        intent: op.intent.clone(),
        attempt: Engine::next_attempt(op),
        observation,
        agent_chat_id: None,
        admitted_turn_id: None,
        checkpoint: None,
        occurrence_id: None,
    }
}

#[test]
fn snapshots_require_the_confirmed_turn_and_never_retry_a_checked_read() {
    for wait in [true, false] {
        for check in [true, false] {
            for status in [
                WorkflowTurnStatus::Running,
                WorkflowTurnStatus::Completed,
                WorkflowTurnStatus::Failed,
                WorkflowTurnStatus::Unknown,
                WorkflowTurnStatus::Interrupted,
            ] {
                let mut engine = waiting_engine();
                let receipt = WorkflowTurnReceipt {
                    receipt_id: "r".into(),
                    chat_id: "sim:sim/1:1".into(),
                    turn_id: "one".into(),
                    kind: WorkflowTurnKind::Chat,
                    delivery: WorkflowDelivery::Started,
                };
                engine.host.receipts.insert("r".into(), receipt.clone());
                let request = &mut engine.ops[1].request;
                request.kind = WorkflowOperationKind::GetTurn;
                request.data = WorkflowData::from([
                    ("receipt".into(), json!(receipt)),
                    ("wait".into(), json!(wait)),
                    ("check".into(), json!(check)),
                ]);
                let failed = !matches!(
                    status,
                    WorkflowTurnStatus::Running | WorkflowTurnStatus::Completed
                );
                let make = |turn: &str| WorkflowObservation::Turn {
                    result: WorkflowTurnResult::Chat {
                        chat_id: receipt.chat_id.clone(),
                        turn_id: turn.into(),
                        delivery: receipt.delivery,
                        status,
                        error: failed.then(|| "problem".into()),
                        text: (status == WorkflowTurnStatus::Completed).then(String::new),
                        checkpoint: None,
                    },
                };
                assert!(
                    engine
                        .apply(&observation_for(&engine.ops[1], make("two")))
                        .is_err()
                );
                let applied = engine.apply(&observation_for(&engine.ops[1], make("one")));
                if wait && status == WorkflowTurnStatus::Running {
                    assert!(applied.is_err());
                    continue;
                }
                applied.unwrap();
                let op = &engine.ops[1];
                assert_eq!(op.result.is_some(), !(failed && check));
                if op.status == WorkflowOperationStatus::Failed {
                    assert!(Engine::accepts(op, &engine.domain).is_empty())
                }
                if let Some(value) = &op.result {
                    assert_eq!(value["turn_id"], "one");
                    assert_eq!(value["checkpoint"], Value::Null);
                    if status == WorkflowTurnStatus::Completed {
                        assert_eq!(value["text"], "")
                    }
                }
            }
        }
    }
}

#[test]
fn truncated_shell_output_completes_with_its_retained_text() {
    let mut engine = waiting_engine();
    engine.program.actions[0].kind = garcon_contract::workflows::WorkflowActionKind::Shell;
    engine.ops[1].request.kind = WorkflowOperationKind::Shell;
    let entry = observation_for(
        &engine.ops[1],
        WorkflowObservation::Shell {
            exit_code: 0,
            output: "retained".into(),
            complete: false,
        },
    );
    engine.apply(&entry).unwrap();
    let op = &engine.ops[1];
    assert_eq!(op.status, WorkflowOperationStatus::Completed);
    let result = op.result.as_ref().unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(result["exit_code"], 0);
    assert_eq!(result["output"], "retained");
    assert_eq!(result["complete"], false);
}

#[test]
fn replayed_incomplete_shell_result_stays_unknown() {
    let mut engine = waiting_engine();
    engine.program.actions[0].kind = garcon_contract::workflows::WorkflowActionKind::Shell;
    engine.ops[1].request.kind = WorkflowOperationKind::Shell;
    let entry = observation_for(
        &engine.ops[1],
        WorkflowObservation::Turn {
            result: WorkflowTurnResult::Shell {
                chat_id: "sim:sim/1:b/1:1".into(),
                turn_id: "sim-turn:sim/1:b/1".into(),
                delivery: WorkflowDelivery::Started,
                status: WorkflowTurnStatus::Unknown,
                error: Some(
                    "The command has no confirmed successful exit with complete output.".into(),
                ),
                exit_code: Some(0),
                output: Some("retained".into()),
                complete: Some(false),
            },
        },
    );
    engine.apply(&entry).unwrap();
    let op = &engine.ops[1];
    assert_eq!(op.status, WorkflowOperationStatus::Unknown);
    assert!(op.result.is_none());
    assert_eq!(
        op.turn.as_ref().map(|turn| turn.result.status()),
        Some(WorkflowTurnStatus::Unknown)
    );
}

#[test]
fn shell_failure_is_data_only_when_unchecked() {
    for check in [true, false] {
        let mut engine = waiting_engine();
        engine.program.actions[0].kind = garcon_contract::workflows::WorkflowActionKind::Shell;
        engine.ops[1].request.kind = WorkflowOperationKind::Shell;
        engine.ops[1]
            .request
            .data
            .insert("check".into(), json!(check));
        let entry = observation_for(
            &engine.ops[1],
            WorkflowObservation::Shell {
                exit_code: 7,
                output: "error".into(),
                complete: true,
            },
        );
        engine.apply(&entry).unwrap();
        let op = &engine.ops[1];
        if check {
            assert_eq!(op.status, WorkflowOperationStatus::Failed);
            assert_eq!(Engine::next_attempt(op), 2);
        } else {
            let value = op.result.as_ref().unwrap();
            assert_eq!(value["exit_code"], 7);
            assert_eq!(value["output"], "error");
            assert!(Engine::accepts(op, &engine.domain).is_empty());
        }
    }
}

#[test]
fn a_dynamic_destination_must_be_approved_as_a_complete_typed_selection() {
    let mut engine = loaded_engine();
    let action = &mut engine.program.actions[0];
    action.settings.dynamic_model = true;
    action.settings.dynamic_project = true;
    let model = json!({"kind":"model","executorId":"worker","agentId":"writer","model":"alpha","apiProviderId":"route","modelEndpointId":"endpoint","thinkingMode":null});
    let project = json!({"kind":"project","executorId":"worker","projectPath":"/work"});
    let values = WorkflowData::from([
        ("model".into(), model.clone()),
        ("project".into(), project.clone()),
    ]);
    let mut invocation = json!({"prompt":"Check","model":crate::records::python(model),"project":crate::records::python(project)});
    let capture = |e: &Engine, value: &Value| {
        e.host.capture(
            &e.bindings,
            &e.program,
            "start_chat_blocking",
            &[
                Argument::Ref {
                    key: e.bindings.handles.keys().next().unwrap().clone(),
                },
                Argument::Data {
                    value: value.clone(),
                },
            ],
            None,
            e.limits.max_value_bytes,
        )
    };
    assert!(capture(&engine, &invocation).is_err());
    use garcon_contract::workflows::WorkflowFieldType;
    engine.host.approve(
        &BTreeMap::from([
            ("model".into(), WorkflowFieldType::Model),
            ("project".into(), WorkflowFieldType::ProjectAllowNew),
        ]),
        &values,
    );
    assert!(capture(&engine, &invocation).is_ok());
    invocation["model"]["provider_id"] = json!("other");
    assert!(capture(&engine, &invocation).is_err());
    invocation["model"]["provider_id"] = json!("route");
    invocation["project"]["executor_id"] = json!("different");
    assert!(capture(&engine, &invocation).is_err());
}

#[test]
fn receipt_copies_must_match_every_recorded_field() {
    let mut engine = loaded_engine();
    engine.program.actions[0].kind = garcon_contract::workflows::WorkflowActionKind::GetTurn;
    let receipt = WorkflowTurnReceipt {
        receipt_id: "r".into(),
        chat_id: "sim:sim/1:1".into(),
        turn_id: "one".into(),
        kind: WorkflowTurnKind::Chat,
        delivery: WorkflowDelivery::Started,
    };
    let value = crate::records::python(json!(receipt));
    engine.host.receipts.insert("r".into(), receipt);
    let capture = |copy: Value| {
        engine.host.capture(
            &engine.bindings,
            &engine.program,
            "get_turn",
            &[
                Argument::Ref {
                    key: engine.bindings.handles.keys().next().unwrap().clone(),
                },
                Argument::Data {
                    value: json!({"receipt":copy}),
                },
            ],
            None,
            engine.limits.max_value_bytes,
        )
    };
    assert!(capture(value.clone()).is_ok());
    for (name, replacement) in [
        ("receipt_id", "unknown"),
        ("chat_id", "other"),
        ("turn_id", "two"),
        ("kind", "shell"),
        ("delivery", "steered"),
        ("extra", "x"),
    ] {
        let mut copy = value.clone();
        copy[name] = json!(replacement);
        assert!(capture(copy).is_err());
    }
}

#[test]
fn uncertain_turn_reconciliation_cannot_substitute_a_later_turn() {
    let mut engine = waiting_engine();
    let make = |id: &str, status: WorkflowTurnStatus| WorkflowObservation::Turn {
        result: WorkflowTurnResult::Chat {
            chat_id: "sim:sim/1:1".into(),
            turn_id: id.into(),
            delivery: WorkflowDelivery::Started,
            status,
            error: (status == WorkflowTurnStatus::Unknown).then(|| "missing".into()),
            text: (status == WorkflowTurnStatus::Completed).then(String::new),
            checkpoint: None,
        },
    };
    engine
        .apply(&observation_for(
            &engine.ops[1],
            make("one", WorkflowTurnStatus::Unknown),
        ))
        .unwrap();
    assert!(
        engine
            .apply(&observation_for(
                &engine.ops[1],
                make("two", WorkflowTurnStatus::Completed)
            ))
            .is_err()
    );
    engine
        .apply(&observation_for(
            &engine.ops[1],
            make("one", WorkflowTurnStatus::Completed),
        ))
        .unwrap();
    assert_eq!(engine.ops[1].attempts.len(), 1);
}

#[test]
fn failed_producer_with_accepted_work_cannot_start_another_attempt() {
    let mut engine = waiting_engine();
    let producer = &mut engine.ops[1];
    producer.group = Some(0);
    producer.items.insert("queued".into(), WorkflowData::new());
    producer.status = WorkflowOperationStatus::Failed;
    assert!(Engine::accepts(producer, &engine.domain).is_empty());
    assert!(producer.items.contains_key("queued"));
}

#[test]
fn inheritance_depends_on_omitted_arguments_even_when_values_match() {
    let mut bundle = loaded_engine().bundle;
    let model = json!({"kind":"model","executor_id":"worker","agent_id":"writer","model":"alpha","provider_id":null,"endpoint_id":null,"reasoning_effort":null});
    let project = json!({"kind":"project","executor_id":"worker","project_path":"/work"});
    bundle.run_defaults=serde_json::from_value(json!({"modelSpec":crate::records::wire(model.clone()).unwrap(),"projectSpec":crate::records::wire(project.clone()).unwrap()})).unwrap();
    let settings = |bundle: &Bundle, mut args: Value| {
        args["method"] = json!("start_chat_blocking");
        args["prompt"] = json!("run");
        let mut decl = Declarations::default();
        let site = ProposedCall {
            call: 1,
            file: "workflow.py".into(),
            line: 1,
            column: 1,
            receiver: None,
            method: Wire::Declaration {
                name: "site".into(),
            },
            args: vec![Argument::Data { value: args }],
        };
        decl.register(
            bundle,
            &site,
            "site",
            None,
            Limits::SERVER.max_program_bytes,
        )?;
        Ok::<_, String>(decl.actions.remove(0).settings)
    };
    let dynamic = settings(&bundle, json!({"project_dynamic":true})).unwrap();
    assert_eq!(dynamic.executor_id.as_deref(), Some("worker"));
    assert_eq!(dynamic.model.as_deref(), Some("alpha"));
    assert!(dynamic.project_path.is_none());
    assert!(settings(&bundle, json!({"project_dynamic":true,"model":model})).is_ok());
    let deferred = settings(
        &bundle,
        json!({"project_dynamic":true,"model_dynamic":true}),
    )
    .unwrap();
    assert!(deferred.model.is_none() && deferred.executor_id.is_none());
    let literal = json!({"model":model,"project":project});
    let explicit = settings(&bundle, literal.clone()).unwrap();
    let inherited = settings(&bundle, json!({})).unwrap();
    assert!(!explicit.inherits_model && !explicit.inherits_project);
    assert!(inherited.inherits_model && inherited.inherits_project);
    assert_eq!(explicit.model, inherited.model);
    assert_eq!(explicit.project_path, inherited.project_path);
    let dynamic = settings(
        &bundle,
        json!({"model_dynamic":true,"project_dynamic":true}),
    )
    .unwrap();
    assert!(!dynamic.inherits_model && !dynamic.inherits_project);
    let shell = settings(&bundle, json!({"agent_id":"shell"})).unwrap();
    assert!(!shell.inherits_model && shell.inherits_project);
    let fixed = settings(&bundle, json!({"agent_id":"reviewer"})).unwrap();
    assert!(fixed.inherits_model && fixed.model.is_none());
    assert!(settings(&bundle, json!({"agent_id":"reviewer","model":model})).is_err());
    let mut temporary = crate::records::wire(model).unwrap();
    temporary["agentId"] = json!("reviewer");
    temporary["model"] = json!("beta");
    bundle.target = Some(garcon_contract::workflows::WorkflowTarget {
        model_spec: Some(serde_json::from_value(temporary).unwrap()),
        ..Default::default()
    });
    assert_eq!(settings(&bundle, literal).unwrap(), explicit);
    assert_eq!(
        settings(&bundle, json!({"agent_id":"reviewer"}))
            .unwrap()
            .model
            .as_deref(),
        Some("beta")
    );
    assert_eq!(
        settings(&bundle, json!({"agent_id":"writer"}))
            .unwrap()
            .model
            .as_deref(),
        Some("alpha")
    );
}
