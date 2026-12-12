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
