use std::{collections::HashSet, path::Path, process::Command, rc::Rc};

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, ErrorMessage, UserMessage},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_js::{clock::ManualClock, date_parse::date_parse, json};
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    service::{
        TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
        TranscriptLedgerServiceOptions, TranscriptNoticeInput,
    },
    store::{
        InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions,
        TranscriptReadSignal,
    },
};
use serde_json::{Value, json};
use tokio::{sync::mpsc, task::LocalSet};
use tokio_util::sync::CancellationToken;

const AT: &str = "2026-11-28T09:00:00.000Z";
const CHAT: &str = "synthetic-chat";

fn original(root: &Path, mode: &str) -> Value {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/carryover-service-oracle.ts"
        ))
        .arg(mode)
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    json::from_slice(&output.stdout).unwrap()
}

async fn native(root: &Path, write: bool) -> Value {
    let view = transcript_view_id("carryover-view").unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                now: Some(Rc::new(|| Ok(AT.into()))),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let service = TranscriptLedgerService::new(
        store.clone(),
        TranscriptLedgerServiceOptions {
            clock: Some(Rc::new(ManualClock::new(date_parse(AT).unwrap()))),
            ..Default::default()
        },
    );
    if write {
        let draft = |data| LedgerRowDraft {
            at: AT.into(),
            provider_meta: None,
            data,
        };
        let rows = [
            draft(LedgerRowData::ProviderRow {
                message: ChatMessage::User(UserMessage {
                    timestamp: AT.into(),
                    content: "Excluded prompt".into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                }),
            }),
            draft(LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: AT.into(),
                    content: "Previous response".into(),
                    questions: None,
                }),
            }),
            draft(LedgerRowData::ProviderRow {
                message: ChatMessage::Error(ErrorMessage {
                    timestamp: AT.into(),
                    content: "Not carried".into(),
                }),
            }),
            draft(LedgerRowData::Notice {
                message: "Output lost".into(),
                detail: LedgerNoticeDetail::Other(json!({"type":"publication-gap"}).into()),
            }),
        ];
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(view.clone()),
                    content_start_ordinal: 1,
                    rows: &rows,
                },
            )
            .unwrap();
    }
    let (send, mut receive) = mpsc::unbounded_channel();
    let _unsubscribe = service.subscribe(Rc::new(move |event| {
        if let TranscriptCommitEvent::Rows { rows, .. } = &*event {
            for row in rows {
                send.send(row.ordinal).unwrap();
            }
        }
        TranscriptCommitWork::Complete(Ok(()))
    }));
    let append = async |title| {
        service
            .append_carryover_notice(
                CHAT,
                &view,
                TranscriptNoticeInput {
                    title: Some(title),
                    content: "Summary\0text",
                    detail: Some(&TranscriptNoticeDetail::HandoffSummary),
                    at: None,
                },
            )
            .await
            .unwrap()
            .ordinal
    };
    let mut ordinals = Vec::new();
    if write {
        let first = append("  Handoff summary  ").await;
        let duplicate = append("Handoff summary").await;
        let changed = append("Other summary").await;
        store
            .advance_content_start(CHAT, &view, changed + 1)
            .unwrap();
        let next_binding = append("Handoff summary").await;
        assert_eq!(first, duplicate);
        assert_eq!(next_binding, changed + 1);
        ordinals.extend([first, duplicate, changed, next_binding]);
    }

    let excluded = HashSet::from([1, 4]);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        service
            .carryover_messages(CHAT, &excluded, Some(TranscriptReadSignal::new(&cancelled)))
            .await
            .unwrap_err()
            .is::<garcon_base::keyed_lock::LockAborted>()
    );
    let messages = service
        .carryover_messages(CHAT, &excluded, None)
        .await
        .unwrap();
    assert!(matches!(
        messages.as_slice(),
        [ChatMessage::Assistant(_), ChatMessage::Notice(_)]
    ));
    let mut commits = Vec::new();
    if write {
        for _ in 0..3 {
            commits.push(receive.recv().await.unwrap());
        }
    }
    assert!(receive.try_recv().is_err());
    let stored = store
        .with_stored_rows_through(
            CHAT,
            &store.high_watermark(CHAT).unwrap(),
            |rows| async { Ok(rows) },
            None,
        )
        .await
        .unwrap();
    service.close().unwrap();
    json!({"ordinals":ordinals, "commits":commits, "messages":messages, "stored":stored})
}

#[tokio::test]
async fn carryover_fold_and_notice_match_bun_on_both_writers() {
    LocalSet::new()
        .run_until(async {
            let bun_root = tempfile::tempdir().unwrap();
            let mut expected = original(bun_root.path(), "write");
            let rust_root = tempfile::tempdir().unwrap();
            let actual = native(rust_root.path(), true).await;
            assert_eq!(
                serde_json::to_vec(&actual).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );

            expected["ordinals"] = json!([]);
            expected["commits"] = json!([]);
            assert_eq!(native(bun_root.path(), false).await, expected);
            assert_eq!(original(rust_root.path(), "read"), expected);
        })
        .await;
}
