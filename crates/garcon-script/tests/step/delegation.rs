use super::{assert_failed, request, step};
use garcon_contract::script::{
    ScriptAnswer, ScriptCall, ScriptErrorCode, ScriptOutcome, ScriptReturn, ScriptStepReply,
};
use garcon_script::Interrupt;
use serde_json::{Value, json};

fn replay(source: &str, expected: Value, mut receipt: Value) {
    let mut script = request(source);
    let interrupt = Interrupt::new();
    let reply = step(&script, &interrupt);
    let ScriptStepReply::Need { index: 0, call } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(
        call,
        serde_json::from_value::<ScriptCall>(expected).unwrap()
    );
    script.answers.push(ScriptAnswer {
        index: 0,
        call_digest: call.digest().unwrap(),
        outcome: ScriptOutcome::Success(serde_json::from_value(receipt.clone()).unwrap()),
    });
    receipt.as_object_mut().unwrap().remove("kind");
    assert_eq!(
        step(&script, &interrupt),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(receipt).unwrap()),
            persist: None,
        }
    );
}

#[test]
fn delegation_receipts_replay_as_records() {
    let id = "1700000000000001";
    replay(
        "return reply_parent('update')",
        json!({"kind":"reply_parent","body":"update"}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"steered"}),
    );
    replay(
        "return reply_parent('done', type='custom', color='abcdef,#123456', title=' Report ', collapsible=True)",
        json!({"kind":"reply_parent","body":"done","type":"custom","color":"abcdef,#123456","title":" Report ","collapsible":true}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"started"}),
    );
    replay(
        "return watch_turns([{'chat_id': '1700000000000001', 'turn_id': 'a'}], archive=True, ref='batch')",
        json!({"kind":"watch_turns","turns":[{"chat_id":id,"turn_id":"a"}],"archive":true,"ref":"batch"}),
        json!({"kind":"watch_turns","watch_id":"w"}),
    );
    replay(
        "return watch_turns([{'chat_id': '1700000000000001', 'turn_id': 'a'}], type='custom', color='abcdef,#123456', title=' Results ', collapsible=True)",
        json!({"kind":"watch_turns","turns":[{"chat_id":id,"turn_id":"a"}],"type":"custom","color":"abcdef,#123456","title":" Results ","collapsible":true}),
        json!({"kind":"watch_turns","watch_id":"w"}),
    );
    replay(
        "return get_turn('1700000000000001', 'a', offset=3, limit_bytes=2)",
        json!({"kind":"get_turn","chat_id":id,"turn_id":"a","offset":3,"limit_bytes":2}),
        json!({"kind":"get_turn","chat_id":id,"turn_id":"a","text":"é","next_offset":5,"status":"completed","best_effort":false}),
    );
    replay(
        "return retire_child('1700000000000001')",
        json!({"kind":"retire_child","chat_id":id}),
        json!({"kind":"retire_child","chat_id":id}),
    );
    replay(
        "return resume_chat('1700000000000001', 'more', allow_steer=True)",
        json!({"kind":"resume_chat","chat_id":id,"prompt":"more","notify":false,"allow_steer":true}),
        json!({"kind":"resume_chat","chat_id":id,"turn_id":"a","delivery":"started"}),
    );
    replay(
        "return start_chat(prompt='hello', preambles=['11111111-1111-4111-8111-111111111111:member'])",
        json!({"kind":"start_chat","prompt":"hello","preambles":["11111111-1111-4111-8111-111111111111:member"]}),
        json!({"kind":"start_chat","chat_id":id,"turn_id":"a"}),
    );
}

#[test]
fn malformed_delegation_requests_fail_before_dispatch() {
    for source in [
        "reply_parent(' ')",
        "reply_parent('hello','extra')",
        "reply_parent('x', type='custom')",
        "reply_parent('x', type='info', color='abcdef')",
        "reply_parent('x', type='unknown')",
        "reply_parent('x', color='abc')",
        "reply_parent('x', title='a\\nb')",
        "reply_parent('x', collapsible=False, title=' ')",
        "reply_parent('x', markdown=True)",
        "retire_child('bad')",
        "watch_turns([])",
        "watch_turns([['1700000000000001','t']])",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t','extra':True}])",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'},{'chat_id':'1700000000000001','turn_id':'t','delivery':'started'}])",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':str(i)} for i in range(17)])",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'}], type='custom')",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'}], type='info', color='abcdef')",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'}], color='abc')",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'}], title=' ')",
        "watch_turns([{'chat_id':'1700000000000001','turn_id':'t'}], collapsible=False, markdown=True)",
        "get_turn('1700000000000001',' ')",
        "get_turn('1700000000000001', 't', limit_bytes=10001)",
        "get_turn('1700000000000001', 't', limit_bytes=0)",
        "get_turn('1700000000000001', 't', offset=-1)",
        "start_chat(prompt='hello', preambles=['bad'])",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn mismatched_delegation_answers_fail_replay() {
    let id = "1700000000000001";
    for (source, result) in [
        (
            "return reply_parent('hello')",
            json!({"kind":"reply_parent","delivery":"queued","turn_id":"t"}),
        ),
        (
            "return resume_chat('1700000000000001','more')",
            json!({"kind":"resume_chat","chat_id":id,"turn_id":"t","delivery":"started"}),
        ),
        (
            "return retire_child('1700000000000001')",
            json!({"kind":"retire_child","chat_id":"1700000000000002"}),
        ),
        (
            "return get_turn('1700000000000001','t')",
            json!({"kind":"get_turn","chat_id":id,"turn_id":"other","status":"running","best_effort":false}),
        ),
        (
            "return get_turn('1700000000000001','t')",
            json!({"kind":"get_turn","chat_id":id,"turn_id":"t","status":"completed","text":"é","next_offset":1,"best_effort":false}),
        ),
    ] {
        let mut script = request(source);
        let interrupt = Interrupt::new();
        let ScriptStepReply::Need { call, .. } = step(&script, &interrupt) else {
            panic!("{source}")
        };
        script.answers.push(ScriptAnswer {
            index: 0,
            call_digest: call.digest().unwrap(),
            outcome: ScriptOutcome::Success(serde_json::from_value(result).unwrap()),
        });
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    }
}
