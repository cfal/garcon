use std::{
    cell::Cell,
    path::Path,
    ptr,
    rc::Rc,
    task::{Context, Waker},
};

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    transcript_anchor_page::{TranscriptAnchorDirection, TranscriptAnchorPageStatus},
};
use rusqlite::{Connection, ffi};

use super::*;
use crate::{
    anchor_page::{AnchorBatchStop, AnchorScanProgress},
    contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, transcript_view_id},
    store::{
        InitializeViewInput, LedgerAdmissionError, StageViewInput, TranscriptLedgerStoreOptions,
    },
};

const AT: &str = "2026-11-28T09:00:00.000Z";

async fn open(root: &Path, rows: &[LedgerRowDraft]) -> Rc<TranscriptLedgerStore> {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let _pin = store.pin_chat_for_test("ledger").await.unwrap();
    store
        .initialize_current_view(
            "ledger",
            InitializeViewInput {
                view_id: Some(transcript_view_id("initial").unwrap()),
                content_start_ordinal: 1,
                rows,
            },
        )
        .unwrap();
    store
}

fn hidden() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Core,
            error: None,
        },
    }
}

fn assistant() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: "synthetic anchor".into(),
                questions: None,
            }),
        },
    }
}

fn held_first_turn() -> (EventLoopSteps, Rc<Cell<bool>>) {
    let hold = Rc::new(Cell::new(true));
    let advancing = hold.clone();
    let now = Cell::new(0.0);
    let steps = EventLoopSteps::with_clock("synthetic anchor scan", move || {
        let time = now.get();
        if advancing.get() {
            now.set(time + 10.0);
        }
        time
    });
    (steps, hold)
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Append,
    Replace,
    Delete,
    CloseChat,
    CloseStore,
    Abort,
    Corrupt,
    QueryFailure,
}

#[tokio::test]
async fn revalidates_ownership_and_data_after_a_held_anchor_batch() {
    tokio::task::LocalSet::new()
        .run_until(check_held_anchor_batch())
        .await;
}

async fn check_held_anchor_batch() {
    use Change::*;
    for change in [
        Append,
        Replace,
        Delete,
        CloseChat,
        CloseStore,
        Abort,
        Corrupt,
        QueryFailure,
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &vec![hidden(); 650]).await;
        let initial = transcript_view_id("initial").unwrap();
        let mut staged = if matches!(change, Replace) {
            Some(
                store
                    .stage_view_for_test(
                        "ledger",
                        StageViewInput {
                            view_id: transcript_view_id("replacement").unwrap(),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        let healthy = store.pin_chat_for_test("healthy").await.unwrap();
        let pin = store.pin_chat_for_test("ledger").await.unwrap();
        let token = CancellationToken::new();
        let reason =
            || -> Box<dyn Error> { std::io::Error::other("synthetic cancellation").into() };
        let (steps, hold) = held_first_turn();
        let mut scan = std::pin::pin!(store.anchor_page_in_steps(
            "ledger",
            &initial,
            AnchorScanInput {
                direction: TranscriptAnchorDirection::Forward,
                cursor_ordinal: 0,
                watermark_ordinal: 650,
                anchors_remaining: 1,
            },
            Some(TranscriptReadSignal::with_reason(&token, &reason)),
            steps
        ));
        assert!(
            scan.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending(),
            "{change:?}"
        );
        let mut retirement: Option<std::pin::Pin<Box<dyn Future<Output = LedgerResult<()>>>>> =
            None;
        match change {
            Append => {
                store.append("ledger", &initial, &[assistant()]).unwrap();
            }
            Replace => {
                store
                    .replace_managed_current_view(staged.as_mut().unwrap(), &pin)
                    .unwrap();
            }
            Delete => retirement = Some(Box::pin(store.delete_chat_for_test("ledger"))),
            CloseChat => retirement = Some(Box::pin(store.close_chat_for_test("ledger"))),
            CloseStore => retirement = Some(Box::pin(store.close_for_test())),
            Abort => token.cancel(),
            Corrupt | QueryFailure => {
                let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
                db.execute_batch(if matches!(change, Corrupt) {
                    "UPDATE transcript_rows SET payload_json = 'invalid' WHERE id & 4294967295 = 350"
                } else {
                    "DROP TABLE transcript_rows"
                })
                .unwrap();
            }
        }
        if let Some(retirement) = retirement.as_mut() {
            assert!(
                futures::poll!(retirement.as_mut()).is_pending(),
                "{change:?}"
            );
        }
        hold.set(false);
        let result = scan.await.map_err(Box::<dyn Error>::from);
        match change {
            Append => {
                let result = result.unwrap();
                assert!(result.rows.iter().map(|row| row.ordinal).eq(1..=650));
                assert_eq!(result.page_status, TranscriptAnchorPageStatus::Exhausted);
                assert_eq!(result.anchors_remaining, 1);
            }
            Replace => assert!(matches!(
                result.unwrap_err().downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            )),
            Delete => assert!(
                matches!(
                    result
                        .as_ref()
                        .unwrap_err()
                        .downcast_ref::<LedgerAdmissionError>(),
                    Some(LedgerAdmissionError::Retired)
                ),
                "{change:?}: {result:?}"
            ),
            CloseStore => assert!(
                matches!(
                    result
                        .as_ref()
                        .unwrap_err()
                        .downcast_ref::<LedgerAdmissionError>(),
                    Some(LedgerAdmissionError::Sealed)
                ),
                "{change:?}: {result:?}"
            ),
            CloseChat => assert!(
                matches!(
                    result.as_ref().unwrap_err().downcast_ref::<LedgerError>(),
                    Some(LedgerError::BulkOperationAbandoned { .. })
                ),
                "{change:?}: {result:?}"
            ),
            Abort => {
                assert_eq!(result.unwrap_err().to_string(), "synthetic cancellation");
                assert!(store.current_view("ledger").unwrap().is_some());
            }
            Corrupt | QueryFailure => {
                assert!(matches!(
                    result.unwrap_err().downcast_ref::<LedgerError>(),
                    Some(LedgerError::Fenced { .. })
                ));
                assert!(store.current_view("ledger").is_err());
                assert!(store.current_view("healthy").unwrap().is_none());
            }
        }
        drop((pin, healthy));
        if let Some(retirement) = retirement {
            retirement.await.unwrap();
        }
        if matches!(change, Delete) {
            assert!(!root.path().join("ledger").exists());
        }
        if !matches!(change, CloseStore) {
            store.close_for_test().await.unwrap();
        }
    }
}

#[tokio::test]
async fn revalidates_ownership_after_the_final_anchor_batch() {
    tokio::task::LocalSet::new()
        .run_until(check_final_anchor_batch())
        .await;
}

async fn check_final_anchor_batch() {
    for (cursor_ordinal, anchors_remaining) in [(0, 0), (1, 1)] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &[assistant()]).await;
        let view = transcript_view_id("initial").unwrap();
        let pin = store.pin_chat_for_test("ledger").await.unwrap();
        let (steps, hold) = held_first_turn();
        let mut scan = std::pin::pin!(store.anchor_page_in_steps(
            "ledger",
            &view,
            AnchorScanInput {
                direction: TranscriptAnchorDirection::Forward,
                cursor_ordinal,
                watermark_ordinal: 1,
                anchors_remaining,
            },
            None,
            steps
        ));
        assert!(
            scan.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let mut close = Box::pin(store.close_chat_for_test("ledger"));
        assert!(futures::poll!(close.as_mut()).is_pending());
        hold.set(false);
        assert!(matches!(
            Box::<dyn Error>::from(scan.await.unwrap_err()).downcast_ref::<LedgerError>(),
            Some(LedgerError::BulkOperationAbandoned { .. })
        ));
        drop(pin);
        close.await.unwrap();
    }
}

#[tokio::test]
async fn an_anchor_read_does_not_create_a_ledger_for_a_missing_chat() {
    tokio::task::LocalSet::new()
        .run_until(check_missing_chat())
        .await;
}

async fn check_missing_chat() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path(), &[]).await;
    let result = store
        .anchor_page(
            "missing",
            &transcript_view_id("initial").unwrap(),
            AnchorScanInput {
                direction: TranscriptAnchorDirection::Forward,
                cursor_ordinal: 0,
                watermark_ordinal: 0,
                anchors_remaining: 1,
            },
            None,
        )
        .await;
    assert!(matches!(
        Box::<dyn Error>::from(result.unwrap_err()).downcast_ref::<LedgerAdmissionError>(),
        Some(LedgerAdmissionError::UnknownChat)
    ));
    assert!(!root.path().join("missing").exists());
}

#[tokio::test]
async fn bounds_actual_iterator_work_and_finalizes_its_keyset_statement_at_the_batch_limit() {
    tokio::task::LocalSet::new()
        .run_until(check_batch_limit())
        .await;
}

async fn check_batch_limit() {
    use TranscriptAnchorDirection::{Backward, Forward};
    for (direction, cursor, poisoned, first, last) in
        [(Forward, 0, 201, 1, 200), (Backward, 206, 5, 205, 6)]
    {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &vec![hidden(); 205]).await;
        let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
        db.execute(
            "UPDATE transcript_rows SET payload_json = 'invalid' WHERE id & 4294967295 = ?",
            [poisoned],
        )
        .unwrap();
        let input = AnchorScanInput {
            direction,
            cursor_ordinal: cursor,
            watermark_ordinal: 205,
            anchors_remaining: 1,
        };
        let mut consumed = 0;
        let batch = read_anchor_batch(
            crate::connection_entry::LedgerDatabase::new(
                &db,
                crate::directories::LedgerFormat::V4,
                &crate::blocks::BlockDecoder::default(),
            ),
            &transcript_view_id("initial").unwrap(),
            &input,
            AnchorScanProgress {
                cursor_ordinal: cursor,
                anchors_remaining: 1,
            },
            || {
                consumed += 1;
                false
            },
        )
        .unwrap();
        assert_eq!(batch.stop, AnchorBatchStop::Yield);
        assert_eq!(batch.rows.len(), 200);
        assert_eq!(consumed, 200);
        assert_eq!(batch.rows[0].ordinal, first);
        assert_eq!(batch.rows[199].ordinal, last);
        assert_eq!(batch.progress.cursor_ordinal, last);
        // SAFETY: the handle belongs to this live connection; null requests its first statement.
        let mut statement = unsafe { ffi::sqlite3_next_stmt(db.handle(), ptr::null_mut()) };
        while !statement.is_null() {
            // SAFETY: the statement was just listed by its live connection and is not finalized.
            assert_eq!(unsafe { ffi::sqlite3_stmt_busy(statement) }, 0);
            // SAFETY: the statement is live; SQLite returns the connection's next statement.
            statement = unsafe { ffi::sqlite3_next_stmt(db.handle(), statement) };
        }
        store.close_for_test().await.unwrap();
    }
}

#[tokio::test]
async fn rejects_a_missing_row_instead_of_reporting_exhaustion() {
    tokio::task::LocalSet::new()
        .run_until(check_missing_row())
        .await;
}

async fn check_missing_row() {
    use TranscriptAnchorDirection::{Backward, Forward};
    for missing in [1, 250, 405] {
        for (direction, cursor) in [(Forward, 0), (Backward, 406)] {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path(), &vec![hidden(); 405]).await;
            let healthy = store.pin_chat_for_test("healthy").await.unwrap();
            let pin = store.pin_chat_for_test("ledger").await.unwrap();
            let db = Connection::open(root.path().join("ledger/ledger-v4.sqlite")).unwrap();
            assert_eq!(
                db.execute(
                    "DELETE FROM transcript_rows WHERE id & 4294967295 = ?",
                    [missing]
                )
                .unwrap(),
                1
            );
            let Err(error) = store
                .anchor_page(
                    "ledger",
                    &transcript_view_id("initial").unwrap(),
                    AnchorScanInput {
                        direction,
                        cursor_ordinal: cursor,
                        watermark_ordinal: 405,
                        anchors_remaining: 1,
                    },
                    None,
                )
                .await
            else {
                panic!("{direction:?} reported exhaustion with missing ordinal {missing}");
            };
            let error: Box<dyn Error> = error.into();
            assert!(
                matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { chat_id, .. }) if chat_id == "ledger")
            );
            let cause = std::iter::successors(Some(error.as_ref()), |&error| error.source())
                .last()
                .unwrap();
            let expected = match (direction, missing) {
                (Forward, 405) => "Transcript anchor scan ended before its fixed history edge",
                (Backward, 405) => {
                    "Transcript anchor scan encountered a noncontiguous raw interval"
                }
                _ => "Transcript rows do not cover a contiguous ordinal range",
            };
            assert_eq!(
                cause.to_string(),
                expected,
                "{direction:?}, missing {missing}"
            );
            assert!(store.current_view("healthy").unwrap().is_none());
            drop((pin, healthy));
            store.close_for_test().await.unwrap();
        }
    }
}
