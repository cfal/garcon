use std::{collections::HashSet, future::ready, rc::Rc};

use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_types::{ChatMessage, parse_chat_message},
};
use garcon_interface::producer::AgentEstablishedSession;
use garcon_ledger::{
    codec::decode_ledger_row,
    contracts::{
        LedgerAgentSwitchDetail, LedgerNoticeDetail, LedgerPermissionLifecycle,
        LedgerPermissionTool, LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome,
        transcript_view_id,
    },
    export_fold::fold_rows_for_export,
    input_submission::input_detail,
    presentation::{ledger_rows_to_messages, ledger_rows_to_transcript_messages},
    projection::{frozen_conversation_drafts, preview_messages},
    service::TranscriptLedgerService,
    store::TranscriptLedgerStore,
};
use serde_json::{Value, json};

use super::bulk_views::{initialize, store};

const CHAT: &str = "fold-matrix-chat";
const VIEW: &str = "fold-matrix-view";
const AT: &str = "2030-01-01T00:00:00.000Z";
const REPEATED: &str = "Synthetic repeated payload";
const LATE: &str = "Synthetic late provider output";
const QUARANTINE: &str = "Synthetic quarantine notice";

fn message(kind: &str, content: &str) -> ChatMessage {
    parse_chat_message(&json!({"type":kind, "timestamp":AT, "content":content}))
        .unwrap()
        .unwrap()
}

fn seed(root: &std::path::Path) -> Rc<TranscriptLedgerStore> {
    use LedgerPermissionLifecycle::{Cancelled, Expired, Requested, Resolved};
    use LedgerRowData::*;

    let store = store(root);
    let user = |id: &str| {
        let ChatMessage::User(message) = message("user-message", REPEATED) else {
            panic!("Expected a user message");
        };
        UserInput {
            detail: input_detail(message, vec![], Some(id.into()), false),
        }
    };
    let assistant = |content| ProviderRow {
        message: message("assistant-message", content),
    };
    let request =
        |id: &str| {
            let tool = parse_chat_message(&json!({
            "type":"bash-tool-use", "timestamp":AT, "toolId":format!("tool-{id}"), "command":"pwd",
        })).unwrap().unwrap();
            let ChatMessage::ToolUse(tool) = tool else {
                panic!("Expected a tool use")
            };
            PermissionRequested {
                lifecycle: Requested {
                    permission_occurrence_id: id.into(),
                    requested_tool: LedgerPermissionTool::ToolUse(Box::new(tool)),
                    options: vec![],
                    reason: None,
                },
            }
        };
    let drafts = [
        user("first-input"),
        assistant(REPEATED),
        Notice { message: "Synthetic ordinary notice".into(), detail: LedgerNoticeDetail::Other(json!({"title":"Synthetic title"}).into()) },
        Notice { message: QUARANTINE.into(), detail: LedgerNoticeDetail::Other(json!({
            "type":"carryover-migration-quarantine", "artifactId":"synthetic-artifact", "errorCode":"CARRYOVER_PARSE_FAILED"
        }).into()) },
        AgentSwitch { detail: LedgerAgentSwitchDetail {
            from_executor_id: None, to_executor_id: None, from_agent_id: "claude".into(), to_agent_id: "codex".into(),
            from_model: Some("source-model".into()), to_model: Some("target-model".into()),
        }},
        request("first-occurrence"),
        PermissionCancelled { lifecycle: Cancelled { permission_occurrence_id:"first-occurrence".into(), reason: Some("superseded".into()) } },
        request("second-occurrence"),
        PermissionResolved { lifecycle: Resolved { permission_occurrence_id:"second-occurrence".into(), decision: PermissionDecisionPayload {
            allow: true, always_allow: Some(false), response: None,
        }} },
        PermissionExpired { lifecycle: Expired { permission_occurrence_id:"third-occurrence".into() } },
        Session { detail: AgentEstablishedSession { agent_session_id: "synthetic-session".into(), native_session: None, native_seed_receipt: None } },
        RunEnded { outcome: RunOutcome::Finished, origin: RunOrigin::Provider, error: None },
        assistant(LATE),
        user("second-input"),
        assistant(REPEATED),
    ].map(|data| LedgerRowDraft {
        at: AT.into(),
        provider_meta: matches!(data, ProviderRow { .. }).then(|| json!({"providerOccurrence":"synthetic-private"}).into()),
        data,
    });
    initialize(&store, CHAT, VIEW, &drafts);
    store
}

fn conversation(messages: &[ChatMessage]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| match message {
            ChatMessage::User(message) => message.content.as_str(),
            ChatMessage::Assistant(message) => message.content.as_str(),
            other => panic!("Unexpected conversational message: {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn projects_every_row_kind_through_the_ledger_consumer_folds() {
    let root = tempfile::tempdir().unwrap();
    let store = seed(root.path());
    let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
    let rows = store.current_rows(CHAT).unwrap();
    let rendered = ledger_rows_to_transcript_messages(CHAT, &rows);
    let rendered_json = garcon_js::json::to_value(&rendered).unwrap();
    let addresses: Vec<_> = rendered_json
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["ordinal"].as_u64().unwrap(),
                entry["message"]["type"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        addresses,
        [
            (1, "user-message"),
            (2, "assistant-message"),
            (3, "transcript-notice"),
            (4, "transcript-notice"),
            (5, "agent-switch"),
            (6, "permission-request"),
            (7, "permission-cancelled"),
            (8, "permission-request"),
            (9, "permission-resolved"),
            (10, "permission-expired"),
            (13, "assistant-message"),
            (14, "user-message"),
            (15, "assistant-message"),
        ]
    );
    assert_eq!(rendered_json[2]["message"]["title"], "Synthetic title");
    assert_eq!(
        rendered_json[3]["message"]["detail"]["artifactId"],
        "synthetic-artifact"
    );

    let history = ledger
        .carryover_messages(CHAT, &HashSet::new(), None)
        .await
        .unwrap();
    assert_eq!(
        conversation(&history),
        [REPEATED, REPEATED, LATE, REPEATED, REPEATED]
    );
    let history = ledger
        .carryover_messages(CHAT, &HashSet::from([14]), None)
        .await
        .unwrap();
    assert_eq!(conversation(&history), [REPEATED, REPEATED, LATE, REPEATED]);

    let frozen = frozen_conversation_drafts(&rows);
    assert_eq!(
        frozen.iter().map(|draft| &draft.data).collect::<Vec<_>>(),
        [0, 1, 3, 4, 12, 13, 14].map(|index| &rows[index].data)
    );
    assert!(frozen.iter().all(|draft| draft.provider_meta.is_none()));

    let preview = preview_messages(
        &store
            .preview_edges(CHAT, &transcript_view_id(VIEW).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(preview.first, ChatMessage::User(message) if message.content == REPEATED));
    assert!(matches!(preview.last, ChatMessage::Assistant(message) if message.content == REPEATED));
    let watermark = store.high_watermark(CHAT).unwrap();
    assert_eq!(watermark.view_id.as_str(), VIEW);
    assert_eq!(watermark.ordinal, 15);
    let snapshot = store
        .with_stored_rows_through(CHAT, &watermark, |stored| ready(Ok(stored)), None)
        .await
        .unwrap();
    let decoded = snapshot
        .iter()
        .map(decode_ledger_row)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        ledger_rows_to_messages(CHAT, &decoded),
        rendered
            .into_iter()
            .map(|entry| entry.message)
            .collect::<Vec<_>>()
    );
}

#[test]
fn projects_every_durable_row_kind_through_the_user_export_fold() {
    let root = tempfile::tempdir().unwrap();
    let store = seed(root.path());
    let rows = store.current_rows(CHAT).unwrap();
    let entries = fold_rows_for_export(CHAT, &rows);
    let entries = garcon_js::json::to_value(&entries).unwrap();
    let visible: Vec<_> = entries
        .as_array()
        .unwrap()
        .iter()
        .map(|entry: &Value| {
            (
                entry["ordinal"].as_u64().unwrap(),
                entry["kind"].as_str().unwrap(),
                entry["category"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        visible,
        [
            (1, "message", "conversation"),
            (2, "message", "conversation"),
            (3, "message", "diagnostics"),
            (4, "message", "conversation"),
            (5, "message", "handoffs"),
            (6, "message", "permissions"),
            (7, "message", "permissions"),
            (8, "message", "permissions"),
            (9, "message", "permissions"),
            (10, "message", "permissions"),
            (12, "run-ended", "diagnostics"),
            (13, "message", "conversation"),
            (14, "message", "conversation"),
            (15, "message", "conversation"),
        ]
    );
    assert!(!entries.to_string().contains("providerOccurrence"));
}
