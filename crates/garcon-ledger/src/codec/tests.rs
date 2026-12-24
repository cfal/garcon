use garcon_contract::transcript_anchor_page::is_transcript_anchor;

use super::*;
use crate::{
    contracts::{
        is_conversational_ledger_row, is_presentation_only_provider_row, transcript_view_id,
    },
    garcon_command_publication::message_timestamp,
    projection::{
        FrozenConversationDrafts, PreviewEdges, frozen_conversation_drafts,
        message_for_conversation_row, preview_messages,
    },
};
use serde_json::json;

fn reload(value: Value) -> Result<ChatMessage, LedgerCodecError> {
    let row = decode_ledger_row(&StoredLedgerRow {
        view_id: "synthetic-view".into(),
        ordinal: Number(1.0),
        kind: "provider-row".into(),
        at: "t".into(),
        client_message_id: None,
        payload_json: json!({"providerMeta": null, "value": value}).to_string(),
    })?;
    let LedgerRowData::ProviderRow { message } = row.data else {
        panic!("expected provider row");
    };
    Ok(message)
}

fn reload_row(ordinal: u64, value: Value) -> LedgerRow {
    decode_ledger_row(&StoredLedgerRow {
        view_id: "synthetic-view".into(),
        ordinal: Number(ordinal as f64),
        kind: "provider-row".into(),
        at: "t".into(),
        client_message_id: None,
        payload_json: json!({"providerMeta": null, "value": value}).to_string(),
    })
    .unwrap()
}

fn user_row(ordinal: u64, content: &str) -> LedgerRow {
    LedgerRow {
        view_id: transcript_view_id("synthetic-view").unwrap(),
        ordinal,
        at: "t".into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: LedgerUserInputDetail {
                client_message_id: Some("synthetic-input".into()),
                message: UserMessage {
                    timestamp: "t".into(),
                    content: content.into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                attachments: Vec::new(),
                steer: false,
                preamble_boundary: None,
                preamble_prefix_receipt: None,
            },
        },
    }
}

#[test]
fn stored_provider_collisions_reload_as_inert_reserved_evidence() {
    let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
    let id = format!("garcon-script:{view}");
    let opaque = json!({
        "type":"tool-result", "timestamp":"t", "toolId":"ordinary", "isError":false,
        "content":{"type":"garcon-script-result","payload":"private"}
    });
    assert!(parse_message(&opaque).is_err());
    let script = json!({
        "type":"garcon-script-tool-use","timestamp":"t","toolId":id,
        "source":{"code":"return 1"},"kind":"ordinary"
    });
    for value in [
        opaque,
        json!({"type":"tool-result","timestamp":"t","toolId":id,"isError":false,
            "content":{"type":"garcon-script-result","requestViewId":view,"requestOrdinal":2,
                "status":"ok","returnKind":"silent","effectCount":0,"executorId":"local"}}),
        json!({"type":"tool-result","timestamp":"t","toolId":id,"content":"private"}),
        json!({"type":"bash-tool-use","timestamp":"t","toolId":id,"command":"private"}),
        json!({"type":"permission-request","timestamp":"t","permissionOccurrenceId":"p",
            "requestedTool":script}),
        script,
        json!({"type":"garcon-script-update","timestamp":"t","toolId":id,"updateId":"child:0",
            "kind":"child","status":"ok","count":1,"requestViewId":view,"requestOrdinal":2}),
    ] {
        let message = reload(value).unwrap();
        assert!(is_reserved_script_evidence(&message));
        assert_eq!(
            message,
            ChatMessage::ToolResult(ToolResultMessage::new(
                "t".into(),
                "garcon-script:unavailable".into(),
                Opaque::from_value(Value::Null),
                false,
                None
            ))
        );
    }
}

#[test]
fn stored_provider_rows_keep_ordinary_content_and_reject_unrelated_invalid_messages() {
    let ordinary = json!({"type":"tool-result","timestamp":"t","toolId":"ordinary",
        "content":{"type":"provider-result","payload":[1,2]},"isError":false});
    assert_eq!(
        reload(ordinary.clone()).unwrap(),
        parse_message(&ordinary).unwrap()
    );
    assert!(reload(json!({"type":"permission-request","requestedTool":ordinary})).is_err());
    assert!(reload(json!({"type":"invalid","content":{"type":"garcon-script-result"}})).is_err());
}

#[test]
fn sanitized_reserved_script_provider_rows_are_presentation_only_in_conversational_folds() {
    let collision = reload_row(
        2,
        json!({
            "type":"tool-result", "timestamp":"t", "toolId":"ordinary", "isError":false,
            "content":{"type":"garcon-script-result","payload":"private"}
        }),
    );
    let LedgerRowData::ProviderRow { message } = &collision.data else {
        panic!("expected provider row");
    };
    assert!(is_reserved_script_evidence(message));
    assert!(is_presentation_only_provider_row(&collision));
    assert!(!is_conversational_ledger_row(&collision));
    assert!(message_for_conversation_row(&collision).is_none());

    let input = user_row(1, "Synthetic prompt");
    let ordinary = reload_row(
        3,
        json!({
            "type":"assistant-message", "timestamp":"t", "content":"Synthetic ordinary output"
        }),
    );
    assert!(is_conversational_ledger_row(&ordinary));
    assert!(message_for_conversation_row(&ordinary).is_some());

    let preview = preview_messages(&PreviewEdges {
        head: vec![input.clone(), collision.clone()],
        first_omitted_head_ordinal: None,
        tail: vec![collision.clone(), ordinary.clone()],
    })
    .unwrap();
    assert!(
        matches!(&preview.first, ChatMessage::User(message) if message.content == "Synthetic prompt")
    );
    assert!(
        matches!(&preview.last, ChatMessage::Assistant(message) if message.content == "Synthetic ordinary output")
    );
    assert!(
        preview_messages(&PreviewEdges {
            head: vec![input.clone(), collision.clone()],
            first_omitted_head_ordinal: None,
            tail: vec![collision.clone()],
        })
        .is_none()
    );
    assert!(
        preview_messages(&PreviewEdges {
            head: vec![collision.clone()],
            first_omitted_head_ordinal: None,
            tail: vec![collision.clone()],
        })
        .is_none()
    );

    let rows = [input.clone(), collision.clone(), ordinary.clone()];
    let drafts =
        frozen_conversation_drafts(&rows, &transcript_view_id("synthetic-target-view").unwrap());
    assert_eq!(drafts.len(), 2);
    assert!(matches!(&drafts[0].data, LedgerRowData::UserInput { .. }));
    let LedgerRowData::ProviderRow {
        message: ChatMessage::Assistant(assistant),
    } = &drafts[1].data
    else {
        panic!("expected ordinary assistant row");
    };
    assert_eq!(assistant.content, "Synthetic ordinary output");
    assert!(drafts.iter().all(|draft| draft.provider_meta.is_none()));
}

#[test]
fn assistant_progress_round_trips_as_a_conversational_provider_row() {
    let value = json!({
        "type":"assistant-progress", "timestamp":"t",
        "content":"Synthetic progress note <garcon-get-chat-id />",
    });
    let message = reload(value.clone()).unwrap();
    assert_eq!(message, parse_message(&value).unwrap());
    let row = reload_row(4, value);
    let LedgerRowData::ProviderRow {
        message: ChatMessage::AssistantProgress(progress),
    } = &row.data
    else {
        panic!("expected an assistant progress row");
    };
    assert_eq!(
        progress.content,
        "Synthetic progress note <garcon-get-chat-id />"
    );
    assert!(is_conversational_ledger_row(&row));
    assert!(!is_presentation_only_provider_row(&row));
    assert_eq!(message_for_conversation_row(&row), Some(message.clone()));
    assert!(is_transcript_anchor(&message));
    assert_eq!(message_timestamp(&message), "t");

    let encoded = encode_ledger_draft(&LedgerRowDraft {
        at: "t".into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: message.clone(),
        },
    })
    .unwrap();
    assert_eq!(
        json::parse(&encoded.payload_json).unwrap()["value"]["type"],
        "assistant-progress"
    );
    let reloaded = decode_ledger_row(&StoredLedgerRow {
        view_id: "synthetic-view".into(),
        ordinal: Number(1.0),
        kind: "provider-row".into(),
        at: "t".into(),
        client_message_id: None,
        payload_json: encoded.payload_json,
    })
    .unwrap();
    assert_eq!(reloaded.data, row.data);

    let input = user_row(1, "Synthetic prompt");
    let collision = reload_row(
        2,
        json!({"type":"error", "timestamp":"t", "content":"Synthetic failure"}),
    );
    let preview = preview_messages(&PreviewEdges {
        head: vec![input.clone(), collision],
        first_omitted_head_ordinal: None,
        tail: vec![row.clone()],
    })
    .unwrap();
    assert!(
        matches!(&preview.last, ChatMessage::AssistantProgress(note) if note.content == progress.content)
    );

    let mut with_meta = row.clone();
    with_meta.provider_meta = Some(Opaque::from_value(json!({"uuid": "synthetic-uuid"})));
    let drafts = frozen_conversation_drafts(
        &[input, with_meta.clone()],
        &transcript_view_id("synthetic-target-view").unwrap(),
    );
    assert_eq!(drafts.len(), 2);
    assert_eq!(
        drafts[1].data,
        LedgerRowData::ProviderRow {
            message: message.clone()
        }
    );
    assert!(drafts[1].provider_meta.is_none());
    let mut native =
        FrozenConversationDrafts::new(transcript_view_id("synthetic-native-target-view").unwrap());
    native.push_native(&with_meta);
    assert_eq!(
        native.into_drafts()[0].provider_meta,
        with_meta.provider_meta
    );
}
