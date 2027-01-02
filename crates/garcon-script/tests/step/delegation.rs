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
    let ScriptStepReply::Need {
        chat_data: _,
        index: 0,
        call,
    } = reply
    else {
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
            chat_data: None,
        }
    );
}

#[test]
fn delegation_receipts_replay_as_records() {
    let id = "1700000000000001";
    replay(
        "return reply_parent('update')",
        json!({"kind":"reply_parent","body":"update"}),
        json!({"kind":"reply_parent","delivery":"steered"}),
    );
    replay(
        "return reply_parent('done', color='abcdef,#123456', title=' Report ', collapsible=True)",
        json!({"kind":"reply_parent","body":"done","color":"abcdef,#123456","title":" Report ","collapsible":true}),
        json!({"kind":"reply_parent","delivery":"started"}),
    );
    replay(
        "return start_chat('hello', project_path='/project', tags=['test'], endpoint_id='endpoint', message_title='Task', type='info', preambles=[])",
        json!({"kind":"start_chat","prompt":"hello","project_path":"/project","tags":["test"],"endpoint_id":"endpoint","message_title":"Task","type":"info","preambles":[]}),
        json!({"kind":"start_chat","chat_id":id}),
    );
    replay(
        "return resume_chat('1700000000000001', 'more', model='new', reasoning_effort='high', collapsible=True)",
        json!({"kind":"resume_chat","chat_id":id,"prompt":"more","model":"new","reasoning_effort":"high","collapsible":true}),
        json!({"kind":"resume_chat","chat_id":id,"delivery":"started"}),
    );
    for call in [
        "stop_chat",
        "stop_child_chat",
        "archive_child_chat",
        "delete_child_chat",
    ] {
        replay(
            &format!("return {call}('1700000000000001')"),
            json!({"kind":call,"chat_id":id}),
            json!({"kind":call,"chat_id":id}),
        );
    }
    replay(
        "return resume_child_chat('1700000000000001', 'more', allow_steer=True)",
        json!({"kind":"resume_child_chat","chat_id":id,"prompt":"more","allow_steer":true}),
        json!({"kind":"resume_child_chat","chat_id":id,"delivery":"started"}),
    );
    replay(
        "return start_child_chat(prompt='hello', preambles=['11111111-1111-4111-8111-111111111111:member'], ref='job-1')",
        json!({"kind":"start_child_chat","prompt":"hello","preambles":["11111111-1111-4111-8111-111111111111:member"],"ref":"job-1"}),
        json!({"kind":"start_child_chat","chat_id":id}),
    );
}

#[test]
fn malformed_delegation_requests_fail_before_dispatch() {
    for source in [
        "reply_parent(' ')",
        "reply_parent('hello','extra')",
        "reply_parent('hello', hide_chat_id=1)",
        "reply_parent('hello', hide_name=None)",
        "start_chat('hello', type='info', color='abcdef')",
        "reply_parent('x', type='custom', color='abcdef')",
        "reply_parent('x', type='custom')",
        "reply_parent('x', type='info', color='abcdef')",
        "reply_parent('x', type='unknown')",
        "reply_parent('x', color='abc')",
        "reply_parent('x', title='a\\nb')",
        "reply_parent('x', collapsible=False, title=' ')",
        "reply_parent('x', markdown=True)",
        "archive_child_chat('bad')",
        "resume_chat('1700000000000001','more',model='new',allow_steer=True)",
        "resume_child_chat('1700000000000001','more',permission_mode='default',allow_steer=True)",
        "start_chat('hello', type='custom')",
        "start_child_chat(prompt='hello', preambles=['bad alias'])",
        "start_child_chat('hello', notify=True)",
        "resume_child_chat('1700000000000001', 'more', ref='follow-up')",
        "resume_child_chat('1700000000000001', 'more', notify=True)",
        "add_row('x', chat_id='1700000000000001')",
        "add_row('x', ref='note')",
        "add_chat_row('bad', 'x')",
        "add_chat_row('1700000000000001', 'x', idempotency_key=' ')",
        "tickets.list(ref='x')",
        "tickets.read('G-1', idempotency_key='x')",
        "tickets.history('G-1', ref='x')",
        "tickets.comment('G-1', 'x', ref='x')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn mismatched_delegation_answers_fail_replay() {
    for (source, result) in [
        (
            "return reply_parent('hello')",
            json!({"kind":"reply_parent","delivery":"unknown"}),
        ),
        (
            "return resume_child_chat('1700000000000001','more')",
            json!({"kind":"resume_child_chat","chat_id":"1700000000000001","delivery":"steered"}),
        ),
        (
            "return archive_child_chat('1700000000000001')",
            json!({"kind":"archive_child_chat","chat_id":"1700000000000002"}),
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
