use garcon_contract::chat_types::{ChatMessage, parse_chat_message, parse_chat_messages};
use garcon_contract::chat_view::parse_transcript_message;
use garcon_contract::ws_events::{ServerWsMessage, parse_server_ws_message};
use garcon_js::Number;
use serde_json::{Value, json};

const AT: &str = "2026-01-01T00:00:00.000Z";
const INHERITED_KEYS: [&str; 5] = [
    "__proto__",
    "constructor",
    "toString",
    "valueOf",
    "hasOwnProperty",
];

fn invalid_messages() -> Vec<Value> {
    let mut messages = vec![
        Value::Null,
        json!(false),
        json!(42),
        json!("message"),
        json!([]),
        json!({}),
    ];
    messages.extend(
        INHERITED_KEYS
            .into_iter()
            .chain(["unknown-type"])
            .map(|kind| json!({"type": kind, "timestamp": AT})),
    );
    messages
}

fn assistant(content: &str) -> Value {
    json!({"type": "assistant-message", "timestamp": AT, "content": content})
}

#[test]
fn rejects_nonrecords_unknown_types_and_inherited_parser_names() {
    for message in invalid_messages() {
        assert_eq!(parse_chat_message(&message), Ok(None), "{message}");
    }
}

#[test]
fn drops_invalid_entries_without_losing_valid_messages_in_mixed_arrays() {
    let assistant = assistant("Synthetic reply");
    let tool = json!({"type":"bash-tool-use", "timestamp": AT, "toolId":"tool-1", "command":"pwd"});
    let mut messages = invalid_messages();
    messages.extend([assistant.clone(), Value::Null, tool.clone()]);
    let parsed = parse_chat_messages(&Value::Array(messages)).unwrap();
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        json!([assistant, tool])
    );
    assert!(parse_chat_messages(&Value::Null).unwrap().is_empty());
}

#[test]
fn keeps_an_unsupported_message_placeholder_at_the_original_browser_ordinal() {
    for message in invalid_messages() {
        let parsed = parse_transcript_message(&json!({"ordinal": 7, "message": message}))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.ordinal, Number(7.0));
        let ChatMessage::Error(error) = parsed.message else {
            panic!("expected unsupported-message placeholder: {parsed:?}");
        };
        assert_eq!(
            error.content,
            "This message type is not supported by this app version. Reload to update."
        );
    }
}

#[test]
fn rejects_inherited_parser_keys_and_preserves_the_transcript_fallback() {
    for kind in INHERITED_KEYS {
        let message =
            json!({"type": kind, "timestamp": AT, "content": "Synthetic unsupported message"});
        assert_eq!(parse_chat_message(&message), Ok(None));
        let fallback = parse_transcript_message(&json!({"ordinal": 2, "message": message}))
            .unwrap()
            .unwrap();
        assert_eq!(fallback.ordinal, Number(2.0));
        let ChatMessage::Error(error) = &fallback.message else {
            panic!("expected unsupported-message placeholder: {fallback:?}");
        };
        assert_eq!(error.timestamp, AT);
        assert!(error.content.contains("not supported"));

        let first = json!({"ordinal": 1, "message": assistant("Synthetic first message")});
        let last = json!({"ordinal": 3, "message": assistant("Synthetic last message")});
        let ws = parse_server_ws_message(&json!({
            "type": "chat-messages",
            "chatId": "1700000000000001",
            "transcriptViewId": "synthetic-view",
            "firstOrdinal": 1,
            "lastOrdinal": 3,
            "resendCandidates": [],
            "messages": [first, {"ordinal": 2, "message": message}, last],
        }))
        .unwrap()
        .unwrap();
        assert!(matches!(ws, ServerWsMessage::ChatMessages(_)));
        assert_eq!(
            serde_json::to_value(ws).unwrap()["messages"],
            json!([first, fallback, last])
        );
    }
}

#[test]
fn tlv5_preamble_11_websocket_selection_notices_keep_titles_and_fence_addressing() {
    const CHAT: &str = "1783725900000200";
    let first = json!({"id":"3502b645-222b-49d2-ac39-1c91f9fb1174","title":"Synthetic first"});
    let second = json!({"id":"80becfa6-c9c7-4b31-9190-fd23c0bedf9c","title":"Synthetic second"});
    let notice = json!({"type":"transcript-notice","timestamp":AT,"content":"Preambles updated"});
    let frame = |detail: Value| {
        let mut message = notice.clone();
        message["detail"] = detail;
        json!({
            "type":"chat-messages", "chatId":CHAT, "transcriptViewId":"synthetic-view",
            "firstOrdinal":3, "lastOrdinal":3, "resendCandidates":[],
            "messages":[{"ordinal":3,"message":message}],
        })
    };
    let selection = |preambles| json!({"type":"preamble-selection-changed","preambles":preambles});
    for entries in [json!([]), json!([second, first])] {
        let valid = frame(selection(entries));
        assert_eq!(
            json!(parse_server_ws_message(&valid).unwrap().unwrap()),
            valid
        );
        for (field, value) in [
            ("transcriptViewId", json!("")),
            ("firstOrdinal", json!(4)),
            ("lastOrdinal", json!(2)),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(
                parse_server_ws_message(&invalid).unwrap().is_none(),
                "{invalid}"
            );
        }
    }

    let mut private = first.clone();
    private["content"] = json!("Synthetic private body");
    let mut malformed_id = first.clone();
    malformed_id["id"] = json!("not-a-preamble-id");
    for entries in [
        json!([first, first]),
        json!([private]),
        json!([malformed_id]),
    ] {
        let parsed = parse_server_ws_message(&frame(selection(entries)))
            .unwrap()
            .unwrap();
        assert_eq!(
            json!(parsed)["messages"],
            json!([{"ordinal":3,"message":notice}])
        );
    }

    let invalidation = json!({"type":"chat-preambles-invalidated","chatId":CHAT,"revision":0});
    assert_eq!(
        json!(parse_server_ws_message(&invalidation).unwrap().unwrap()),
        invalidation
    );
    for (field, value) in [
        ("chatId", json!("chat-1")),
        ("chatId", json!("")),
        ("revision", json!(-1)),
        ("revision", json!(1.5)),
        ("revision", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut malformed = invalidation.clone();
        malformed[field] = value;
        assert!(
            parse_server_ws_message(&malformed).unwrap().is_none(),
            "{malformed}"
        );
    }
}

mod transcript_notice_contract {
    use super::*;
    use garcon_contract::agent_start_progress::{
        AGENT_START_PROGRESS_CONTENT, AGENT_START_PROGRESS_PHASES,
    };

    const AT: &str = "2026-08-16T00:00:00.000Z";
    const PREAMBLE_ID: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";

    fn parse(input: &Value) -> ChatMessage {
        parse_chat_message(input).unwrap().unwrap()
    }

    fn round_trip(input: Value) {
        assert_eq!(json!(parse(&input)), input);
    }

    fn notice(content: &str) -> Value {
        json!({"type": "transcript-notice", "timestamp": AT, "content": content})
    }

    #[test]
    fn round_trips_the_milestone() {
        assert_eq!(AGENT_START_PROGRESS_PHASES.len(), 6);
        for (phase, (content_phase, content)) in AGENT_START_PROGRESS_PHASES
            .into_iter()
            .zip(AGENT_START_PROGRESS_CONTENT)
        {
            assert_eq!(phase, content_phase);
            let mut message = notice(content);
            message["detail"] = json!({"type": "agent-start-progress", "phase": phase.as_str()});
            round_trip(message);
        }
    }

    #[test]
    fn preamble_selection_01_contract_02_round_trips_through_a_notice_message() {
        let mut message = notice("Preambles updated");
        message["detail"] = json!({"type": "preamble-selection-changed", "preambles": [
            {"id": PREAMBLE_ID, "title": "Repository conventions"}
        ]});
        round_trip(message);
    }

    #[test]
    fn tlv5_preamble_01_contract_01_round_trips_immutable_preamble_title_snapshots_without_accepting_private_fields()
     {
        let mut message = notice("Preambles applied");
        let detail = json!({"type": "preamble-application", "preambles": [
            {"id": PREAMBLE_ID, "title": "Repository conventions"},
            {"id": "80becfa6-c9c7-4b31-9190-fd23c0bedf9c", "title": "Security constraints"}
        ]});
        message["detail"] = detail.clone();
        round_trip(message);

        let parser = garcon_contract::transcript_notice_details::parse_transcript_notice_detail;
        assert_eq!(json!(parser(&detail)), detail);
        let item = &detail["preambles"][0];
        let mut private = item.clone();
        private["content"] = json!("private body");
        let mut candidate = detail.clone();
        candidate["preambles"] = json!([private]);
        assert!(parser(&candidate).is_none());
        let mut candidate = detail.clone();
        candidate["content"] = json!("private body");
        assert!(parser(&candidate).is_none());
        let mut candidate = detail.clone();
        candidate["preambles"] = json!([item, item]);
        assert!(parser(&candidate).is_none());
    }

    #[test]
    fn tlv5_adopt_04_contract_01_round_trips_the_typed_carryover_quarantine_detail_exactly() {
        let mut message = notice(
            "Some earlier chat history could not be migrated. Quarantine reference: artifact-1.",
        );
        message["detail"] = json!({"type": "carryover-migration-quarantine", "artifactId": "artifact-1", "errorCode": "CARRYOVER_PARSE_FAILED"});
        round_trip(message);
    }

    #[test]
    fn round_trips_typed_handoff_summaries_without_matching_title_only_notices() {
        use garcon_contract::transcript_notice_details::is_handoff_summary_notice_detail as is_handoff;
        let mut message = notice("Objective and current state.");
        message["detail"] = json!({"type": "handoff-summary"});
        message["title"] = json!("Handoff summary");
        assert!(is_handoff(&message["detail"]));
        assert!(is_handoff(
            &json!({"type": "handoff-summary", "title": "Handoff summary"})
        ));
        assert!(!is_handoff(&json!({"title": "Handoff summary"})));
        assert!(!is_handoff(&json!({"type": "ordinary-notice"})));
        round_trip(message);
    }

    #[test]
    fn round_trips_typed_chat_id_discovery_notices() {
        use garcon_contract::transcript_notice_details::is_chat_id_discovery_failure_notice_detail as is_failure;
        for detail in [
            json!({"type": "chat-id-disclosure"}),
            json!({"type": "chat-id-discovery-failure", "reason": "disabled"}),
            json!({"type": "chat-id-discovery-failure", "reason": "delivery-failed"}),
        ] {
            let mut message = notice("Synthetic discovery notice.");
            message["detail"] = detail;
            message["title"] = json!("Garcon Chat ID");
            round_trip(message);
        }
        for reason in ["unsupported", "invalid"] {
            assert!(!is_failure(
                &json!({"type": "chat-id-discovery-failure", "reason": reason})
            ));
        }
    }

    #[test]
    fn round_trips_typed_inter_agent_message_notices() {
        use garcon_contract::transcript_notice_details::{
            is_inter_agent_message_outcome_notice_detail as is_outcome,
            is_inter_agent_message_received_notice_detail as is_received,
            parse_transcript_notice_detail,
        };
        let outcome = json!({"type": "inter-agent-message-outcome", "results": [
            {"chatId": "1787974832309199", "status": "delivered"},
            {"chatId": "1787973671383699", "status": "queued"},
            {"chatId": "1787971111111111", "status": "failed", "reason": "target-not-found"},
            {"chatId": "1787972222222222", "status": "failed", "reason": "disabled"},
            {"chatId": "1787973333333333", "status": "failed", "reason": "delivery-unknown"},
            {"chatId": "1787974444444444", "status": "failed", "reason": "not-attempted"}
        ]});
        let received =
            json!({"type": "inter-agent-message-received", "fromChatId": "1787974832309199"});
        let hidden = json!({"type": "inter-agent-message-received", "fromChatId": null});
        let styled = json!({
            "type": "inter-agent-message-received",
            "fromChatId": "1787974832309199",
            "presentation": {
                "origin": "cli",
                "style": "custom",
                "customStyle": {"lightAccent": "#abcdef", "darkAccent": "#123456"},
                "title": "Synthetic reply",
                "disclosure": "collapsed"
            }
        });
        let mut malformed = received.clone();
        malformed["presentation"] = json!("invalid");
        assert_eq!(json!(parse_transcript_notice_detail(&malformed)), received);
        assert!(is_outcome(&outcome));
        assert!(is_received(&received));
        assert!(is_received(&hidden));
        for detail in [outcome, received, hidden, styled] {
            let mut message = notice("Inter-agent message.");
            message["title"] = json!("Inter-agent message");
            message["detail"] = detail.clone();
            round_trip(message);
            let mut input = detail.clone();
            input["ignored"] = json!(true);
            assert_eq!(json!(parse_transcript_notice_detail(&input)), detail);
        }
    }

    #[test]
    fn round_trips_title_only_notices_without_inventing_semantic_detail() {
        let mut message = notice("Earlier chat history was small enough to carry over as context.");
        message["title"] = json!("History carried without compaction");
        round_trip(message);
    }

    #[test]
    fn does_not_reinterpret_other_message_kinds_as_cli_rows() {
        let expected = notice("Former CLI notice shape.");
        let mut message = expected.clone();
        message["detail"] = json!({"type": "cli-row"});
        let parsed = parse(&message);
        assert!(matches!(parsed, ChatMessage::Notice(_)));
        assert_eq!(json!(parsed), expected);

        let expected =
            json!({"type": "error", "timestamp": AT, "content": "Former CLI error shape."});
        let mut message = expected.clone();
        message["title"] = json!("Ignored title");
        message["detail"] = json!({"type": "cli-row"});
        let parsed = parse(&message);
        assert!(matches!(parsed, ChatMessage::Error(_)));
        assert_eq!(json!(parsed), expected);
    }

    #[test]
    fn renders_unknown_semantic_detail_as_a_plain_transcript_notice() {
        let mut expected = notice("Future notice shape.");
        expected["title"] = json!("Future notice");
        let mut message = expected.clone();
        message["detail"] = json!({"type": "not-yet-known"});
        assert_eq!(json!(parse(&message)), expected);
    }

    #[test]
    fn round_trips_explicit_preset_and_custom_cli_rows() {
        for presentation in [
            json!({"style": "info"}),
            json!({"style": "notice"}),
            json!({"style": "error"}),
            json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
        ] {
            round_trip(
                json!({"type": "cli-row", "timestamp": AT, "content": "**Deployment complete.**",
                "presentation": presentation, "format": "markdown", "title": "Deployment", "disclosure": "collapsed"}),
            );
        }
    }

    #[test]
    fn safely_normalizes_malformed_explicit_cli_presentation() {
        let mut message = json!({"type": "cli-row", "timestamp": AT, "content": "Malformed custom.",
            "presentation": {"style": "custom", "customStyle": {"lightAccent": "red"}}, "format": "html"});
        let parsed = parse(&message);
        message["presentation"] = json!({"style": "notice"});
        message["format"] = json!("plain");
        message["disclosure"] = json!("expanded");
        assert_eq!(json!(parsed), message);
        round_trip(json!({"type": "error", "timestamp": AT, "content": "Provider failed."}));
    }
}
