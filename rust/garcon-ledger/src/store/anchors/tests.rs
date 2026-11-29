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
    store::{InitializeViewInput, StageViewInput, TranscriptLedgerStoreOptions},
};

const AT: &str = "2026-11-28T09:00:00.000Z";

fn open(root: &Path, rows: &[LedgerRowDraft]) -> Rc<TranscriptLedgerStore> {
    let store = Rc::new(
        TranscriptLedgerStore::new(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap(),
    );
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
    Evict,
    Replace,
    Delete,
    CloseChat,
    CloseStore,
    Abort,
    Corrupt,
    QueryFailure,
}

// TLV5-PAGE.05: A held old-view scan cannot enter a replacement or reopen deleted storage.
#[tokio::test]
async fn revalidates_ownership_and_data_after_a_held_anchor_batch() {
    use Change::*;
    for change in [
        Append,
        Evict,
        Replace,
        Delete,
        CloseChat,
        CloseStore,
        Abort,
        Corrupt,
        QueryFailure,
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &vec![hidden(); 650]);
        let initial = transcript_view_id("initial").unwrap();
        let replacement = transcript_view_id("replacement").unwrap();
        if matches!(change, Replace) {
            store
                .stage_view(
                    "ledger",
                    StageViewInput {
                        view_id: replacement.clone(),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
        }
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
        match change {
            Append => {
                store.append("ledger", &initial, &[assistant()]).unwrap();
            }
            Evict => {
                store.current_view("other").unwrap();
            }
            Replace => {
                store
                    .replace_current_view("ledger", &initial, &replacement)
                    .unwrap();
            }
            Delete => {
                store.close_chat("ledger").unwrap();
                std::fs::rename(root.path().join("ledger"), root.path().join("retired")).unwrap();
            }
            CloseChat => store.close_chat("ledger").unwrap(),
            CloseStore => store.close().unwrap(),
            Abort => token.cancel(),
            Corrupt | QueryFailure => {
                let db = Connection::open(root.path().join("ledger/ledger.sqlite")).unwrap();
                db.execute_batch(if matches!(change, Corrupt) {
                    "UPDATE transcript_rows SET payload_json = 'invalid' WHERE ordinal = 350"
                } else {
                    "DROP TABLE transcript_rows"
                })
                .unwrap();
            }
        }
        hold.set(false);
        let result = scan.await;
        match change {
            Append | Evict => {
                let result = result.unwrap();
                assert!(result.rows.iter().map(|row| row.ordinal).eq(1..=650));
                assert_eq!(result.page_status, TranscriptAnchorPageStatus::Exhausted);
                assert_eq!(result.anchors_remaining, 1);
            }
            Replace => assert!(matches!(
                result.unwrap_err().downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            )),
            Delete | CloseChat | CloseStore => assert!(matches!(
                result.unwrap_err().downcast_ref::<LedgerError>(),
                Some(LedgerError::BulkOperationAbandoned { .. })
            )),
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
        if matches!(change, Delete) {
            assert!(!root.path().join("ledger").exists());
        }
        store.close().unwrap();
    }
}

#[tokio::test]
async fn revalidates_ownership_after_the_final_anchor_batch() {
    for (cursor_ordinal, anchors_remaining) in [(0, 0), (1, 1)] {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &[assistant()]);
        let view = transcript_view_id("initial").unwrap();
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
        store.close_chat("ledger").unwrap();
        hold.set(false);
        assert!(matches!(
            scan.await.unwrap_err().downcast_ref::<LedgerError>(),
            Some(LedgerError::BulkOperationAbandoned { .. })
        ));
    }
}

#[tokio::test]
async fn an_anchor_read_does_not_create_a_ledger_for_a_missing_chat() {
    let root = tempfile::tempdir().unwrap();
    let store = open(root.path(), &[]);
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
        result.unwrap_err().downcast_ref::<LedgerError>(),
        Some(LedgerError::ViewNotInitialized { .. })
    ));
    assert!(!root.path().join("missing").exists());
}

#[test]
fn bounds_actual_iterator_work_and_finalizes_its_keyset_statement_at_the_batch_limit() {
    use TranscriptAnchorDirection::{Backward, Forward};
    for (direction, cursor, poisoned, first, last) in
        [(Forward, 0, 201, 1, 200), (Backward, 206, 5, 205, 6)]
    {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path(), &vec![hidden(); 205]);
        let db = Connection::open(root.path().join("ledger/ledger.sqlite")).unwrap();
        db.execute(
            "UPDATE transcript_rows SET payload_json = 'invalid' WHERE ordinal = ?",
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
            &db,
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
        assert!(unsafe { ffi::sqlite3_next_stmt(db.handle(), ptr::null_mut()) }.is_null());
        store.close().unwrap();
    }
}

#[tokio::test]
async fn rejects_a_missing_row_instead_of_reporting_exhaustion() {
    use TranscriptAnchorDirection::{Backward, Forward};
    for missing in [1, 250, 405] {
        for (direction, cursor) in [(Forward, 0), (Backward, 406)] {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path(), &vec![hidden(); 405]);
            let db = Connection::open(root.path().join("ledger/ledger.sqlite")).unwrap();
            assert_eq!(
                db.execute("DELETE FROM transcript_rows WHERE ordinal = ?", [missing])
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
            assert!(
                matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { chat_id, .. }) if chat_id == "ledger")
            );
            let cause = std::iter::successors(Some(error.as_ref()), |&error| error.source())
                .last()
                .unwrap();
            let expected = if matches!((direction, missing), (Forward, 405) | (Backward, 1)) {
                "Transcript anchor scan ended before its fixed history edge"
            } else {
                "Transcript anchor scan encountered a noncontiguous raw interval"
            };
            assert_eq!(
                cause.to_string(),
                expected,
                "{direction:?}, missing {missing}"
            );
            assert!(store.current_view("healthy").unwrap().is_none());
            store.close().unwrap();
        }
    }
}
