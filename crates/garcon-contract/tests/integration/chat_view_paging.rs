use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_contract::chat_view::{
    TranscriptMessage, TranscriptPageRelations, is_relationally_valid_transcript_page,
};
use garcon_js::Number;

const TS: &str = "2026-08-16T00:00:00.000Z";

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
