//! Tests chat view paging, mirroring `contract/__tests__/chat-view-paging.test.js`.

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_contract::chat_view::{
    ChatHistoryResponse, ChatMessagesRequest, InvalidHistoryPage, TranscriptMessage,
    TranscriptPageRelations, is_relationally_valid_transcript_page, parse_chat_history_response,
};
use garcon_js::Number;
use serde_json::json;

const TS: &str = "2026-08-16T00:00:00.000Z";
const CHAT_ID: &str = "1785337200123456";

#[test]
fn tlv5_page_09_contract_01_accepts_an_all_hidden_page_with_an_advancing_raw_continuation() {
    assert!(is_relationally_valid_transcript_page(
        TranscriptPageRelations {
            messages: &[],
            last_ordinal: 300.0,
            page_oldest_ordinal: 0.0,
            page_newest_ordinal: 250.0,
            next_before_ordinal: Some(201.0),
            has_more: true,
        }
    ));
}

#[test]
fn tlv5_page_10_contract_01_makes_hasmore_exactly_equivalent_to_a_raw_continuation() {
    let messages = [TranscriptMessage {
        ordinal: Number(225.0),
        message: ChatMessage::Assistant(AssistantMessage {
            timestamp: TS.to_owned(),
            content: "visible".to_owned(),
            questions: None,
        }),
    }];
    let valid = TranscriptPageRelations {
        messages: &messages,
        last_ordinal: 300.0,
        page_oldest_ordinal: 225.0,
        page_newest_ordinal: 250.0,
        next_before_ordinal: Some(201.0),
        has_more: true,
    };
    assert!(!is_relationally_valid_transcript_page(
        TranscriptPageRelations {
            has_more: false,
            ..valid
        }
    ));
    assert!(!is_relationally_valid_transcript_page(
        TranscriptPageRelations {
            next_before_ordinal: None,
            ..valid
        }
    ));
    assert!(is_relationally_valid_transcript_page(valid));
}

#[test]
fn parses_a_request_correlated_complete_page_and_rejects_view_drift() {
    let request = ChatMessagesRequest {
        chat_id: CHAT_ID.to_owned(),
        limit: Some(Number(200.0)),
        before_ordinal: Some(Number(251.0)),
        transcript_view_id: Some("view-1".to_owned()),
        purpose: None,
    };
    let mut response = json!({
        "historyState": {"kind": "complete"},
        "chatId": CHAT_ID,
        "messages": [{
            "ordinal": 225,
            "message": {"type": "assistant-message", "timestamp": TS, "content": "visible"},
        }],
        "resendCandidates": [],
        "transcriptViewId": "view-1",
        "lastOrdinal": 300,
        "pageOldestOrdinal": 225,
        "pageNewestOrdinal": 250,
        "nextBeforeOrdinal": 51,
        "hasMore": true,
        "limit": 200,
    });
    let parsed = parse_chat_history_response(&request, &response).unwrap();
    assert!(matches!(parsed, ChatHistoryResponse::Complete(_)));
    assert_eq!(serde_json::to_value(parsed).unwrap(), response);

    response["transcriptViewId"] = json!("view-2");
    assert_eq!(
        parse_chat_history_response(&request, &response),
        Err(InvalidHistoryPage::Field(
            "transcriptViewId does not match request".to_owned()
        ))
    );
}

#[test]
fn parses_a_degraded_page_only_when_transcript_fields_are_absent() {
    let request = ChatMessagesRequest {
        chat_id: CHAT_ID.to_owned(),
        limit: Some(Number(1.0)),
        before_ordinal: None,
        transcript_view_id: None,
        purpose: None,
    };
    let mut response = json!({
        "historyState": {"kind": "degraded", "errorCode": "TRANSCRIPT_UNAVAILABLE", "retryable": true},
        "chatId": CHAT_ID,
        "messages": [],
    });
    let parsed = parse_chat_history_response(&request, &response).unwrap();
    assert!(matches!(parsed, ChatHistoryResponse::Unavailable(_)));
    assert_eq!(serde_json::to_value(parsed).unwrap(), response);

    response["lastOrdinal"] = json!(0);
    assert_eq!(
        parse_chat_history_response(&request, &response),
        Err(InvalidHistoryPage::Field(
            "unavailable lastOrdinal".to_owned()
        ))
    );
}
