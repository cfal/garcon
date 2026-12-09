//! Tests transcript replay responses, mirroring
//! `contract/__tests__/ws-transcript-replay.test.js`.

use garcon_contract::ws_events::{ServerWsMessage, parse_server_ws_message};
use serde_json::{Value, json};

fn response() -> Value {
    json!({
        "type": "chat-subscribed",
        "clientRequestId": "request-1",
        "chatId": "chat-1",
        "transcriptViewId": "view-1",
        "messages": [],
        "firstOrdinal": 21,
        "lastOrdinal": 220,
        "nextAfterOrdinal": 220,
        "throughOrdinal": 500,
        "hasMore": true,
        "resendCandidates": [],
        "transientFeed": {
            "serverInstanceId": "server-instance-test",
            "chatId": "chat-1",
            "transcriptViewId": "view-1",
            "transientRevision": 0,
            "rows": [],
        },
    })
}

fn assert_round_trips(response: &Value) {
    let parsed = parse_server_ws_message(response).unwrap().unwrap();
    assert!(matches!(parsed, ServerWsMessage::ChatSubscribed(_)));
    assert_eq!(serde_json::to_value(parsed).unwrap(), *response);
}

#[test]
fn tlv5_replay_01_contract_01_preserves_the_fixed_watermark_and_next_cursor_on_replay_responses() {
    assert_round_trips(&response());
}

#[test]
fn rejects_replay_responses_without_continuation_metadata() {
    let mut input = response();
    for field in ["nextAfterOrdinal", "throughOrdinal", "hasMore"] {
        input.as_object_mut().unwrap().remove(field);
    }
    assert!(parse_server_ws_message(&input).unwrap().is_none());
}

#[test]
fn rejects_a_replay_cursor_beyond_its_fixed_watermark() {
    let mut input = response();
    input["nextAfterOrdinal"] = json!(501);
    assert!(parse_server_ws_message(&input).unwrap().is_none());

    input["lastOrdinal"] = json!(501);
    input["hasMore"] = json!(false);
    assert!(parse_server_ws_message(&input).unwrap().is_none());
}

#[test]
fn rejects_replay_metadata_that_does_not_advance_one_raw_range() {
    let mut input = response();
    for invalid in [219, 221, 501] {
        input["nextAfterOrdinal"] = json!(invalid);
        assert!(
            parse_server_ws_message(&input).unwrap().is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn requires_hasmore_to_agree_with_the_fixed_high_watermark() {
    let mut input = response();
    input["hasMore"] = json!(false);
    assert!(parse_server_ws_message(&input).unwrap().is_none());

    input["lastOrdinal"] = json!(500);
    input["nextAfterOrdinal"] = json!(500);
    assert_round_trips(&input);

    input["hasMore"] = json!(true);
    assert!(parse_server_ws_message(&input).unwrap().is_none());
}
