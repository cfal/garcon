mod delegation;
mod script_libraries;
mod workspace_reads;

use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode, ScriptOutcome,
    ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, ScriptValue,
};
use garcon_script::Interrupt;

fn step(request: &ScriptStepRequest, interrupt: &Interrupt) -> ScriptStepReply {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    garcon_script::step(request, interrupt).expect("script evaluator")
}

fn request(source: &str) -> ScriptStepRequest {
    ScriptStepRequest {
        libraries: vec![],
        version: SCRIPT_VERSION,
        source: source.to_owned(),
        profile: ScriptProfile::Interactive {
            persist: None,
            args: None,
        },
        answers: Vec::new(),
    }
}

fn answer(outcome: ScriptOutcome) -> ScriptAnswer {
    ScriptAnswer {
        index: 0,
        call_digest: ScriptCall::ChatId.digest().unwrap(),
        outcome,
    }
}

#[test]
fn chat_id_returns_need_and_then_done_from_the_recorded_answer() {
    let mut request = request("return chat_id()");
    let interrupt = Interrupt::new();
    assert_eq!(
        step(&request, &interrupt),
        ScriptStepReply::Need {
            index: 0,
            call: ScriptCall::ChatId
        }
    );
    request
        .answers
        .push(answer(ScriptOutcome::Success(ScriptCallResult::ChatId {
            chat_id: "synthetic-origin".into(),
        })));
    assert_eq!(
        step(&request, &interrupt),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::String("synthetic-origin".into())),
            persist: None,
        }
    );
    request.answers[0].call_digest = "f".repeat(64);
    assert!(matches!(
        step(&request, &interrupt),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::HistoryMismatch,
            ..
        }
    ));
}

#[test]
fn returning_nothing_is_not_returning_none_or_false() {
    for (source, result) in [
        ("", ScriptReturn::Silent),
        ("return", ScriptReturn::Silent),
        ("def f():\n    return\nreturn f()", ScriptReturn::Null),
        ("return None", ScriptReturn::Null),
        (
            "return False",
            ScriptReturn::Value(ScriptValue::Bool(false)),
        ),
    ] {
        assert_eq!(
            step(&request(source), &Interrupt::new()),
            ScriptStepReply::Done {
                result,
                persist: None
            },
            "{source}"
        );
    }
    assert!(matches!(
        step(&request("return 1, 2"), &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::InvalidArgument,
            ..
        }
    ));
}

#[test]
fn emit_batches_are_ordered_snapshots_and_discarded_on_failure() {
    let mut request = request(
        "data = {'n':1}\nemit_signal('finding', 'F1', data)\ndata['n']=2\nemit_signal('finding', 'F2', data)",
    );
    request.profile = ScriptProfile::EmitOnly;
    let ScriptStepReply::Emitted { items } = step(&request, &Interrupt::new()) else {
        panic!("expected emitted signals");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].key, "F1");
    assert_eq!(items[0].data["n"], ScriptValue::Number(1.into()));
    assert_eq!(items[1].key, "F2");
    assert_eq!(items[1].data["n"], ScriptValue::Number(2.into()));
    request
        .source
        .push_str("\nemit_signal('finding', 'F3', False)");
    assert!(matches!(
        step(&request, &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::InvalidArgument,
            ..
        }
    ));
}

#[test]
fn rejects_forged_profile_and_call_fields_without_changing_the_public_shapes() {
    use garcon_js::json::from_str;
    use serde_json::{json, to_value};

    assert_eq!(
        to_value(ScriptCall::ChatId).unwrap(),
        json!({"kind":"chat_id"})
    );
    assert_eq!(
        to_value(ScriptProfile::EmitOnly).unwrap(),
        json!({"kind":"emitOnly"})
    );
    for source in [
        r#"{"kind":"chat_id","origin":"forged"}"#,
        r#"{"kind":"stop_chat","chat_id":"1700000000000001","origin":"forged"}"#,
        r#"{"kind":"list_children","limit":2,"offset":0,"origin":"forged"}"#,
        r#"{"kind":"list_chats","limit":2,"offset":0,"executorId":"forged"}"#,
        r#"{"kind":"ticket_read","payload":{"action":"list","query":{}},"origin":"forged"}"#,
        r#"{"kind":"ticket_read","payload":{"action":"list","query":{"origin":"forged"}}}"#,
        r#"{"kind":"ticket_write","payload":{"action":"claim","ticketId":"G-1","expectedRevision":1,"origin":"forged"}}"#,
        r#"{"kind":"ticket_write","payload":{"action":"update","ticketId":"G-1","expectedRevision":1,"origin":"forged","patch":{}}}"#,
        r#"{"kind":"ticket_write","payload":{"action":"create","input":{"title":"hi","description":"","priority":2,"labels":[],"origin":"forged"}}}"#,
        r#"{"kind":"chat_id","kind":"chat_id"}"#,
    ] {
        assert!(from_str::<ScriptCall>(source).is_err(), "{source}");
    }
    for source in [
        r#"{"kind":"emitOnly","persist":{"x":true}}"#,
        r#"{"kind":"emitOnly","args":{}}"#,
        r#"{"kind":"interactive","persist":null}"#,
        r#"{"kind":"interactive","persist":{"x":null}}"#,
        r#"{"kind":"interactive","persist":{"x":[null]}}"#,
        r#"{"kind":"interactive","args":{"x":{"nested":null}}}"#,
        r#"{"kind":"interactive","origin":"forged"}"#,
    ] {
        assert!(from_str::<ScriptProfile>(source).is_err(), "{source}");
    }
    for (wire, expected) in [
        (r#"{"kind":"silent"}"#, ScriptReturn::Silent),
        (r#"{"kind":"null"}"#, ScriptReturn::Null),
        (
            r#"{"kind":"value","value":false}"#,
            ScriptReturn::Value(ScriptValue::Bool(false)),
        ),
    ] {
        assert_eq!(from_str::<ScriptReturn>(wire).unwrap(), expected);
    }
    for source in [
        r#"{"kind":"silent","value":null}"#,
        r#"{"kind":"null","value":null}"#,
        r#"{"kind":"value","value":null}"#,
        r#"{"kind":"value","value":true,"origin":"forged"}"#,
    ] {
        assert!(from_str::<ScriptReturn>(source).is_err(), "{source}");
    }
}

fn assert_failed(request: &ScriptStepRequest, code: ScriptErrorCode) {
    let result = step(request, &Interrupt::new());
    assert!(
        matches!(result, ScriptStepReply::Failed { code: actual, .. } if actual == code),
        "{:?}: {result:?}",
        request.source
    );
}

#[test]
fn invalid_host_arguments_and_refusal_do_not_resume_execution() {
    for source in [
        "chat_id(1); return True",
        "stop_chat('1700000000000001', remove=True); return True",
        "return stop_chat()",
        "return stop_chat('1700000000000001', {})",
        "return delete_chat()",
        "return delete_chat('1700000000000001', remove=False)",
        "return delete_chat({'chat_id':'1700000000000001'})",
        "return send_message(['1700000000000001', '1700000000000001'], 'hello')",
        "return list_children(limit=1.0)",
        "return start_chat(agent_id='claude', prompt='hi')",
        "return create_schedule(after='2m', at='2030-01-01T00:00:00Z')",
        "return tickets.create(title='test', assignee=tickets.clear)",
        "return tickets.update(ticket_id='G-1', expected_revision=1, patch={'title': tickets.clear})",
        "return tickets.read(ticketId='G-1')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
    let mut request = request("chat_id(); return True");
    for (outcome, code) in [
        (
            ScriptOutcome::Refused {
                message: "Synthetic refusal".into(),
            },
            ScriptErrorCode::HostRefused,
        ),
        (
            ScriptOutcome::Unknown {
                message: "Synthetic uncertainty".into(),
            },
            ScriptErrorCode::HostUnknown,
        ),
    ] {
        request.answers = vec![answer(outcome)];
        assert_failed(&request, code);
    }
}

#[test]
fn replay_prefix_checks_position_length_remaining_answers_and_limits() {
    let successful = answer(ScriptOutcome::Success(ScriptCallResult::ChatId {
        chat_id: "1700000000000001".into(),
    }));
    let mut script = request("return");
    script.answers = vec![successful.clone()];
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    script.source = "return chat_id()".into();
    script.answers[0].index = 1;
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    script.answers = vec![successful.clone()];
    script.answers[0].outcome =
        ScriptOutcome::Success(ScriptCallResult::SendMessage { recipients: vec![] });
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);

    script.source = "for i in range(17): chat_id()".into();
    script.answers = (0..16)
        .map(|index| ScriptAnswer {
            index,
            ..successful.clone()
        })
        .collect();
    assert_failed(&script, ScriptErrorCode::InvalidArgument);
    script.source = "for i in range(16): chat_id()".into();
    assert_eq!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Done {
            result: ScriptReturn::Silent,
            persist: None
        }
    );
    script.answers.push(ScriptAnswer {
        index: 16,
        ..successful
    });
    assert_failed(&script, ScriptErrorCode::InvalidArgument);

    let large = answer(ScriptOutcome::Unknown {
        message: "x".repeat(60 << 10),
    });
    script.answers = (0..5)
        .map(|index| ScriptAnswer {
            index,
            ..large.clone()
        })
        .collect();
    assert_failed(&script, ScriptErrorCode::InvalidArgument);

    script.answers.clear();
    script.source = "\u{0}".repeat((64 << 10) + 1);
    assert_failed(&script, ScriptErrorCode::InvalidArgument);
}

#[test]
fn the_whole_chunk_is_compiled_before_any_call_and_error_text_stays_private() {
    let result = step(&request("chat_id()\nif 'secret'"), &Interrupt::new());
    assert!(
        matches!(result, ScriptStepReply::Failed {
        code: ScriptErrorCode::Syntax, line: Some(2), ref message, library_id: None,
    } if !message.contains("secret")),
        "{result:?}"
    );
    let result = step(
        &request("return 'synthetic secret'[999]"),
        &Interrupt::new(),
    );
    assert!(
        matches!(result, ScriptStepReply::Failed {
        code: ScriptErrorCode::Runtime, line: Some(1), ref message, library_id: None,
    } if !message.contains("secret")),
        "{result:?}"
    );
}

#[test]
fn hostile_values_and_ambient_capabilities_do_not_cross_the_sandbox() {
    for source in [
        "t = {}; t['self'] = t; return t",
        "return {2: True}",
        "return [None]",
        "return 1e999",
        "return 2 ** 80",
        "return tickets.clear",
        "def f(): return 1\nreturn f",
        "import os",
        "return open('example')",
        "return (1).__class__",
        "return eval('1')",
        "return '{}'.format(chat_id)",
        "return hash('x')",
    ] {
        assert!(
            matches!(
                step(&request(source), &Interrupt::new()),
                ScriptStepReply::Failed { .. }
            ),
            "{source}"
        );
    }
}

#[test]
fn state_is_fresh_on_replay_and_root_writes_cannot_be_hidden() {
    use garcon_contract::script::ScriptObject;
    use serde_json::json;
    let mut script = request(
        "persist['n']=persist.get('n',0)+1; chat_id(); return {'n':persist['n'], 'empty':persist['empty'], 'array':[]}",
    );
    script.profile = ScriptProfile::Interactive {
        persist: Some(serde_json::from_value::<ScriptObject>(json!({"empty":{}})).unwrap()),
        args: None,
    };
    assert!(matches!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Need { index: 0, .. }
    ));
    script
        .answers
        .push(answer(ScriptOutcome::Success(ScriptCallResult::ChatId {
            chat_id: "1700000000000001".into(),
        })));
    let expected = ScriptStepReply::Done {
        result: ScriptReturn::Value(
            serde_json::from_value(json!({"n":1,"empty":{},"array":[]})).unwrap(),
        ),
        persist: Some(serde_json::from_value(json!({"n":1,"empty":{}})).unwrap()),
    };
    assert_eq!(step(&script, &Interrupt::new()), expected);
    assert_eq!(step(&script, &Interrupt::new()), expected);
    script.answers.clear();
    script.source = "prior = persist; persist={}; persist=prior; return True".into();
    assert_failed(&script, ScriptErrorCode::InvalidPersist);
}

#[test]
fn invalid_or_oversized_persist_is_rejected_even_after_the_last_call() {
    for count in [0, 16] {
        for value in ["None", "'x' * 65537"] {
            let mut script = request(&format!(
                "for i in range({count}): chat_id()\npersist['saved'] = {value}"
            ));
            script.profile = ScriptProfile::Interactive {
                args: None,
                persist: Some(Default::default()),
            };
            script.answers = (0..count)
                .map(|index| ScriptAnswer {
                    index,
                    ..answer(ScriptOutcome::Success(ScriptCallResult::ChatId {
                        chat_id: "1700000000000001".into(),
                    }))
                })
                .collect();
            let reply = step(&script, &Interrupt::new());
            assert!(
                matches!(
                    reply,
                    ScriptStepReply::Failed {
                        code: ScriptErrorCode::InvalidPersist,
                        line: None | Some(1..=2),
                        ..
                    }
                ),
                "{count} calls, {value}: {reply:?}"
            );
        }
    }
}

#[test]
fn emit_only_has_no_host_operations_and_enforces_batch_size() {
    let mut script = request("x = 1");
    script.profile = ScriptProfile::EmitOnly;
    assert_eq!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Emitted { items: vec![] }
    );
    script.source = "emit_signal('finding', 'k1', {}); chat_id()".into();
    assert_failed(&script, ScriptErrorCode::Syntax);
    for forbidden in [
        "start_chat('hello')",
        "delete_chat('1700000000000001')",
        "tickets.list(limit=1)",
        "persist['x'] = True",
        "emit_signal(signal='s', key='k', data={})",
        "emit_signal(**{'signal': 's'})",
    ] {
        script.source = forbidden.into();
        assert_failed(&script, ScriptErrorCode::Syntax);
    }
    script.source = "emit_signal('finding','F1',{})\nreturn True".into();
    assert_failed(&script, ScriptErrorCode::InvalidArgument);
    script.source = "for i in range(65): emit_signal('finding', str(i), {})".into();
    assert_failed(&script, ScriptErrorCode::ResultTooLarge);
    script.source =
        "text = 'x' * 8192\nfor i in range(64): emit_signal('finding', str(i), {'text':text})"
            .into();
    assert_failed(&script, ScriptErrorCode::ResultTooLarge);
}

#[test]
fn repeated_data_is_charged_for_each_occurrence() {
    assert_failed(
        &request("value = 'x' * 1024\nreturn [value] * 65"),
        ScriptErrorCode::ResultTooLarge,
    );
}

#[test]
fn cancellation_and_deadline_stop_evaluation() {
    let script = request("while True: pass");
    assert_failed(&script, ScriptErrorCode::DeadlineExceeded);
    let cancelled = Interrupt::new();
    cancelled.cancel();
    assert!(matches!(
        step(&script, &cancelled),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::Cancelled,
            ..
        }
    ));
}

#[test]
fn recursion_and_memory_are_bounded() {
    assert_failed(
        &request("def chain(): return 1 + chain()\nreturn chain()"),
        ScriptErrorCode::Runtime,
    );
    assert_failed(
        &request("return 'x' * 100000000"),
        ScriptErrorCode::MemoryLimit,
    );
}

#[test]
fn interactive_and_emit_only_memory_budgets_are_distinct() {
    use garcon_eval_protocol::{Command, DiagnosticCode, Event, PassInput, PassOutput, Profile};
    use std::sync::{Arc, atomic::AtomicBool};
    use std::time::{Duration, Instant};

    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let run = |profile: Profile, input: PassInput| {
        let mut pass = garcon_eval_client::open(
            profile,
            Instant::now() + Duration::from_secs(15),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let result = pass.advance(Command::Begin {
            input: Box::new(input),
        });
        let _ = pass.close();
        result
    };
    let memory_limited = |result: &Result<Event, garcon_script::PassFailure>| {
        matches!(result, Err(garcon_script::PassFailure::MemoryLimit))
            || matches!(result, Ok(Event::Failed { diagnostic }) if diagnostic.code == DiagnosticCode::MemoryLimit)
    };

    let interactive_24 = run(
        Profile::Interactive,
        PassInput::Interactive {
            source: "data = 'x' * (24 * 1024 * 1024)\nreturn len(data)".into(),
            libraries: vec![],
            args: serde_json::json!({}),
            persist: None,
        },
    );
    match interactive_24 {
        Ok(Event::Finished { output }) => match *output {
            PassOutput::Interactive { value, .. } => {
                assert_eq!(value, serde_json::json!(24 * 1024 * 1024));
            }
            other => panic!("unexpected output {other:?}"),
        },
        other => panic!("24 MiB interactive allocation failed: {other:?}"),
    }

    let emit_only_24 = run(
        Profile::EmitOnly,
        PassInput::EmitOnly {
            source: "data = 'x' * (24 * 1024 * 1024)\nemit_signal('found', str(len(data)), {})"
                .into(),
        },
    );
    assert!(memory_limited(&emit_only_24), "{emit_only_24:?}");

    let interactive_72 = run(
        Profile::Interactive,
        PassInput::Interactive {
            source: "data = 'x' * (72 * 1024 * 1024)\nreturn len(data)".into(),
            libraries: vec![],
            args: serde_json::json!({}),
            persist: None,
        },
    );
    assert!(memory_limited(&interactive_72), "{interactive_72:?}");
}

#[test]
fn script_permissions_use_the_saved_policy_contract() {
    use garcon_contract::script_permissions::{ScriptPermissionMode, ScriptPermissions};
    let result = step(
        &request("return start_chat(prompt='hello', script_permissions={'mode': 'off'})"),
        &Interrupt::new(),
    );
    let ScriptStepReply::Need {
        call: ScriptCall::StartChat(input),
        ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(input.script_permissions, Some(ScriptPermissions::OFF));
    assert_eq!(
        input.script_permissions.unwrap().mode(),
        ScriptPermissionMode::Off
    );
    for source in [
        "return start_chat(prompt='hello', script_permissions={'mode': 'off', 'rules': {}})",
        "return start_chat(prompt='hello', script_permissions={'mode': 'custom', 'rules': {'chat_id': 'ask'}})",
        "return start_chat(prompt='hello', script_permissions={'mode': 'custom', 'rules': {'made_up': 'allow'}})",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn a_second_call_is_derived_from_the_first_receipt_without_reissuing_it() {
    use garcon_contract::chat_id::ChatId;
    use garcon_contract::script::{ScriptChatTurn, ScriptMessageReceipt, ScriptMessageStatus};
    let mut script = request(
        "child = start_chat(prompt='Synthetic task'); return send_message(child['chat_id'], 'hello')",
    );
    let interrupt = Interrupt::new();
    let ScriptStepReply::Need {
        index: 0,
        call: start @ ScriptCall::StartChat(_),
    } = step(&script, &interrupt)
    else {
        panic!("expected the initial start call");
    };
    let chat_id = ChatId::parse_str("1700000000000001").unwrap();
    script.answers.push(ScriptAnswer {
        index: 0,
        call_digest: start.digest().unwrap(),
        outcome: ScriptOutcome::Success(ScriptCallResult::StartChat(ScriptChatTurn {
            delivery: None,
            chat_id: chat_id.clone(),
            turn_id: "synthetic-turn".into(),
        })),
    });
    let ScriptStepReply::Need {
        index: 1,
        call: send @ ScriptCall::SendMessage(_),
    } = step(&script, &interrupt)
    else {
        panic!("expected the next call to send to the recorded child");
    };
    assert!(
        matches!(&send, ScriptCall::SendMessage(request) if request.recipients == [chat_id.clone()])
    );
    script.answers.push(ScriptAnswer {
        index: 1,
        call_digest: send.digest().unwrap(),
        outcome: ScriptOutcome::Success(ScriptCallResult::SendMessage {
            recipients: vec![ScriptMessageReceipt {
                chat_id,
                status: ScriptMessageStatus::Delivered,
            }],
        }),
    });
    let result = ScriptStepReply::Done {
        result: ScriptReturn::Value(
            serde_json::from_value(serde_json::json!([
                {"chat_id":"1700000000000001","status":"delivered"}
            ]))
            .unwrap(),
        ),
        persist: None,
    };
    assert_eq!(step(&script, &interrupt), result);
    script.source =
        "child = start_chat('Synthetic task'); return send_message(body='hello', recipients=child['chat_id'])".into();
    assert_eq!(step(&script, &interrupt), result);
    script.source = script.source.replace("'hello'", "'changed'");
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn interactive_calls_reject_retired_names_and_workflow_methods() {
    for source in [
        "return start_agent({'prompt':'hello'})",
        "return resume_agent('1700000000000001', 'hello')",
        "return stop_agent('1700000000000001')",
        "return children()",
        "return set_tags({'tags':[]})",
        "return wf.stop_chat('1700000000000001')",
        "return wf.delete_chat('1700000000000001')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::Syntax);
    }
}
