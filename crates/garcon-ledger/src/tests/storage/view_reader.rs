use std::{
    error::Error,
    future::{pending, ready},
    path::Path,
    rc::Rc,
};

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptView,
        transcript_view_id,
    },
    directories::LEGACY_LEDGER_FILENAME,
    errors::LedgerError,
    garcon_command_request::script_request_notice,
    ledger_v4::queries::TICKET_OUTCOME_LOOKUP_SQL,
    sqlite_operations::LedgerResult,
    store::{LedgerAdmissionError, StageViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::{
        TranscriptHistoryUnavailableError, TranscriptViewAdoption, TranscriptViewReader,
    },
};
use futures::{future::LocalBoxFuture, poll};
use garcon_base::errors::DiagnosticError;
use garcon_contract::{
    chat_view::ChatHistoryState,
    error_codes::ErrorCode,
    ticket_source_navigation::TicketSourceResolution,
    tickets::TicketSource,
    transcript_anchor_page::{TranscriptAnchorDirection, TranscriptAnchorRequest},
};
use garcon_interface::domain_error::as_domain_error;
use garcon_js::Number;
use rusqlite::Connection;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    bulk_views::{initialize, notice, store},
    legacy_fixture::{probe_pin, write_legacy_ledger},
};

const AT: &str = "2026-11-28T09:00:00.000Z";
const CHAT_ID: &str = "1795856400000000";
const VIEW: &str = "reader-view";

struct ExistingView(Rc<TranscriptLedgerStore>);

impl TranscriptViewAdoption for ExistingView {
    fn ensure<'a>(
        &'a self,
        key: &'a crate::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            if let Some(signal) = signal {
                signal.check()?;
            }
            let missing = || LedgerError::ViewNotInitialized {
                chat_id: key.chat_id().into(),
            };
            let pin = self
                .0
                .probe_existing_pinned(key)
                .await?
                .ok_or_else(missing)?;
            Ok(self
                .0
                .current_view_for_pin(key, &pin)?
                .ok_or_else(missing)?)
        })
    }
}

fn reader(store: &Rc<TranscriptLedgerStore>) -> TranscriptViewReader {
    TranscriptViewReader::new(store.clone(), Rc::new(ExistingView(store.clone())))
}

#[tokio::test]
async fn stored_snapshot_uses_the_advanced_content_boundary_after_eviction() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use crate::store::{LedgerAdmissionError, PinInstalledError};

            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    &root.path().to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key(CHAT_ID).unwrap();
            {
                let _pin = store.ensure_open_pinned(&key).await.unwrap();
                drop(initialize(&store, CHAT_ID, VIEW, &[notice("old"), notice("new")]).await);
                let view = transcript_view_id(VIEW).unwrap();
                store.advance_content_start(CHAT_ID, &view, 2).unwrap();
            }
            store.evict_if_idle(&key).await.unwrap();
            assert!(matches!(
                store.pin_installed(&key),
                Err(PinInstalledError::Admission(
                    LedgerAdmissionError::NotInstalled
                ))
            ));
            let mirrored = store.existing_current_view(CHAT_ID).unwrap().unwrap();
            assert_eq!(mirrored.view_id.as_str(), VIEW);
            assert_eq!(mirrored.content_start_ordinal, 2);

            let snapshot = reader(&store)
                .with_stored_snapshot(CHAT_ID, |snapshot| ready(Ok(snapshot)), None)
                .await
                .unwrap();
            assert_eq!(snapshot.transcript_view_id.as_str(), VIEW);
            assert_eq!(snapshot.content_start_ordinal, 2);
            assert_eq!(snapshot.last_ordinal, 2);
            store.evict_if_idle(&key).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn caught_up_replay_returns_an_empty_append_at_the_same_cursor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin =
                initialize(&store, CHAT_ID, VIEW, &[notice("first"), notice("second")]).await;
            let reader = reader(&store);
            let view = transcript_view_id(VIEW).unwrap();
            for (cursor, watermark) in [(1.0, Some(Number(1.0))), (2.0, None)] {
                let result = reader
                    .replay(CHAT_ID, &view, Number(cursor), watermark, None)
                    .await
                    .unwrap();
                assert_eq!(result.append.transcript_view_id, VIEW);
                assert_eq!(result.append.first_ordinal, Number(cursor + 1.0));
                assert_eq!(result.append.last_ordinal, Number(cursor));
                assert!(result.append.messages.is_empty());
                assert_eq!(result.next_after_ordinal, Number(cursor));
                assert_eq!(result.through_ordinal, Number(cursor));
                assert!(!result.has_more);
            }
        })
        .await;
}

#[tokio::test]
async fn replay_rejects_a_missing_page_below_the_committed_watermark() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin =
                initialize(&store, CHAT_ID, VIEW, &[notice("first"), notice("second")]).await;
            let view = transcript_view_id(VIEW).unwrap();
            let db = Connection::open(root.path().join(CHAT_ID).join("ledger-v4.sqlite")).unwrap();
            assert_eq!(
                db.execute(
                    "DELETE FROM transcript_rows
                     WHERE id = (SELECT (view_seq << 32) | 2 FROM transcript_views WHERE view_id = ?)",
                    [VIEW],
                )
                .unwrap(),
                1,
            );
            assert_eq!(store.high_watermark(CHAT_ID).unwrap().ordinal, 2);

            let error = reader(&store)
                .replay(CHAT_ID, &view, Number(1.0), Some(Number(2.0)), None)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Transcript replay page did not advance its cursor"
            );
        })
        .await;
}

#[tokio::test]
async fn replay_rejects_invalid_cursors_and_watermarks_before_reading_rows() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin =
                initialize(&store, CHAT_ID, VIEW, &[notice("first"), notice("second")]).await;
            let reader = reader(&store);
            let view = transcript_view_id(VIEW).unwrap();
            for (after, through, message) in [
                (
                    0.5,
                    2.0,
                    "Transcript replay cursor must be a non-negative safe integer",
                ),
                (
                    -1.0,
                    2.0,
                    "Transcript replay cursor must be a non-negative safe integer",
                ),
                (
                    0.0,
                    0.5,
                    "Transcript replay watermark must not precede its cursor",
                ),
                (
                    2.0,
                    1.0,
                    "Transcript replay watermark must not precede its cursor",
                ),
            ] {
                let error = reader
                    .replay(CHAT_ID, &view, Number(after), Some(Number(through)), None)
                    .await
                    .unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<LedgerError>(),
                    Some(LedgerError::InvalidReplayRequest(_))
                ));
                assert_eq!(error.to_string(), message);
            }
        })
        .await;
}

#[tokio::test]
async fn page_rejects_out_of_range_limits_and_fractional_cursors_before_adoption() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let reader = reader(&store);
            for (limit, before, message) in [
                (
                    0.0,
                    None,
                    "Transcript page limit must be between 1 and 1000",
                ),
                (
                    1001.0,
                    None,
                    "Transcript page limit must be between 1 and 1000",
                ),
                (
                    42.5,
                    None,
                    "Transcript page limit must be between 1 and 1000",
                ),
                (
                    1.0,
                    Some(Number(-1.0)),
                    "Transcript page cursor must be a positive integer",
                ),
                (
                    1.0,
                    Some(Number(1.5)),
                    "Transcript page cursor must be a positive integer",
                ),
            ] {
                let error = reader
                    .page(CHAT_ID, Number(limit), before, None, None)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), message);
            }
            assert!(!root.path().join(CHAT_ID).exists());
        })
        .await;
}

#[tokio::test]
async fn anchor_rejects_either_a_cursor_or_watermark_ahead_of_the_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin =
                initialize(&store, CHAT_ID, VIEW, &[notice("first"), notice("second")]).await;
            let reader = reader(&store);
            let request = |cursor, watermark| TranscriptAnchorRequest {
                transcript_view_id: Some(VIEW.into()),
                cursor_ordinal: Some(cursor),
                watermark_ordinal: watermark,
                ..anchor_request()
            };
            for input in [request(4, None), request(1, Some(3))] {
                let error = reader.anchor_page(&input, None).await.unwrap_err();
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(
                    (domain.code, domain.status, domain.retryable),
                    (ErrorCode::TRANSCRIPT_CURSOR_AHEAD, 409, false)
                );
            }
            let page = reader
                .anchor_page(&request(3, Some(2)), None)
                .await
                .unwrap();
            assert_eq!(page.watermark_ordinal, 2);
            assert_eq!(page.last_ordinal, 2);
        })
        .await;
}

fn terminal() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            origin: RunOrigin::Core,
            outcome: RunOutcome::Finished,
            error: None,
        },
    }
}

async fn native_read(root: &Path) -> String {
    let store = store(root);
    store.register_chat_key(CHAT_ID).unwrap();
    let reader = reader(&store);
    let view = transcript_view_id(VIEW).unwrap();
    let newest = reader
        .page(CHAT_ID, Number(1.0), Some(Number(999.0)), Some(VIEW), None)
        .await
        .unwrap();
    assert_eq!(
        (newest.page_oldest_ordinal, newest.page_newest_ordinal),
        (204, 204)
    );
    let hidden = reader
        .page(
            CHAT_ID,
            Number(1.0),
            newest.next_before_ordinal.map(|id| Number(id as f64)),
            Some(VIEW),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        (hidden.page_oldest_ordinal, hidden.page_newest_ordinal),
        (0, 203)
    );
    assert!(hidden.has_more && hidden.messages.is_empty());
    let empty = reader
        .page(CHAT_ID, Number(1.0), Some(Number(1.0)), Some(VIEW), None)
        .await
        .unwrap();
    assert!(!empty.has_more && empty.messages.is_empty());
    assert_eq!(empty.page_newest_ordinal, 0);
    let replay = reader
        .replay(CHAT_ID, &view, Number(1.0), None, None)
        .await
        .unwrap();
    assert!(replay.has_more && replay.append.messages.is_empty());
    assert_eq!(replay.next_after_ordinal.0, 201.0);
    let continued = reader
        .replay(
            CHAT_ID,
            &view,
            replay.next_after_ordinal,
            Some(replay.through_ordinal),
            None,
        )
        .await
        .unwrap();
    assert!(!continued.has_more);
    assert_eq!(continued.append.messages[0].ordinal.0, 204.0);
    let anchor = reader.anchor_page(&anchor_request(), None).await.unwrap();
    assert_eq!((anchor.start_ordinal, anchor.end_ordinal), (1, 205));
    assert_eq!(anchor.messages.len(), 2);
    let snapshot = reader
        .with_stored_snapshot(CHAT_ID, |snapshot| ready(Ok(snapshot)), None)
        .await
        .unwrap();
    assert_eq!(snapshot.rows.len(), 204);
    store.close_for_test().await.unwrap();
    serde_json::to_string(&serde_json::json!({
        "newest": newest, "hidden": hidden, "empty": empty,
        "replay": replay, "continued": continued, "anchor": anchor, "snapshot": snapshot
    }))
    .unwrap()
}

fn anchor_request() -> TranscriptAnchorRequest {
    TranscriptAnchorRequest {
        chat_id: CHAT_ID.into(),
        direction: TranscriptAnchorDirection::Backward,
        anchors_remaining: 1,
        transcript_view_id: None,
        cursor_ordinal: None,
        watermark_ordinal: None,
        purpose: None,
    }
}

#[tokio::test]
async fn public_page_and_replay_match_bun_on_ledgers_from_both_writers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let expected = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/view-reader-oracle-write.json"
            ))
            .trim_end();
            let native = tempfile::tempdir().unwrap();
            let writer = store(native.path());
            let mut rows = vec![notice("First")];
            rows.extend(std::iter::repeat_with(terminal).take(202));
            rows.push(notice("Last"));
            drop(initialize(&writer, CHAT_ID, VIEW, &rows).await);
            writer.close_for_test().await.unwrap();
            assert_eq!(native_read(native.path()).await, expected);
        })
        .await;
}

#[tokio::test]
async fn tlv5_l11_01_view_reader_unit_01_presents_fenced_reads_as_non_retryable_degraded_history() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin = initialize(&store, CHAT_ID, VIEW, &[notice("synthetic")]).await;
            let reader = reader(&store);
            let db = Connection::open(root.path().join(CHAT_ID).join("ledger-v4.sqlite")).unwrap();
            db.execute("UPDATE transcript_rows SET payload_json = '{}'", [])
                .unwrap();
            let error = reader
                .page(CHAT_ID, Number(1.0), None, Some("replaced"), None)
                .await
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::StaleView { .. })
            ));
            let view = transcript_view_id(VIEW).unwrap();
            let error = reader
                .replay(CHAT_ID, &view, Number(0.0), Some(Number(2.0)), None)
                .await
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::InvalidReplayRequest(_))
            ));
            let error = reader
                .page(CHAT_ID, Number(1.0), None, Some(VIEW), None)
                .await
                .unwrap_err();
            let domain =
                as_domain_error(error.as_ref()).expect("erased transcript error is a DomainError");
            assert_eq!(domain.code, ErrorCode::TRANSCRIPT_UNAVAILABLE);
            assert_eq!(domain.status, 422);
            assert!(!domain.retryable);
            assert_eq!(domain.message, "The transcript ledger is unavailable");
            let error = error
                .downcast::<TranscriptHistoryUnavailableError>()
                .unwrap();
            assert_eq!(error.diagnostic_metadata().name, "DomainError");
            assert_eq!(error.domain_error().code, ErrorCode::TRANSCRIPT_UNAVAILABLE);
            assert_eq!(error.domain_error().status, 422);
            assert!(matches!(
                error.source().and_then(|source| source.downcast_ref()),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                error.history_state,
                ChatHistoryState::Degraded {
                    error_code: "LEDGER_FENCED".into(),
                    retryable: false,
                    message: None,
                }
            );
        })
        .await;
}

#[tokio::test]
async fn the_probe_forward_presents_a_fenced_ledger_as_non_retryable_degraded_history() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin = initialize(&store, CHAT_ID, VIEW, &[notice("synthetic")]).await;
            let reader = reader(&store);
            let db = Connection::open(root.path().join(CHAT_ID).join("ledger-v4.sqlite")).unwrap();
            db.execute("UPDATE transcript_rows SET payload_json = '{}'", [])
                .unwrap();
            reader
                .page(CHAT_ID, Number(1.0), None, Some(VIEW), None)
                .await
                .unwrap_err();
            let key = reader.capture_chat_key(CHAT_ID).unwrap();
            let Err(error) = reader.probe_existing_pinned(&key).await else {
                panic!("a fenced ledger must not be pinned");
            };
            assert_eq!(error.admission(), None);
            let error: Box<dyn Error> = error.into();
            let error = error
                .downcast::<TranscriptHistoryUnavailableError>()
                .unwrap();
            assert_eq!(error.domain_error().code, ErrorCode::TRANSCRIPT_UNAVAILABLE);
            assert!(!error.domain_error().retryable);
            assert!(matches!(
                error.source().and_then(|source| source.downcast_ref()),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                error.history_state,
                ChatHistoryState::Degraded {
                    error_code: "LEDGER_FENCED".into(),
                    retryable: false,
                    message: None,
                }
            );
        })
        .await;
}

#[tokio::test]
async fn the_probe_forward_passes_a_retired_ledger_through_without_degraded_history() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            drop(initialize(&store, CHAT_ID, VIEW, &[notice("synthetic")]).await);
            let reader = reader(&store);
            let key = reader.capture_chat_key(CHAT_ID).unwrap();
            store.delete_chat_for_test(CHAT_ID).await.unwrap();
            let Err(error) = reader.probe_existing_pinned(&key).await else {
                panic!("a retired ledger must not be pinned");
            };
            assert_eq!(error.admission(), Some(LedgerAdmissionError::Retired));
            let error: Box<dyn Error> = error.into();
            assert!(!error.is::<TranscriptHistoryUnavailableError>(), "{error}");
            assert_eq!(error.downcast_ref(), Some(&LedgerAdmissionError::Retired));
        })
        .await;
}

#[tokio::test]
async fn rejects_excess_captures_before_adoption_and_releases_admission_when_a_consumer_drops() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin = initialize(&store, CHAT_ID, VIEW, &[notice("synthetic")]).await;
            let reader = reader(&store);
            let mut captures = (0..4)
                .map(|_| {
                    Box::pin(reader.with_stored_snapshot(
                        CHAT_ID,
                        |_| pending::<LedgerResult<()>>(),
                        None,
                    ))
                })
                .collect::<Vec<_>>();
            for capture in &mut captures {
                assert!(poll!(capture.as_mut()).is_pending());
            }
            let error = reader
                .with_stored_snapshot("unregistered", |_| ready(Ok(())), None)
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::TRANSCRIPT_WORK_BUSY
            );
            drop(captures.pop());
            let count = reader
                .with_stored_snapshot(CHAT_ID, |snapshot| ready(Ok(snapshot.rows.len())), None)
                .await
                .unwrap();
            assert_eq!(count, 1);
        })
        .await;
}

#[tokio::test]
async fn anchor_shutdown_and_cancellation_do_not_adopt_a_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let reader = reader(&store);
            reader.close();
            let error = reader
                .anchor_page(&anchor_request(), None)
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::SERVER_SHUTTING_DOWN
            );
            let caller = CancellationToken::new();
            caller.cancel();
            let abort = || std::io::Error::other("synthetic abort").into();
            let error = reader
                .anchor_page(
                    &anchor_request(),
                    Some(TranscriptReadSignal::with_reason(&caller, &abort)),
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "synthetic abort");
            assert!(!root.path().join(CHAT_ID).exists());
        })
        .await;
}

#[tokio::test]
async fn never_recovers_old_correlation_from_an_imported_replacement_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin = initialize(
                &store,
                CHAT_ID,
                VIEW,
                &[notice("Synthetic private request"), ticket_outcome(VIEW, 1)],
            )
            .await;
            let reader = reader(&store);
            let source = TicketSource {
                chat_id: CHAT_ID.into(),
                transcript_view_id: VIEW.into(),
                ordinal: 1,
            };
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::Found {
                    target: TicketSource {
                        ordinal: 2,
                        ..source.clone()
                    },
                }
            );

            let previous = transcript_view_id(VIEW).unwrap();
            let replacement = transcript_view_id("replacement").unwrap();
            drop(_pin);
            let mut staged = store
                .stage_view_for_test(
                    CHAT_ID,
                    StageViewInput {
                        view_id: replacement.clone(),
                        content_start_ordinal: 1,
                        rows: &[
                            notice("Synthetic imported request"),
                            ticket_outcome(VIEW, 1),
                        ],
                    },
                )
                .await
                .unwrap();
            let pin = store.pin_chat_for_test(CHAT_ID).await.unwrap();
            store
                .replace_managed_current_view(&mut staged, &pin)
                .unwrap();
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::TranscriptReloaded {
                    chat_id: CHAT_ID.into()
                }
            );
            let old = store
                .ticket_outcome_ordinal(CHAT_ID, &previous, 1)
                .unwrap_err();
            assert!(matches!(
                old.downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            ));
            assert_eq!(
                reader
                    .resolve_ticket_source(
                        &TicketSource {
                            transcript_view_id: replacement.as_str().into(),
                            ..source
                        },
                        None
                    )
                    .unwrap(),
                TicketSourceResolution::OutcomeUnavailable {
                    chat_id: CHAT_ID.into()
                }
            );
        })
        .await;
}

pub(super) fn ticket_outcome(view: &str, ordinal: u64) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic ticket outcome".into(),
            detail: LedgerNoticeDetail::Other(json!({
                "type":"ticket-command-outcome", "command":"create", "ref":"synthetic", "status":"ok",
                "ticketId":"G-1", "revision":1, "requestViewId":view, "requestOrdinal":ordinal
            }).into()),
        },
    }
}

#[tokio::test]
async fn migrates_schema_v1_transactionally_on_lazy_open_without_rewriting_row_addresses() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let db = write_legacy_ledger(root.path(), CHAT_ID, VIEW, &[ticket_outcome(VIEW, 1)]);
    db.execute_batch(
        "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint = 0;
         DROP INDEX transcript_ticket_outcome_correlation; DROP INDEX transcript_session_rows; PRAGMA user_version = 1",
    ).unwrap();
    db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
    db.close().unwrap();
    let directory = root.path().join(CHAT_ID);
    let database = directory.join(LEGACY_LEDGER_FILENAME);
    let wal = directory.join(format!("{LEGACY_LEDGER_FILENAME}-wal"));
    let mut original = None;

    let source = TicketSource {
        chat_id: CHAT_ID.into(),
        transcript_view_id: VIEW.into(),
        ordinal: 1,
    };
    let reader = reader(&store);
    for attempt in 0..2 {
        let pin = probe_pin(&store, CHAT_ID).await;
        if attempt == 0 {
            assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        }
        assert_eq!(
            reader.resolve_ticket_source(&source, None).unwrap(),
            TicketSourceResolution::Found {
                target: source.clone()
            }
        );
        let rows = store.current_rows(CHAT_ID).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ordinal, 1);
        assert_eq!(original.get_or_insert_with(|| rows.clone()), &rows);
        drop(pin);
        store.close_chat_for_test(CHAT_ID).await.unwrap();
        let migrated = Connection::open(&database).unwrap();
        let version: i64 = migrated
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 3);
    }
})
        .await;
}

#[tokio::test]
async fn resolves_only_the_parent_ticket_write_even_when_a_child_finishes_first() {
    use crate::{
        presentation::ledger_row_to_message,
        service::{TranscriptLedgerService, TranscriptNoticeInput},
    };
    use garcon_contract::{
        chat_types::ChatMessage,
        script::ScriptReturn,
        script_result::{
            ScriptEffect, ScriptEffectStatus, ScriptPersistStatus, ScriptResultEnvelope,
        },
    };

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let view = "11111111-1111-4111-8111-111111111111";
            let view_id = transcript_view_id(view).unwrap();
            let _pin = initialize(&store, CHAT_ID, view, &[script_request_notice(AT)]).await;
            let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
            let result = ScriptResultEnvelope::success(
                view.into(),
                1,
                ScriptReturn::Silent,
                ScriptPersistStatus::Unchanged,
            )
            .with_effects(vec![ScriptEffect::TicketWrite {
                call_index: 0,
                status: ScriptEffectStatus::Accepted,
                reference: None,
                receipt: Some(
                    garcon_contract::garcon_ticket_result::TicketMutationReceipt {
                        store_id: view.into(),
                        ticket_id: "G-1".into(),
                        revision: 1,
                        status: garcon_contract::tickets::TicketStatus::Open,
                        collection_revision: 1,
                        comment: None,
                        related_ticket: None,
                    },
                ),
            }]);
            let (_, detail) = result.notice();
            ledger
                .append_notice(
                    CHAT_ID,
                    &view_id,
                    TranscriptNoticeInput {
                        title: Some("Garcon Script child"),
                        content: "Script child completed.",
                        detail: Some(&detail),
                        at: None,
                    },
                )
                .unwrap();
            let reader = reader(&store);
            let source = TicketSource {
                chat_id: CHAT_ID.into(),
                transcript_view_id: view.into(),
                ordinal: 1,
            };
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::OutcomeUnavailable {
                    chat_id: CHAT_ID.into()
                }
            );
            let parent = ledger
                .append_script_outcome(CHAT_ID, &view_id, &result)
                .unwrap();
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::Found {
                    target: TicketSource {
                        ordinal: parent.ordinal,
                        ..source
                    }
                }
            );
            let rows = store.current_rows(CHAT_ID).unwrap();
            assert!(ledger_row_to_message(CHAT_ID, &rows[0]).is_none());
            let Some(ChatMessage::Notice(message)) = ledger_row_to_message(CHAT_ID, &parent) else {
                panic!("Missing public Script notice");
            };
            assert_eq!(message.detail, Some(detail));
        })
        .await;
}

#[tokio::test]
async fn finds_only_exact_correlation_deterministically_without_scanning_or_changing_source_facts()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let _pin = initialize(
                &store,
                CHAT_ID,
                VIEW,
                &[
                    notice("Synthetic private request"),
                    ticket_outcome("wrong-view", 1),
                    ticket_outcome(VIEW, 2),
                    ticket_outcome(VIEW, 1),
                    ticket_outcome(VIEW, 1),
                ],
            )
            .await;
            let reader = reader(&store);
            let source = TicketSource {
                chat_id: CHAT_ID.into(),
                transcript_view_id: VIEW.into(),
                ordinal: 1,
            };
            let before = store.current_rows(CHAT_ID).unwrap();
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::Found {
                    target: TicketSource {
                        ordinal: 4,
                        ..source.clone()
                    },
                }
            );
            assert_eq!(source.ordinal, 1);
            assert_eq!(
                reader
                    .resolve_ticket_source(
                        &TicketSource {
                            ordinal: 99,
                            ..source
                        },
                        None
                    )
                    .unwrap(),
                TicketSourceResolution::OutcomeUnavailable {
                    chat_id: CHAT_ID.into()
                }
            );
            assert_eq!(store.current_rows(CHAT_ID).unwrap(), before);

            let db = Connection::open(root.path().join(CHAT_ID).join("ledger-v4.sqlite")).unwrap();
            let mut explain = db
                .prepare(&format!("EXPLAIN QUERY PLAN {TICKET_OUTCOME_LOOKUP_SQL}"))
                .unwrap();
            let plan: Vec<String> = explain
                .query_map(rusqlite::params![1, VIEW, 1], |row| row.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(plan.iter().any(|detail| {
                detail.starts_with("SEARCH transcript_ticket_outcomes USING PRIMARY KEY")
            }));
            assert!(!plan.iter().any(|detail| detail.starts_with("SCAN")));
        })
        .await;
}

mod model;

#[tokio::test]
async fn absent_ledgers_are_not_created_cancellation_propagates_corruption_is_not_missing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let reader = reader(&store);
            let source = TicketSource {
                chat_id: CHAT_ID.into(),
                transcript_view_id: VIEW.into(),
                ordinal: 1,
            };
            let key = store.register_chat_key(CHAT_ID).unwrap();
            assert!(store.probe_existing_pinned(&key).await.unwrap().is_none());
            assert_eq!(
                reader.resolve_ticket_source(&source, None).unwrap(),
                TicketSourceResolution::OutcomeUnavailable {
                    chat_id: CHAT_ID.into()
                }
            );
            assert!(!root.path().join(CHAT_ID).exists());
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let reason = || std::io::Error::other("Synthetic ticket lookup cancellation").into();
            let signal = TranscriptReadSignal::with_reason(&cancelled, &reason);
            assert_eq!(
                reader
                    .resolve_ticket_source(&source, Some(signal))
                    .unwrap_err()
                    .to_string(),
                "Synthetic ticket lookup cancellation"
            );
            assert!(!root.path().join(CHAT_ID).exists());

            drop(initialize(&store, CHAT_ID, VIEW, &[]).await);
            store.close_chat_for_test(CHAT_ID).await.unwrap();
            let db = Connection::open(root.path().join(CHAT_ID).join("ledger-v4.sqlite")).unwrap();
            db.execute_batch("PRAGMA user_version = 999").unwrap();
            db.close().unwrap();
            let key = store.capture_chat_key(CHAT_ID).unwrap();
            assert!(store.probe_existing_pinned(&key).await.is_err());
            assert_eq!(
                reader
                    .resolve_ticket_source(&source, Some(signal))
                    .unwrap_err()
                    .to_string(),
                "Synthetic ticket lookup cancellation"
            );
            let error = reader.resolve_ticket_source(&source, None).unwrap_err();
            assert!(error.is::<TranscriptHistoryUnavailableError>());
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(
                (domain.code, domain.status, domain.retryable),
                (ErrorCode::TRANSCRIPT_UNAVAILABLE, 422, false)
            );
            store.close_for_test().await.unwrap();
        })
        .await;
}
