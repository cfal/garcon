use std::{path::Path, rc::Rc, time::Instant};

use crate::{
    connection_setup::LedgerSynchronous,
    contracts::{
        AppendChatRowRequest, AppendInputRequest, LedgerCliRowNoticeDetail, LedgerNoticeDetail,
        LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, RunOrigin, RunOutcome,
        TranscriptView, transcript_view_id,
    },
    directories::{LEGACY_LEDGER_FILENAME, V4_LEDGER_FILENAME},
    errors::{LedgerError, safe_fence_diagnostic},
    input_submission::input_detail,
    ledger_v4::LedgerV4BulkWriter,
    legacy_reader::LegacyLedgerReader,
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, LedgerKey, LedgerPin, LegacyLedgerUpgrade, LegacyUpgradeRefusal,
        TranscriptLedgerStore, TranscriptLedgerStoreOptions, WritablePinError,
    },
};
use futures::future::LocalBoxFuture;
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, UserMessage},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
    preambles::{PREAMBLE_COMBINED_MAX_LENGTH, PendingPreambleBoundary, Preamble},
};
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_js::json::from_slice;
use serde_json::{Value, json};

const AT: &str = "2026-11-28T09:00:00.000Z";

fn store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                create_view_id: Some(Rc::new(|| transcript_view_id("view-test").unwrap())),
                now: Some(Rc::new(|| Ok(AT.into()))),
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

async fn initialize(
    store: &Rc<TranscriptLedgerStore>,
    chat: &str,
    rows: &[LedgerRowDraft],
) -> (TranscriptView, LedgerPin) {
    let pin = store.pin_chat_for_test(chat).await.unwrap();
    let view = store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows,
            },
        )
        .unwrap();
    (view, pin)
}

fn assistant(text: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: text.into(),
                questions: None,
            }),
        },
    }
}

fn run_ended(outcome: RunOutcome) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome,
            origin: RunOrigin::Core,
            error: (outcome == RunOutcome::Failed).then(|| AgentRunFailureDetail {
                code: "SYNTHETIC_FAILURE".into(),
                message: Some("Synthetic failed run".into()),
            }),
        },
    }
}

pub(super) fn input(id: &str, content: &str) -> LedgerUserInputDetail {
    input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: content.into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        Vec::new(),
        Some(id.into()),
        false,
    )
}

pub(super) fn request<'a>(
    view: &'a TranscriptView,
    detail: &'a LedgerUserInputDetail,
) -> AppendInputRequest<'a> {
    AppendInputRequest {
        view_id: &view.view_id,
        at: AT,
        detail,
        excluded_ordinals: None,
        preamble_boundary: None,
        preambles: &[],
    }
}

#[tokio::test]
async fn preamble_expansion_and_combination_keep_their_original_fence_cause_names() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut names = Vec::new();
            for content in [
                "{{chat_id}}".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 16 + 1),
                "x".repeat(PREAMBLE_COMBINED_MAX_LENGTH / 2),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let store = store(temp.path());
                let chat_id = "1234567890123456";
                let (view, _view_pin) = initialize(&store, chat_id, &[]).await;
                let mut preamble: Preamble = serde_json::from_value(json!({
                    "id": "01234567-0123-4123-8123-012345678901",
                    "enabled": true, "title": "Synthetic", "content": content,
                    "scope": {"type": "global"}, "agentIds": [],
                    "tagFilter": {"mode": "any", "tags": []},
                    "createdAt": AT, "updatedAt": AT,
                }))
                .unwrap();
                let first = preamble.clone();
                preamble.id =
                    serde_json::from_value(json!("01234567-0123-4123-8123-012345678902")).unwrap();
                let error = store
                    .append_input_and_compose(
                        chat_id,
                        AppendInputRequest {
                            preamble_boundary: Some(&PendingPreambleBoundary::NewChat {
                                ownership_epoch: "synthetic-epoch".into(),
                            }),
                            preambles: &[first, preamble],
                            ..request(&view, &input("synthetic-input", "synthetic content"))
                        },
                    )
                    .unwrap_err();
                assert!(
                    store
                        .page(chat_id, &view.view_id, 10, None)
                        .unwrap()
                        .rows
                        .is_empty()
                );
                names.push(safe_fence_diagnostic(error.as_ref()).cause_name);
            }
            assert_eq!(names, ["TemplateExpansionTooLongError", "RangeError"]);
        })
        .await;
}

#[tokio::test]
async fn commits_atomic_batches_with_dense_view_local_ordinals() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let key = store.register_chat_key("ledger").unwrap();
            assert!(store.probe_existing_pinned(&key).await.unwrap().is_none());
            assert!(
                !temp.path().join("ledger").exists(),
                "the lookup must not create storage"
            );
            let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
            let part = store
                .append(
                    "ledger",
                    &view.view_id,
                    &[assistant("same"), assistant("same")],
                )
                .unwrap();
            assert_eq!(
                part.iter().map(|row| row.ordinal).collect::<Vec<_>>(),
                [1, 2]
            );
            let third = store
                .append("ledger", &view.view_id, &[assistant("later")])
                .unwrap();
            assert_eq!(third[0].ordinal, 3);
            let newest = store.page("ledger", &view.view_id, 2, None).unwrap();
            assert_eq!(newest.next_before, Some(2));
            assert_eq!(newest.rows, [part[1].clone(), third[0].clone()]);
            let oldest = store
                .page("ledger", &view.view_id, 2, newest.next_before)
                .unwrap();
            assert_eq!(oldest.next_before, None);
            assert_eq!(oldest.rows, [part[0].clone()]);
            let (other, _other_pin) = initialize(&store, "other", &[]).await;
            assert_eq!(
                store
                    .append("other", &other.view_id, &[assistant("other")])
                    .unwrap()[0]
                    .ordinal,
                1
            );
            assert_eq!(
                store
                    .append("ledger", &view.view_id, &[assistant("after LRU reopen")])
                    .unwrap()[0]
                    .ordinal,
                4
            );
            let watermark = store.high_watermark("ledger").unwrap();
            let key = store.capture_chat_key("ledger").unwrap();
            drop((_view_pin, _other_pin));
            let checkpoint = store
                .checkpoint_managed_for_handoff(&key, watermark)
                .await
                .unwrap();
            assert_eq!(checkpoint.ordinal, 4);
            assert_eq!(checkpoint.log_frames, checkpoint.checkpointed_frames);
        })
        .await;
}

#[tokio::test]
async fn preserves_a_write_fence_across_lru_eviction() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
            let draft = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::UserInput {
                    detail: input("submission", "first"),
                },
            };
            store
                .append("ledger", &view.view_id, std::slice::from_ref(&draft))
                .unwrap();
            let error = store
                .append("ledger", &view.view_id, &[assistant("rolled back"), draft])
                .unwrap_err();
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_CONSTRAINT_UNIQUE"
            );
            let key = store.capture_chat_key("ledger").unwrap();
            drop(_view_pin);
            store.evict_if_idle(&key).await.unwrap();
            let _view_pin = store.pin_chat_for_test("ledger").await.unwrap();
            assert_eq!(
                store
                    .page("ledger", &view.view_id, 10, None)
                    .unwrap()
                    .rows
                    .len(),
                1
            );
            assert!(matches!(
                store
                    .append("ledger", &view.view_id, &[assistant("must never append")])
                    .unwrap_err()
                    .downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            let watermark = store.high_watermark("ledger").unwrap();
            drop(_view_pin);
            assert!(
                store
                    .checkpoint_managed_for_handoff(&key, watermark)
                    .await
                    .is_err()
            );
        })
        .await;
}

#[tokio::test]
async fn deduplicates_a_committed_submission_without_redispatching_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
            let detail = input("submission", "first");
            let first = store
                .append_input_and_compose("ledger", request(&view, &detail))
                .unwrap();
            assert!(first.inserted);
            assert_eq!(first.prompt, std::slice::from_ref(&first.input));
            let retry = store
                .append_input_and_compose("ledger", request(&view, &detail))
                .unwrap();
            assert_eq!(retry.input, first.input);
            assert!(!retry.inserted);
            assert!(retry.prompt.is_empty());
            assert!(retry.committed_rows.is_empty());
            let other = input("submission", "changed");
            let error = store
                .append_input_and_compose("ledger", request(&view, &other))
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref::<LedgerError>(),
                Some(LedgerError::SubmissionConflict { .. })
            ));
            let second = store
                .append_input_and_compose("ledger", request(&view, &input("second", "second")))
                .unwrap();
            assert_eq!(second.input.ordinal, 2);
            assert_eq!(second.prompt, [first.input, second.input.clone()]);
        })
        .await;
}

#[tokio::test]
async fn qualifies_submission_retries_by_canonical_attachment_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let temp = tempfile::tempdir().unwrap();
    let initial = store(temp.path());
    let (view, _view_pin) = initialize(&initial, "ledger", &[]).await;
    let mut detail = input("message-one", "same text");
    detail.attachments = garcon_js::json::from_str(
        r#"[{"kind":"image","data":"data:image/png;base64,YQ==","name":"diagram.png","mimeType":"image/png"}]"#,
    )
    .unwrap();
    let committed = initial
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert!(committed.inserted);
    drop(_view_pin);
    initial.close_for_test().await.unwrap();

    let reopened = store(temp.path());
    let _pin = reopened.pin_chat_for_test("ledger").await.unwrap();
    detail.attachments = garcon_js::json::from_str(
        r#"[{"mimeType":"image/png","name":"diagram.png","data":"data:image/png;base64,YQ==","kind":"image"}]"#,
    )
    .unwrap();
    let retry = reopened
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap();
    assert_eq!(retry.input, committed.input);
    assert!(!retry.inserted);
    assert!(retry.prompt.is_empty());
    assert!(retry.committed_rows.is_empty());

    detail.attachments[0].data = "data:image/png;base64,Yg==".into();
    let rejected = reopened
        .append_input_and_compose("ledger", request(&view, &detail))
        .unwrap_err();
    assert!(matches!(
        rejected.downcast_ref::<LedgerError>(),
        Some(LedgerError::SubmissionConflict { client_message_id }) if client_message_id == "message-one"
    ));
    let stored = reopened.page("ledger", &view.view_id, 10, None).unwrap();
    assert_eq!(stored.rows, [committed.input]);
})
        .await;
}

#[tokio::test]
async fn tlv5_chat_row_02_appends_and_deduplicates_chat_rows_without_fencing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let ledger = store(temp.path());
            let (view, _view_pin) = initialize(&ledger, "ledger", &[]).await;
            let original = LedgerCliRowNoticeDetail {
                client_message_id: "chat-row-1".into(),
                presentation: json!({"style": "notice"}).into(),
                format: CliRowFormat::Plain,
                disclosure: CliBodyDisclosure::Expanded,
                title: Some("Deployment".into()),
            };
            let message = "  notice content\n";
            let submit = |at: &str, message: &str, detail: &LedgerCliRowNoticeDetail| {
                ledger.append_chat_row(
                    "ledger",
                    AppendChatRowRequest {
                        view_id: &view.view_id,
                        at,
                        message,
                        detail,
                    },
                )
            };
            let first = submit(
                AT,
                message,
                &LedgerCliRowNoticeDetail {
                    title: Some("  Deployment  ".into()),
                    ..original.clone()
                },
            )
            .unwrap();
            assert!(first.inserted);
            assert_eq!((first.row.ordinal, first.row.at.as_str()), (1, AT));
            assert!(matches!(&first.row.data, LedgerRowData::Notice {
        message: stored, detail: LedgerNoticeDetail::CliRow(detail),
    } if stored == message && detail == &original));
            let retry = submit("2026-11-28T09:00:01.000Z", message, &original).unwrap();
            assert!(!retry.inserted);
            assert_eq!(retry.row, first.row);

            let differences = [
                LedgerCliRowNoticeDetail {
                    title: Some("Different title".into()),
                    ..original.clone()
                },
                LedgerCliRowNoticeDetail {
                    format: CliRowFormat::Markdown,
                    ..original.clone()
                },
                LedgerCliRowNoticeDetail {
                    disclosure: CliBodyDisclosure::Collapsed,
                    ..original.clone()
                },
                LedgerCliRowNoticeDetail {
                    presentation: json!({"style": "custom", "customStyle": {
                        "lightAccent": "#7c3aed", "darkAccent": "#c4b5fd",
                    }})
                    .into(),
                    ..original.clone()
                },
            ];
            for error in differences
                .iter()
                .map(|detail| submit(AT, message, detail).unwrap_err())
                .chain([
                    submit(AT, "changed", &original).unwrap_err(),
                    ledger
                        .append_input_and_compose(
                            "ledger",
                            request(&view, &input("chat-row-1", "user collision")),
                        )
                        .unwrap_err(),
                ])
            {
                assert!(matches!(error.downcast_ref::<LedgerError>(), Some(
            LedgerError::SubmissionConflict { client_message_id }
        ) if client_message_id == "chat-row-1"));
            }
            let second = submit(
                AT,
                message,
                &LedgerCliRowNoticeDetail {
                    client_message_id: "chat-row-2".into(),
                    presentation: json!({"style": "info"}).into(),
                    title: None,
                    ..original
                },
            )
            .unwrap();
            assert!(second.inserted);
            assert_eq!(second.row.ordinal, 2);
            drop(_view_pin);
            ledger.close_for_test().await.unwrap();
            let reopened = store(temp.path());
            let _pin = reopened.pin_chat_for_test("ledger").await.unwrap();
            assert_eq!(
                reopened.current_rows("ledger").unwrap(),
                [first.row, second.row]
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_chat_row_collision_with_an_existing_user_input_without_fencing() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
    let committed = store
        .append_input_and_compose(
            "ledger",
            request(&view, &input("message-one", "user input")),
        )
        .unwrap();
    let rejected = store
        .append_chat_row(
            "ledger",
            AppendChatRowRequest {
                view_id: &view.view_id,
                at: AT,
                message: "error content",
                detail: &LedgerCliRowNoticeDetail {
                    client_message_id: "message-one".into(),
                    presentation: json!({"style": "error"}).into(),
                    format: CliRowFormat::Plain,
                    disclosure: CliBodyDisclosure::Expanded,
                    title: None,
                },
            },
        )
        .unwrap_err();
    assert!(matches!(
        rejected.downcast_ref::<LedgerError>(),
        Some(LedgerError::SubmissionConflict { client_message_id }) if client_message_id == "message-one"
    ));
    let next = store
        .append("ledger", &view.view_id, &[assistant("still healthy")])
        .unwrap();
    assert_eq!(next[0].ordinal, 2);
    let stored = store.page("ledger", &view.view_id, 10, None).unwrap();
    assert_eq!(stored.rows, [committed.input, next[0].clone()]);
})
        .await;
}

#[tokio::test]
async fn composes_unanswered_inputs_through_interruptions_and_stops_at_provider_engagement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
            let first = store
                .append_input_and_compose("ledger", request(&view, &input("a", "A")))
                .unwrap();
            store
                .append(
                    "ledger",
                    &view.view_id,
                    &[run_ended(RunOutcome::Interrupted)],
                )
                .unwrap();
            let second = store
                .append_input_and_compose("ledger", request(&view, &input("b", "B")))
                .unwrap();
            assert_eq!(second.prompt, [first.input, second.input.clone()]);

            store
                .append("ledger", &view.view_id, &[assistant("answer")])
                .unwrap();
            let third = store
                .append_input_and_compose("ledger", request(&view, &input("c", "C")))
                .unwrap();
            assert_eq!(third.prompt, std::slice::from_ref(&third.input));

            let mut steer = input("steer", "steer");
            steer.steer = true;
            let steered = store
                .append_input_and_compose("ledger", request(&view, &steer))
                .unwrap();
            assert_eq!(steered.prompt, std::slice::from_ref(&steered.input));
        })
        .await;
}

async fn assert_resend_stops_at(outcome: RunOutcome) {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (view, _view_pin) = initialize(&store, "ledger", &[]).await;
    let first = store
        .append_input_and_compose("ledger", request(&view, &input("a", "A")))
        .unwrap();
    assert_eq!(store.resend_candidates("ledger").unwrap(), [first.input]);
    store
        .append("ledger", &view.view_id, &[run_ended(outcome)])
        .unwrap();
    assert!(store.resend_candidates("ledger").unwrap().is_empty());
    let next = store
        .append_input_and_compose("ledger", request(&view, &input("b", "B")))
        .unwrap();
    assert_eq!(next.prompt, std::slice::from_ref(&next.input));
}

#[tokio::test]
async fn stops_the_resend_scan_at_a_finished_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            assert_resend_stops_at(RunOutcome::Finished).await;
        })
        .await;
}

#[tokio::test]
async fn stops_the_resend_scan_at_a_failed_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            assert_resend_stops_at(RunOutcome::Failed).await;
        })
        .await;
}

#[tokio::test]
async fn collects_a_prior_steer_in_the_next_turn_after_sending_it_alone() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let (view, _view_pin) =
                initialize(&store, "ledger", &[assistant("earlier answer")]).await;
            let mut detail = input("steer", "steer");
            detail.steer = true;
            let steer = store
                .append_input_and_compose("ledger", request(&view, &detail))
                .unwrap();
            assert_eq!(steer.prompt, std::slice::from_ref(&steer.input));
            let next = store
                .append_input_and_compose("ledger", request(&view, &input("next", "next")))
                .unwrap();
            assert_eq!(next.prompt, [steer.input, next.input.clone()]);
        })
        .await;
}

#[tokio::test]
async fn in_flight_provider_output_after_a_steer_stops_the_next_resend_scan() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let (view, _view_pin) =
                initialize(&store, "ledger", &[assistant("earlier answer")]).await;
            let mut detail = input("steer", "steer");
            detail.steer = true;
            let steer = store
                .append_input_and_compose("ledger", request(&view, &detail))
                .unwrap();
            assert_eq!(store.resend_candidates("ledger").unwrap(), [steer.input]);
            store
                .append("ledger", &view.view_id, &[assistant("in-flight output")])
                .unwrap();
            assert!(store.resend_candidates("ledger").unwrap().is_empty());
            let next = store
                .append_input_and_compose("ledger", request(&view, &input("next", "next")))
                .unwrap();
            assert_eq!(next.prompt, std::slice::from_ref(&next.input));
        })
        .await;
}

#[tokio::test]
async fn a_bun_created_legacy_ledger_stays_read_only_until_an_upgrade_rewrites_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("synthetic-chat");
            std::fs::create_dir(&dir).unwrap();
            let legacy = dir.join(LEGACY_LEDGER_FILENAME);
            let db = rusqlite::Connection::open(&legacy).unwrap();
            db.execute_batch(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/permission-rows-v3.sql"
            )))
            .unwrap();
            db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
            db.close().unwrap();
            let legacy_bytes = std::fs::read(&legacy).unwrap();
            let before: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codec_store_oracle-write.json"
            )))
            .unwrap();
            let rust = store(temp.path());
            let key = rust.register_chat_key("synthetic-chat").unwrap();
            let pin = rust.probe_existing_pinned(&key).await.unwrap().unwrap();
            let view = rust.current_view("synthetic-chat").unwrap().unwrap();
            let page = rust
                .page("synthetic-chat", &view.view_id, 10, None)
                .unwrap();
            assert_eq!(
                from_slice::<Value>(&serde_json::to_vec(&page.rows).unwrap()).unwrap(),
                before
            );
            let refused = rust
                .append("synthetic-chat", &view.view_id, &[assistant("Rust append")])
                .unwrap_err();
            assert!(matches!(
                refused.downcast_ref::<LedgerError>(),
                Some(LedgerError::LegacyLedgerReadOnly { .. })
            ));
            assert_eq!(
                rust.current_view("synthetic-chat").unwrap(),
                Some(view.clone())
            );
            drop(pin);
            let Err(WritablePinError::LegacyUpgrade(refused)) = rust.ensure_open_pinned(&key).await
            else {
                panic!("a legacy ledger without an upgrade must refuse a writer as unupgraded");
            };
            assert_eq!(
                refused,
                LegacyUpgradeRefusal::Permanent {
                    chat_id: "synthetic-chat".into()
                }
            );
            assert!(!dir.join(V4_LEDGER_FILENAME).exists());
            rust.close_for_test().await.unwrap();
            assert_eq!(std::fs::read(&legacy).unwrap(), legacy_bytes);

            let rust = store(temp.path());
            rust.install_legacy_upgrade(Rc::new(RewriteAsV4));
            let key = rust.register_chat_key("synthetic-chat").unwrap();
            let pin = rust.ensure_open_pinned(&key).await.unwrap();
            assert!(dir.join(V4_LEDGER_FILENAME).is_file());
            assert!(!legacy.exists());
            let page = rust
                .page("synthetic-chat", &view.view_id, 10, None)
                .unwrap();
            assert_eq!(
                from_slice::<Value>(&serde_json::to_vec(&page.rows).unwrap()).unwrap(),
                before
            );
            let added = rust
                .append("synthetic-chat", &view.view_id, &[assistant("Rust append")])
                .unwrap();
            assert_eq!(added[0].ordinal, 4);
            drop(pin);
            rust.close_for_test().await.unwrap();
            let reopened = store(temp.path());
            let _pin = reopened.pin_chat_for_test("synthetic-chat").await.unwrap();
            let page = reopened
                .page("synthetic-chat", &view.view_id, 10, None)
                .unwrap();
            let expected: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codec-store-append.json"
            )))
            .unwrap();
            assert_eq!(
                from_slice::<Value>(&serde_json::to_vec(&page.rows).unwrap()).unwrap(),
                expected
            );
        })
        .await;
}

struct RewriteAsV4;

impl LegacyLedgerUpgrade for RewriteAsV4 {
    fn upgrade<'a>(
        &'a self,
        store: &'a Rc<TranscriptLedgerStore>,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<(), LegacyUpgradeRefusal>> {
        Box::pin(async move {
            rewrite_as_v4(store, key)
                .await
                .expect("the synthetic legacy ledger rewrites as v4");
            Ok(())
        })
    }
}

async fn rewrite_as_v4(store: &Rc<TranscriptLedgerStore>, key: &LedgerKey) -> LedgerResult<()> {
    store.close_managed_chat(key).await?;
    let directory = store.ledger_directory_for_test(key.chat_id());
    let legacy = directory.join(LEGACY_LEDGER_FILENAME);
    let mut reader = LegacyLedgerReader::open(&legacy)?.unwrap();
    let target = directory.join("ledger-v4.sqlite.tmp");
    let mut writer = LedgerV4BulkWriter::create(&target, LedgerSynchronous::Normal)?;
    writer.begin_view(reader.view())?;
    while let Some(rows) = reader.next_page()? {
        writer.append(&rows)?;
    }
    assert_eq!(writer.last_ordinal(), reader.last_ordinal());
    reader.close()?;
    writer.finish()?;
    std::fs::rename(&target, directory.join(V4_LEDGER_FILENAME))?;
    std::fs::remove_file(&legacy)?;
    Ok(())
}

#[tokio::test]
async fn append_and_compose_scans_past_a_long_transparent_suffix_in_one_call() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let store = store(temp.path());
            let notice = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Synthetic notice".into(),
                    detail: LedgerNoticeDetail::Other(
                        serde_json::json!({ "type": "chat-id-request" }).into(),
                    ),
                },
            };
            let drafts = vec![notice; 20_000];
            let (view, _view_pin) = initialize(&store, "ledger", &drafts).await;
            store.current_view("ledger").unwrap();
            let detail = input("next", "next input");
            let started = Instant::now();
            let result = store
                .append_input_and_compose("ledger", request(&view, &detail))
                .unwrap();
            eprintln!(
                "Rust append-and-compose with 20,000 transparent rows: {:.2} ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
            assert_eq!(result.input.ordinal, 20_001);
            assert_eq!(result.prompt, std::slice::from_ref(&result.input));
            drop(_view_pin);
            store.close_for_test().await.unwrap();
            let expected: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/store_append_oracle.json"
            )))
            .unwrap();
            assert_eq!(
                from_slice::<Value>(&serde_json::to_vec(&result).unwrap()).unwrap(),
                expected
            );
        })
        .await;
}
