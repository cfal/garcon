use std::{collections::HashSet, future::ready, rc::Rc};

use crate::{
    codec::decode_ledger_row,
    contracts::{
        AppendChatRowRequest, LedgerAgentSwitchDetail, LedgerCliRowNoticeDetail,
        LedgerNoticeDetail, LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRowData,
        LedgerRowDraft, RunOrigin, RunOutcome, transcript_view_id,
    },
    export_fold::fold_rows_for_export,
    input_submission::input_detail,
    presentation::{ledger_rows_to_messages, ledger_rows_to_transcript_messages},
    projection::{frozen_conversation_drafts, preview_messages},
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    store::{LedgerPin, TranscriptLedgerStore},
};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_types::{ChatMessage, parse_chat_message},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::producer::AgentEstablishedSession;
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

fn user_input(at: &str, id: &str, content: &str, steer: bool) -> LedgerRowDraft {
    let ChatMessage::User(message) = message("user-message", content) else {
        panic!("Expected a user message");
    };
    LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: input_detail(message, vec![], Some(id.into()), steer),
        },
    }
}

fn notice(at: &str, text: &str, detail: Value) -> LedgerRowDraft {
    LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: text.into(),
            detail: LedgerNoticeDetail::Other(detail.into()),
        },
    }
}

async fn seed(root: &std::path::Path) -> (Rc<TranscriptLedgerStore>, LedgerPin) {
    use LedgerPermissionLifecycle::{Cancelled, Expired, Requested, Resolved};
    use LedgerRowData::*;

    let store = store(root);
    let user = |id: &str| user_input(AT, id, REPEATED, false).data;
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
    let pin = initialize(&store, CHAT, VIEW, &drafts).await;
    (store, pin)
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
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let (store, _pin) = seed(root.path()).await;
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

    let frozen = frozen_conversation_drafts(&rows, &transcript_view_id(VIEW).unwrap());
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
})
        .await;
}

#[tokio::test]
async fn projects_every_durable_row_kind_through_the_user_export_fold() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, _pin) = seed(root.path()).await;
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
        })
        .await;
}

#[tokio::test]
async fn keeps_discovery_notices_out_of_conversational_folds() {
    tokio::task::LocalSet::new().run_until(async {
    const NATIVE_AT: &str = "2030-01-01T00:00:01.000Z";
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
    let view = transcript_view_id(VIEW).unwrap();
    let first = "Synthetic discovery request";
    let second = "Synthetic input from an earlier client clock";
    let provider = "Synthetic reply before the discovery request";
    let _pin = initialize(&store, CHAT, VIEW, &[
        user_input(AT, "first-input", first, false),
        LedgerRowDraft { at: NATIVE_AT.into(), provider_meta: None, data: LedgerRowData::ProviderRow {
            message: parse_chat_message(&json!({"type":"assistant-message", "timestamp":NATIVE_AT, "content":provider})).unwrap().unwrap(),
        }},
    ]).await;
    let watermark = || {
        let mark = store
            .native_activity_state(CHAT)
            .unwrap()
            .provider_watermark
            .unwrap();
        assert_eq!(mark.at, NATIVE_AT);
        mark.ordinal
    };
    assert_eq!(watermark(), 2);
    store
        .append(
            CHAT,
            &view,
            &[notice(
                NATIVE_AT,
                "Synthetic private request marker",
                json!({"type":"chat-id-request"}),
            )],
        )
        .unwrap();
    assert_eq!(watermark(), 3);
    store
        .append(CHAT, &view, &[user_input(AT, "second-input", second, true)])
        .unwrap();
    assert_eq!(watermark(), 3);
    let disclosure = ledger
        .append_notice(
            CHAT,
            &view,
            TranscriptNoticeInput {
                title: Some("Chat ID auto-discovery"),
                content: "Synthetic public disclosure",
                detail: Some(&TranscriptNoticeDetail::ChatIdDisclosure),
                at: Some(AT),
            },
        )
        .unwrap();
    assert_eq!(disclosure.at, NATIVE_AT);
    store.append(CHAT, &view, &[notice(NATIVE_AT, "Synthetic discovery failure", json!({
        "type":"chat-id-discovery-failure", "reason":"delivery-failed", "title":"Chat ID auto-discovery",
    }))]).unwrap();
    assert_eq!(watermark(), 5);

    let rows = store.current_rows(CHAT).unwrap();
    let rendered = ledger_rows_to_transcript_messages(CHAT, &rows);
    assert_eq!(
        rendered
            .iter()
            .map(|entry| entry.ordinal.0 as u64)
            .collect::<Vec<_>>(),
        [1, 2, 4, 5, 6]
    );
    assert!(matches!(&rendered[3].message, ChatMessage::Notice(message)
        if message.detail == Some(TranscriptNoticeDetail::ChatIdDisclosure)));
    assert_eq!(
        conversation(
            &ledger
                .carryover_messages(CHAT, &HashSet::new(), None)
                .await
                .unwrap()
        ),
        [first, provider, second]
    );
    assert_eq!(store.resend_candidates(CHAT).unwrap(), rows[3..4]);
    assert_eq!(
        frozen_conversation_drafts(&rows, &transcript_view_id(VIEW).unwrap())
            .into_iter()
            .map(|row| row.data)
            .collect::<Vec<_>>(),
        [0, 1, 3].map(|index| rows[index].data.clone())
    );
    let export = garcon_js::json::to_value(&fold_rows_for_export(CHAT, &rows)).unwrap();
    assert_eq!(
        export
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| (
                entry["ordinal"].as_u64().unwrap(),
                entry["category"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            (1, "conversation"),
            (2, "conversation"),
            (4, "conversation"),
            (5, "diagnostics"),
            (6, "diagnostics")
        ]
    );
    }).await;
}

#[tokio::test]
async fn keeps_inter_agent_evidence_private_and_run_receipts_presentation_only() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
    let _pin = initialize(
        &store,
        CHAT,
        VIEW,
        &[
            notice(
                AT,
                "Synthetic request",
                json!({"type":"inter-agent-send-request", "recipients":["1111111111111112"],
            "hideSender":false, "body":"Synthetic private dispatch evidence"}),
            ),
            notice(
                AT,
                "Synthetic outcome",
                json!({"type":"inter-agent-message-outcome", "results":[{"chatId":"1111111111111112", "status":"delivered"}]}),
            ),
            notice(
                AT,
                "Synthetic receipt",
                json!({"type":"inter-agent-message-received", "fromChatId":null, "fromRunId":"1111111111111112"}),
            ),
        ],
    ).await;
    let rows = store.current_rows(CHAT).unwrap();
    assert_eq!(rows.len(), 3);
    let rendered =
        garcon_js::json::to_value(&ledger_rows_to_transcript_messages(CHAT, &rows)).unwrap();
    assert_eq!(rendered.as_array().unwrap().len(), 2);
    assert_eq!(rendered[0]["ordinal"], 2);
    assert_eq!(
        rendered[0]["message"]["detail"]["type"],
        "inter-agent-message-outcome"
    );
    assert_eq!(rendered[1]["ordinal"], 3);
    assert_eq!(
        rendered[1]["message"]["detail"]["type"],
        "inter-agent-message-received"
    );
    assert!(
        ledger
            .carryover_messages(CHAT, &HashSet::new(), None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.resend_candidates(CHAT).unwrap().is_empty());
    assert!(frozen_conversation_drafts(&rows, &transcript_view_id(VIEW).unwrap()).is_empty());
    let export = garcon_js::json::to_value(&fold_rows_for_export(CHAT, &rows)).unwrap();
    assert_eq!(export.as_array().unwrap().len(), 2);
    for (index, entry) in export.as_array().unwrap().iter().enumerate() {
        assert_eq!(entry["ordinal"], index + 2);
        assert_eq!(entry["category"], "diagnostics");
    }
    assert!(
        !export
            .to_string()
            .contains("Synthetic private dispatch evidence")
    );
})
        .await;
}

#[tokio::test]
async fn keeps_all_cli_row_styles_and_provider_errors_out_of_conversational_folds() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
    let pending = "Synthetic pending input";
    let view = transcript_view_id(VIEW).unwrap();
    let _pin = initialize(
        &store,
        CHAT,
        VIEW,
        &[user_input(AT, "pending", pending, false)],
    ).await;
    for (style, presentation, format, title) in [
        (
            "info",
            json!({"style":"info"}),
            CliRowFormat::Plain,
            "Synthetic info",
        ),
        (
            "notice",
            json!({"style":"notice"}),
            CliRowFormat::Markdown,
            "Synthetic notice",
        ),
        (
            "error",
            json!({"style":"error"}),
            CliRowFormat::Plain,
            "Synthetic failure",
        ),
        (
            "custom",
            json!({"style":"custom", "customStyle":{"lightAccent":"#123456", "darkAccent":"#abcdef"}}),
            CliRowFormat::Markdown,
            "Synthetic custom",
        ),
    ] {
        assert!(
            store
                .append_chat_row(
                    CHAT,
                    AppendChatRowRequest {
                        view_id: &view,
                        at: AT,
                        message: style,
                        detail: &LedgerCliRowNoticeDetail {
                            client_message_id: format!("synthetic-{style}"),
                            presentation: presentation.into(),
                            format,
                            disclosure: CliBodyDisclosure::Expanded,
                            title: Some(title.into()),
                        },
                    }
                )
                .unwrap()
                .inserted
        );
    }
    store
        .append(
            CHAT,
            &view,
            &[LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: message("error", "Synthetic provider error"),
                },
            }],
        )
        .unwrap();
    let rows = store.current_rows(CHAT).unwrap();
    assert_eq!(
        store
            .native_activity_state(CHAT)
            .unwrap()
            .provider_watermark
            .unwrap()
            .ordinal,
        6
    );
    let rendered =
        garcon_js::json::to_value(&ledger_rows_to_transcript_messages(CHAT, &rows)).unwrap();
    assert_eq!(
        rendered
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| (
                entry["ordinal"].as_u64().unwrap(),
                entry["message"]["type"].as_str().unwrap(),
                entry["message"]["content"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            (1, "user-message", pending),
            (2, "cli-row", "info"),
            (3, "cli-row", "notice"),
            (4, "cli-row", "error"),
            (5, "cli-row", "custom"),
            (6, "error", "Synthetic provider error")
        ]
    );
    assert_eq!(
        rendered[4]["message"]["presentation"],
        json!({
            "style":"custom", "customStyle":{"lightAccent":"#123456", "darkAccent":"#abcdef"},
        })
    );
    assert_eq!(
        conversation(
            &ledger
                .carryover_messages(CHAT, &HashSet::new(), None)
                .await
                .unwrap()
        ),
        [pending]
    );
    assert_eq!(store.resend_candidates(CHAT).unwrap(), rows[..1]);
    assert_eq!(
        frozen_conversation_drafts(&rows, &transcript_view_id(VIEW).unwrap())
            .into_iter()
            .map(|row| row.data)
            .collect::<Vec<_>>(),
        [rows[0].data.clone()]
    );
    let preview = preview_messages(&store.preview_edges(CHAT, &view).unwrap()).unwrap();
    assert_eq!(
        conversation(&[preview.first, preview.last]),
        [pending, pending]
    );
})
        .await;
}
