mod delegation;
mod manager_preamble;
mod script_libraries;
mod workspace_reads;

use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode,
    ScriptFailureDetail, ScriptOutcome, ScriptProfile, ScriptReturn, ScriptStepReply,
    ScriptStepRequest, ScriptSyntaxConstruct, ScriptValue,
};
use garcon_script::Interrupt;

fn step(request: &ScriptStepRequest, interrupt: &Interrupt) -> ScriptStepReply {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    garcon_script::step(request, interrupt).expect("script evaluator")
}

fn empty_chat_data_request(source: &str) -> ScriptStepRequest {
    let mut script = request(source);
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    script
}

fn request(source: &str) -> ScriptStepRequest {
    ScriptStepRequest {
        libraries: vec![],
        version: SCRIPT_VERSION,
        source: source.to_owned(),
        profile: ScriptProfile::Interactive {
            chat_data: None,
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
            chat_data: None,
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
            chat_data: None,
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
fn explicit_none_is_silent_but_false_returns_a_value() {
    assert!(matches!(
        step(
            &empty_chat_data_request("return chat_data.get('missing')"),
            &Interrupt::new()
        ),
        ScriptStepReply::Done {
            result: ScriptReturn::Null,
            ..
        }
    ));
    let array = |items: &[ScriptValue]| ScriptValue::Array(items.to_vec());
    for (source, result) in [
        ("", ScriptReturn::Silent),
        ("return", ScriptReturn::Silent),
        ("def f():\n    return\nreturn f()", ScriptReturn::Null),
        ("return None", ScriptReturn::Silent),
        (
            "return False",
            ScriptReturn::Value(ScriptValue::Bool(false)),
        ),
        (
            "return 1, 2",
            ScriptReturn::Value(array(&[
                ScriptValue::Number(1.into()),
                ScriptValue::Number(2.into()),
            ])),
        ),
        (
            "return [None, (1, 2), {'a': (None,)}]",
            ScriptReturn::Value(array(&[
                ScriptValue::Null,
                array(&[ScriptValue::Number(1.into()), ScriptValue::Number(2.into())]),
                ScriptValue::Object([("a".to_owned(), array(&[ScriptValue::Null]))].into()),
            ])),
        ),
    ] {
        assert_eq!(
            step(&request(source), &Interrupt::new()),
            ScriptStepReply::Done {
                result,
                chat_data: None
            },
            "{source}"
        );
    }
}

#[test]
fn refused_values_carry_their_type_while_arguments_and_state_stay_strict() {
    let value_type = |name: &str, key: bool| {
        Some(ScriptFailureDetail::ValueType {
            name: name.into(),
            key,
        })
    };
    for (source, code, detail) in [
        (
            "return range(3)",
            ScriptErrorCode::InvalidResult,
            value_type("range", false),
        ),
        (
            "x = {1: 2}\nreturn [x]",
            ScriptErrorCode::InvalidResult,
            value_type("int", true),
        ),
        (
            "return 2**80",
            ScriptErrorCode::InvalidResult,
            Some(ScriptFailureDetail::IntegerRange),
        ),
        (
            "return send_message([None], 'x')",
            ScriptErrorCode::InvalidArgument,
            Some(ScriptFailureDetail::CallValueType {
                function: "send_message".into(),
                name: "NoneType".into(),
                key: false,
            }),
        ),
        (
            "return send_message(('1700000000000001',), 'x')",
            ScriptErrorCode::InvalidArgument,
            Some(ScriptFailureDetail::CallValueType {
                function: "send_message".into(),
                name: "tuple".into(),
                key: false,
            }),
        ),
        (
            "return list_child_chats(limit=None)",
            ScriptErrorCode::InvalidArgument,
            Some(ScriptFailureDetail::CallValueType {
                function: "list_child_chats".into(),
                name: "NoneType".into(),
                key: false,
            }),
        ),
        (
            "return list_child_chats(limit=1.0)",
            ScriptErrorCode::InvalidArgument,
            Some(ScriptFailureDetail::Arguments {
                function: "list_child_chats".into(),
            }),
        ),
    ] {
        let reply = step(&request(source), &Interrupt::new());
        assert!(
            matches!(
                &reply,
                ScriptStepReply::Failed {
                    code: found,
                    detail: found_detail,
                    line: Some(line),
                    library_id: None,
                    ..
                } if *found == code && *found_detail == detail && *line == source.lines().count() as u32
            ),
            "{source}: {reply:?}"
        );
    }
    let script = empty_chat_data_request("chat_data['x'] = None\nreturn 1");
    assert_eq!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::InvalidChatData,
            library_id: None,
            line: None,
            message: "Python evaluation failed in main.py.".into(),
            detail: value_type("NoneType", false),
        }
    );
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
        r#"{"kind":"stop_child_chat","chat_id":"1700000000000001","origin":"forged"}"#,
        r#"{"kind":"list_child_chats","limit":2,"offset":0,"origin":"forged"}"#,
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
        r#"{"kind":"emitOnly","chat_data":{"x":true}}"#,
        r#"{"kind":"emitOnly","args":{}}"#,
        r#"{"kind":"interactive","chat_data":null}"#,
        r#"{"kind":"interactive","chat_data":{"x":null}}"#,
        r#"{"kind":"interactive","chat_data":{"x":[null]}}"#,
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
        "stop_child_chat('1700000000000001', remove=True); return True",
        "return stop_child_chat()",
        "return stop_child_chat('1700000000000001', {})",
        "return delete_child_chat()",
        "return delete_child_chat('1700000000000001', remove=False)",
        "return delete_child_chat({'chat_id':'1700000000000001'})",
        "return send_message(['1700000000000001', '1700000000000001'], 'hello')",
        "return list_child_chats(limit=1.0)",
        "return start_child_chat(agent_id='claude', prompt='hi')",
        "return start_child_workflow(agent_id='claude', workflow='Review')",
        "return start_child_workflow(provider_id='p', workflow='Review')",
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

    script.source = "for i in range(65): chat_id()".into();
    script.answers = (0..64)
        .map(|index| ScriptAnswer {
            index,
            ..successful.clone()
        })
        .collect();
    assert!(matches!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::InvalidArgument,
            detail: Some(ScriptFailureDetail::CallLimit),
            line: Some(1),
            ..
        }
    ));
    script.source = "for i in range(64): chat_id()\nfail('finished')".into();
    assert!(matches!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::Runtime,
            detail: Some(ScriptFailureDetail::ScriptFailed { message }),
            line: Some(2), ..
        } if message == "finished"
    ));
    script.source = "for i in range(64): chat_id()".into();
    assert_eq!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Done {
            result: ScriptReturn::Empty,
            chat_data: None
        }
    );
    script.answers.push(ScriptAnswer {
        index: 64,
        ..successful
    });
    assert_failed(&script, ScriptErrorCode::InvalidArgument);

    let large = answer(ScriptOutcome::Unknown {
        message: "x".repeat((64 << 10) - 64),
    });
    script.answers = (0..16)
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
        code: ScriptErrorCode::Syntax, line: Some(2), ref message, library_id: None, ..
    } if !message.contains("secret")),
        "{result:?}"
    );
    let result = step(
        &request("return 'synthetic secret'[999]"),
        &Interrupt::new(),
    );
    assert!(
        matches!(result, ScriptStepReply::Failed {
        code: ScriptErrorCode::Runtime, line: Some(1), ref message, library_id: None, ..
    } if !message.contains("secret")),
        "{result:?}"
    );
}

#[test]
fn hostile_values_and_ambient_capabilities_do_not_cross_the_sandbox() {
    for source in [
        "t = {}; t['self'] = t; return t",
        "return {2: True}",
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
        "chat_data['n']=chat_data.get('n',0)+1; chat_id(); return {'n':chat_data['n'], 'empty':chat_data['empty'], 'array':[]}",
    );
    script.profile = ScriptProfile::Interactive {
        chat_data: Some(serde_json::from_value::<ScriptObject>(json!({"empty":{}})).unwrap()),
        args: None,
    };
    let need = step(&script, &Interrupt::new());
    assert_eq!(
        need,
        ScriptStepReply::Need {
            index: 0,
            call: ScriptCall::ChatId,
            chat_data: None,
        }
    );
    script
        .answers
        .push(answer(ScriptOutcome::Success(ScriptCallResult::ChatId {
            chat_id: "1700000000000001".into(),
        })));
    let expected = ScriptStepReply::Done {
        result: ScriptReturn::Value(
            serde_json::from_value(json!({"n":1,"empty":{},"array":[]})).unwrap(),
        ),
        chat_data: Some(serde_json::from_value(json!({"n":1,"empty":{}})).unwrap()),
    };
    assert_eq!(step(&script, &Interrupt::new()), expected);
    assert_eq!(step(&script, &Interrupt::new()), expected);
    script.answers.clear();
    script.source = "prior = chat_data; chat_data={}; chat_data=prior; return True".into();
    assert_failed(&script, ScriptErrorCode::InvalidChatData);
}

#[test]
fn invalid_or_oversized_chat_data_is_rejected_even_after_the_last_call() {
    for count in [0, 64] {
        for value in ["None", "'x' * 65537"] {
            let mut script = empty_chat_data_request(&format!(
                "for i in range({count}): chat_id()\nchat_data['saved'] = {value}"
            ));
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
                        code: ScriptErrorCode::InvalidChatData,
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
        "start_child_chat('hello')",
        "delete_child_chat('1700000000000001')",
        "tickets.list(limit=1)",
        "chat_data['x'] = True",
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
    assert_eq!(
        step(
            &request("data = 'x' * (24 << 20)\nreturn len(data)"),
            &Interrupt::new()
        ),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::Number((24i64 << 20).into())),
            chat_data: None,
        }
    );
    assert_failed(
        &request("data = 'x' * (72 << 20)\nreturn len(data)"),
        ScriptErrorCode::MemoryLimit,
    );
    let mut emit_only =
        request("data = 'x' * (24 << 20)\nemit_signal('found', str(len(data)), {})");
    emit_only.profile = ScriptProfile::EmitOnly;
    assert_failed(&emit_only, ScriptErrorCode::MemoryLimit);
}

#[test]
fn script_permissions_accept_presets_and_reject_saved_objects() {
    let result = step(
        &request("return start_child_chat(prompt='hello', script_permissions='off')"),
        &Interrupt::new(),
    );
    let ScriptStepReply::Need {
        call: ScriptCall::StartChildChat(input),
        ..
    } = result
    else {
        panic!("{result:?}");
    };
    assert!(input.script_permissions.unwrap().0.is_off());
    for source in [
        "return start_child_chat(prompt='hello', script_permissions={'mode': 'off', 'rules': {}})",
        "return start_child_chat(prompt='hello', script_permissions={'mode': 'custom', 'rules': {'chat_id': 'ask'}})",
        "return start_child_chat(prompt='hello', script_permissions={'made_up': 'allow'})",
        "return start_child_chat(prompt='hello', script_permissions={'rules': {}})",
        "return start_child_chat(prompt='hello', script_permissions='executor')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn a_second_call_is_derived_from_the_first_receipt_without_reissuing_it() {
    use garcon_contract::chat_id::ChatId;
    use garcon_contract::script::{ScriptChatReceipt, ScriptMessageReceipt, ScriptMessageStatus};
    let mut script = request(
        "child = start_child_chat(prompt='Synthetic task'); return send_message(child['chat_id'], 'hello')",
    );
    let interrupt = Interrupt::new();
    let ScriptStepReply::Need {
        chat_data: _,
        index: 0,
        call: start @ ScriptCall::StartChildChat(_),
    } = step(&script, &interrupt)
    else {
        panic!("expected the initial start call");
    };
    let chat_id = ChatId::parse_str("1700000000000001").unwrap();
    script.answers.push(ScriptAnswer {
        index: 0,
        call_digest: start.digest().unwrap(),
        outcome: ScriptOutcome::Success(ScriptCallResult::StartChildChat(ScriptChatReceipt {
            delivery: None,
            chat_id: chat_id.clone(),
        })),
    });
    let ScriptStepReply::Need {
        chat_data: _,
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
        chat_data: None,
    };
    assert_eq!(step(&script, &interrupt), result);
    script.source =
        "child = start_child_chat('Synthetic task'); return send_message(body='hello', recipients=child['chat_id'])".into();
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

#[test]
fn raw_workflow_source_survives_script_evaluation() {
    let source = r#"async def run(wf, inputs):
    return "C:\\work\\file"
workflow(name="Paths", run=run)"#;
    let script = format!("return start_child_workflow(source=r\"\"\"{source}\"\"\")");
    let reply = step(&request(&script), &Interrupt::new());
    let ScriptStepReply::Need {
        call: ScriptCall::StartChildWorkflow(input),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(input.source.as_deref(), Some(source));
    for script in [
        "return start_child_workflow()",
        "return start_child_workflow(workflow='a', source='b')",
        "return start_child_workflow(file='review.py')",
    ] {
        assert!(matches!(
            step(&request(script), &Interrupt::new()),
            ScriptStepReply::Failed { .. }
        ));
    }
}

#[test]
fn retired_call_names_fail_as_unknown_script_calls() {
    for (source, expected_name) in [
        ("return list_children()", "list_children"),
        ("return get_workflow(\"w\")", "get_workflow"),
        ("return list_workflows()", "list_workflows"),
        ("return create_workflow(\"s\")", "create_workflow"),
        ("return update_workflow(\"id\", \"s\")", "update_workflow"),
        ("return delete_workflow(\"id\")", "delete_workflow"),
    ] {
        let reply = step(&request(source), &Interrupt::new());
        assert!(
            matches!(
                &reply,
                ScriptStepReply::Failed {
                    code: ScriptErrorCode::Syntax,
                    detail: Some(ScriptFailureDetail::Syntax {
                        construct: ScriptSyntaxConstruct::Call,
                        name: Some(found),
                    }),
                    ..
                } if found == expected_name
            ),
            "expected unknown-call syntax failure for {source}, got {reply:?}"
        );
    }
}

#[test]
fn non_finite_chat_data_reports_the_reason_at_each_save() {
    for end in ["export_chat(to_file=True)", "return 1"] {
        let script = empty_chat_data_request(&format!("chat_data['value'] = 1e308 * 1e308; {end}"));
        let reply = step(&script, &Interrupt::new());
        assert!(
            matches!(
                reply,
                ScriptStepReply::Failed {
                    code: ScriptErrorCode::InvalidChatData,
                    detail: Some(ScriptFailureDetail::NonFiniteNumber),
                    ..
                }
            ),
            "{reply:?}"
        );
    }
}

#[test]
fn reads_and_inline_exports_ignore_temporary_chat_data() {
    for call in ["chat_id()", "export_chat()", "export_handoff()"] {
        let script = empty_chat_data_request(&format!(
            "chat_data['temp'] = None; {call}; chat_data['temp'] = 1"
        ));
        let reply = step(&script, &Interrupt::new());
        assert!(
            matches!(
                reply,
                ScriptStepReply::Need {
                    chat_data: None,
                    ..
                }
            ),
            "{reply:?}"
        );
    }
    for call in ["export_chat(to_file=1)", "export_handoff(to_file='yes')"] {
        let script = empty_chat_data_request(&format!("chat_data['temp'] = None; {call}"));
        assert_failed(&script, ScriptErrorCode::InvalidArgument);
    }
    for call in ["export_chat(to_file=True)", "export_handoff(to_file=True)"] {
        let script = empty_chat_data_request(&format!("chat_data['temp'] = None; {call}"));
        assert_failed(&script, ScriptErrorCode::InvalidChatData);
    }
}
