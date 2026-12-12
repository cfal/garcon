mod workspace_reads;

use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode, ScriptOutcome,
    ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, ScriptValue,
};
use garcon_script::{Interrupt, step};

fn request(source: &str) -> ScriptStepRequest {
    ScriptStepRequest {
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
fn returning_nothing_is_not_returning_nil_or_false() {
    for (source, result) in [
        ("", ScriptReturn::Silent),
        ("return", ScriptReturn::Silent),
        ("local function f() end return f()", ScriptReturn::Silent),
        ("return nil", ScriptReturn::Null),
        (
            "return false",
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
        step(&request("return math.modf(1.5)"), &Interrupt::new()),
        ScriptStepReply::Failed {
            code: ScriptErrorCode::ResultArity,
            ..
        }
    ));
}

#[test]
fn emit_batches_are_ordered_snapshots_and_discarded_on_failure() {
    let mut request = request(
        "local data = {n=1}\nemit_signal('finding', 'F1', data)\ndata.n=2\nemit_signal('finding', 'F2', data)",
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
        .push_str("\npcall(emit_signal, 'finding', 'F3', false)");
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
        r#"{"kind":"stop_agent","chat_id":"1700000000000001","remove":false,"origin":"forged"}"#,
        r#"{"kind":"children","limit":2,"offset":0,"origin":"forged"}"#,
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
        "{result:?}"
    );
}

#[test]
fn invalid_host_arguments_and_refusal_do_not_resume_a_pcall() {
    for source in [
        "pcall(chat_id, nil); return true",
        "pcall(stop_agent, '1700000000000001', {remove='true'}); return true",
        "pcall(stop_agent, '1700000000000001', {sender_id='forged'}); return true",
        "return send_message({'1700000000000001', '1700000000000001'}, 'hello')",
        "return children({limit=1.0})",
        "return start_agent({agent_id='claude', prompt='hi'})",
        "return schedule({after='2m', at='2030-01-01T00:00:00Z'})",
        "return tickets.create({title='test', assignee=tickets.clear})",
        "return tickets.update({ticket_id='G-1', expected_revision=1, patch={title=tickets.clear}})",
        "return tickets.read({ticketId='G-1'})",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
    let mut request = request("local _ = xpcall(chat_id, function() return true end); return true");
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

    script.source = "for i=1,17 do chat_id() end".into();
    script.answers = (0..16)
        .map(|index| ScriptAnswer {
            index,
            ..successful.clone()
        })
        .collect();
    assert_failed(&script, ScriptErrorCode::InvalidArgument);
    script.source = "for i=1,16 do chat_id() end".into();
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
    let result = step(&request("chat_id()\nlocal = 'secret'"), &Interrupt::new());
    assert!(
        matches!(result, ScriptStepReply::Failed {
        code: ScriptErrorCode::LuaSyntax, line: Some(2), ref message,
    } if !message.contains("secret")),
        "{result:?}"
    );
    let result = step(&request("error('synthetic secret')"), &Interrupt::new());
    assert!(
        matches!(result, ScriptStepReply::Failed {
        code: ScriptErrorCode::LuaRuntime, line: Some(1), ref message,
    } if !message.contains("secret")),
        "{result:?}"
    );
}

#[test]
fn hostile_values_and_ambient_capabilities_do_not_cross_the_sandbox() {
    for source in [
        "local t = {}; t.t = t; return t",
        "return {[2]=true}",
        "return {1, a=2}",
        "return {v=math.huge}",
        "return {v=string.char(255)}",
        "return tickets.clear",
        "return {v=function() end}",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidResult);
    }
    let source = "assert(io==nil and os==nil and debug==nil and require==nil and load==nil and coroutine==nil and package==nil and math.random==nil and string.dump==nil and _G==nil); return false";
    assert_eq!(
        step(&request(source), &Interrupt::new()),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(ScriptValue::Bool(false)),
            persist: None,
        }
    );
    assert_failed(
        &request("return string.format('%p', {})"),
        ScriptErrorCode::LuaRuntime,
    );
    assert_failed(
        &request("return string.find('aaa', 'a+')"),
        ScriptErrorCode::LuaRuntime,
    );
}

#[test]
fn state_is_fresh_on_replay_and_root_writes_cannot_be_hidden() {
    use garcon_contract::script::ScriptObject;
    use serde_json::json;
    let mut script = request(
        "persist.n=(persist.n or 0)+1; chat_id(); return {n=persist.n, empty=persist.empty, array={}}",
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
    script.source = "local prior = persist; pcall(function() persist={} end); pcall(function() persist=prior end); return true".into();
    assert_failed(&script, ScriptErrorCode::InvalidPersist);
}

#[test]
fn emit_only_has_no_host_operations_and_enforces_batch_size() {
    let mut script = request(
        "assert(chat_id == nil and start_agent == nil and tickets == nil and persist == nil); return true",
    );
    script.profile = ScriptProfile::EmitOnly;
    assert_eq!(
        step(&script, &Interrupt::new()),
        ScriptStepReply::Emitted { items: vec![] }
    );
    script.source = "emit_signal('finding', 'k1', {}); chat_id()".into();
    assert_failed(&script, ScriptErrorCode::LuaRuntime);
    script.source = "for i=1,65 do emit_signal('finding', tostring(i), {}) end".into();
    assert_failed(&script, ScriptErrorCode::ResultTooLarge);
    script.source = "local text = ('x'):sub(1,1); for _=1,13 do text=text..text end; for i=1,64 do emit_signal('finding', tostring(i), {text=text}) end".into();
    assert_failed(&script, ScriptErrorCode::ResultTooLarge);
}

#[test]
fn cancellation_and_instruction_budget_survive_protected_calls() {
    let script = request("while true do pcall(function() for i=1,1000 do end end) end");
    assert_failed(&script, ScriptErrorCode::InstructionLimit);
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
fn call_depth_and_memory_limits_survive_protected_calls() {
    assert_failed(
        &request("local function chain() return 1 + chain() end; pcall(chain); return true"),
        ScriptErrorCode::DepthLimit,
    );
    assert_failed(
        &request("pcall(function() local s='x'; for i=1,30 do s=s..s end end); return true"),
        ScriptErrorCode::MemoryLimit,
    );
}

#[test]
fn script_permissions_use_the_saved_policy_contract() {
    use garcon_contract::script_permissions::{ScriptPermissionMode, ScriptPermissions};
    let result = step(
        &request("return start_agent({prompt='hello', script_permissions={mode='off'}})"),
        &Interrupt::new(),
    );
    let ScriptStepReply::Need {
        call: ScriptCall::StartAgent(input),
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
        "return start_agent({prompt='hello', script_permissions={mode='off', rules={}}})",
        "return start_agent({prompt='hello', script_permissions={mode='custom', rules={chat_id='ask'}}})",
        "return start_agent({prompt='hello', script_permissions={mode='custom', rules={made_up='allow'}}})",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn a_second_call_is_derived_from_the_first_receipt_without_reissuing_it() {
    use garcon_contract::chat_id::ChatId;
    use garcon_contract::script::{ScriptAgentTurn, ScriptMessageReceipt, ScriptMessageStatus};
    let mut script = request(
        "local child = start_agent {prompt='Synthetic task'}; return send_message(child.chat_id, 'hello')",
    );
    let interrupt = Interrupt::new();
    let ScriptStepReply::Need {
        index: 0,
        call: start @ ScriptCall::StartAgent(_),
    } = step(&script, &interrupt)
    else {
        panic!("expected the initial start call");
    };
    let chat_id = ChatId::parse_str("1700000000000001").unwrap();
    script.answers.push(ScriptAnswer {
        index: 0,
        call_digest: start.digest().unwrap(),
        outcome: ScriptOutcome::Success(ScriptCallResult::StartAgent(ScriptAgentTurn {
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
    assert_eq!(step(&script, &interrupt), result);
    script.source = script.source.replace("'hello'", "'changed'");
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}
