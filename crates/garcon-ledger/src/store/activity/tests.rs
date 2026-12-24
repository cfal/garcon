use std::{
    future::{Future, poll_fn},
    rc::Rc,
    task::Poll,
};

use super::*;
use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome},
    store::{InitializeViewInput, TranscriptLedgerStoreOptions},
};

#[test]
fn activity_admission_distinguishes_retirement_from_shutdown() {
    let reads = ActivityReads::default();
    reads.retiring.borrow_mut().push("chat".into());
    assert!(matches!(
        reads.require_admission_open("chat"),
        Err(ActivityAdmissionError::Retired)
    ));
    reads.require_admission_open("other").unwrap();
    reads.sealed.set(true);
    assert!(matches!(
        reads.require_admission_open("chat"),
        Err(ActivityAdmissionError::Closed)
    ));
}

#[tokio::test]
async fn activity_captures_the_ordinal_before_queueing_and_close_retires_pending_reads() {
    tokio::task::LocalSet::new()
        .run_until(check_close_retires_pending_reads())
        .await;
}

async fn check_close_retires_pending_reads() {
    let root = tempfile::tempdir().unwrap();
    let store = managed(&root);
    let pin = store.pin_chat_for_test("chat").await.unwrap();
    let terminal = |outcome| LedgerRowDraft {
        at: "2026-11-28T09:00:00.000Z".into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome,
            origin: RunOrigin::Provider,
            error: None,
        },
    };
    let view = store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[terminal(RunOutcome::Finished)],
            },
        )
        .unwrap()
        .view_id;
    let worker = store.activity_reads.worker.acquire().await.unwrap();
    let mut outcome = std::pin::pin!(store.last_run_outcome("chat", &view));
    poll_fn(|cx| {
        assert!(outcome.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    store
        .append("chat", &view, &[terminal(RunOutcome::Failed)])
        .unwrap();
    drop(worker);
    assert_eq!(outcome.await.unwrap(), Some(ChatRunOutcome::Finished));
    assert_eq!(
        store.last_run_outcome("chat", &view).await.unwrap(),
        Some(ChatRunOutcome::Failed)
    );

    let worker = store.activity_reads.worker.acquire().await.unwrap();
    let mut retired = std::pin::pin!(store.last_run_outcome("chat", &view));
    poll_fn(|cx| {
        assert!(retired.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(pin);
    let mut close = Box::pin(store.close_chat_for_test("chat"));
    let _ = futures::poll!(close.as_mut());
    assert_eq!(
        retired.await.unwrap_err().to_string(),
        "Ledger activity read was retired"
    );
    drop(worker);
    close.await.unwrap();
    let _pin = store.pin_chat_for_test("chat").await.unwrap();
    assert_eq!(
        store.last_run_outcome("chat", &view).await.unwrap(),
        Some(ChatRunOutcome::Failed)
    );
}

fn managed(root: &tempfile::TempDir) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn bounds_activity_read_admission_and_reuses_a_dropped_slot() {
    tokio::task::LocalSet::new()
        .run_until(check_bounded_admission())
        .await;
}

async fn check_bounded_admission() {
    let root = tempfile::tempdir().unwrap();
    let store = managed(&root);
    let _pin = store.pin_chat_for_test("chat").await.unwrap();
    let view = store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id;
    let worker = store.activity_reads.worker.acquire().await.unwrap();
    let mut pending = Vec::new();
    for _ in 0..9 {
        let mut read = Box::pin(store.last_run_outcome("chat", &view));
        assert!(futures::poll!(read.as_mut()).is_pending());
        pending.push(read);
    }

    let mut replacement = std::pin::pin!(store.last_run_outcome("chat", &view));
    for replace_dropped_read in [false, true] {
        if replace_dropped_read {
            drop(pending.pop().unwrap());
            assert!(futures::poll!(replacement.as_mut()).is_pending());
        }
        let mut excess = std::pin::pin!(store.last_run_outcome("chat", &view));
        let Poll::Ready(result) = futures::poll!(excess.as_mut()) else {
            panic!(
                "the tenth read must reject before joining the queue (replaced: {replace_dropped_read})"
            );
        };
        let error = result.unwrap_err().downcast::<DomainError>().unwrap();
        assert_eq!(error.code, ErrorCode::TRANSCRIPT_WORK_BUSY);
        assert_eq!(error.status, 503);
        assert!(error.retryable);
    }
    drop(pending);
    drop(worker);
    assert_eq!(replacement.await.unwrap(), None);
}

async fn paged_activity_fixture() -> (
    tempfile::TempDir,
    Rc<TranscriptLedgerStore>,
    TranscriptViewId,
    crate::store::LedgerPin,
) {
    let root = tempfile::tempdir().unwrap();
    let store = managed(&root);
    let pin = store.pin_chat_for_test("chat").await.unwrap();
    let row = LedgerRowDraft {
        at: "2026-01-01T00:00:00.000Z".into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic notice".into(),
            detail: crate::contracts::LedgerNoticeDetail::Other(serde_json::json!({}).into()),
        },
    };
    let rows = vec![row; ACTIVITY_PAGE_ROWS as usize + 1];
    let view = store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &rows,
            },
        )
        .unwrap()
        .view_id;
    (root, store, view, pin)
}

fn hold_activity_between_pages(store: &TranscriptLedgerStore) -> test_fault::Gate {
    test_fault::hold(
        fault_points::ACTIVITY_BETWEEN_PAGES,
        &store.ledger_directory_for_test("chat"),
    )
}

const ACTIVITY_TEST_TIMEOUT: Duration = Duration::from_secs(10);

async fn wait_until_activity_holds(
    gate: &mut test_fault::Gate,
    mut read: std::pin::Pin<&mut impl Future>,
) {
    tokio::select! {
        result = tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, gate.entered()) => {
            result.expect("activity reader did not reach its page boundary");
        }
        _ = &mut read => panic!("activity reader settled before its held page boundary"),
    }
}

fn finished_draft() -> LedgerRowDraft {
    LedgerRowDraft {
        at: "2026-01-01T00:00:00.000Z".into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            error: None,
        },
    }
}

#[tokio::test]
async fn activity_scan_releases_its_snapshot_between_pages() {
    tokio::task::LocalSet::new()
        .run_until(check_scan_releases_snapshot())
        .await;
}

async fn check_scan_releases_snapshot() {
    let (_root, store, view, pin) = paged_activity_fixture().await;
    let mut gate = hold_activity_between_pages(&store);
    let mut read = std::pin::pin!(store.last_run_outcome("chat", &view));
    wait_until_activity_holds(&mut gate, read.as_mut()).await;
    store.append("chat", &view, &[finished_draft()]).unwrap();
    let busy: i64 = store
        .read("chat", |entry| {
            entry.db.busy_timeout(Duration::ZERO)?;
            Ok(entry
                .db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?)
        })
        .unwrap();
    assert_eq!(
        store.high_watermark("chat").unwrap().ordinal,
        u64::from(ACTIVITY_PAGE_ROWS) + 2
    );
    gate.release();
    assert_eq!(busy, 0, "an activity page must not pin the WAL snapshot");
    assert_eq!(
        tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, read)
            .await
            .expect("activity reader did not finish after releasing its page")
            .unwrap(),
        None,
        "uses the captured high watermark"
    );
    assert_eq!(
        store.last_run_outcome("chat", &view).await.unwrap(),
        Some(ChatRunOutcome::Finished)
    );
    drop(pin);
}

#[tokio::test]
async fn retiring_activity_waits_for_handle_close_before_delete_and_recreate() {
    tokio::task::LocalSet::new()
        .run_until(check_retirement_before_delete())
        .await;
}

async fn check_retirement_before_delete() {
    let (root, store, view, pin) = paged_activity_fixture().await;
    let mut gate = hold_activity_between_pages(&store);
    let mut read = Box::pin(store.last_run_outcome("chat", &view));
    wait_until_activity_holds(&mut gate, read.as_mut()).await;
    let mut retire = Box::pin(store.retire_activity_readers("chat"));
    assert!(
        futures::poll!(&mut retire).is_pending(),
        "drain must join the reader"
    );
    assert!(
        futures::poll!(read.as_mut()).is_pending(),
        "cancellation must join the reader"
    );
    drop(read);
    assert!(
        futures::poll!(&mut retire).is_pending(),
        "dropping the requester must not release retirement"
    );
    assert_eq!(
        store
            .last_run_outcome("chat", &view)
            .await
            .unwrap_err()
            .to_string(),
        "Ledger activity read was retired"
    );
    let _other_pin = store.pin_chat_for_test("other").await.unwrap();
    let other_view = store
        .initialize_current_view(
            "other",
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id;
    let mut queued = std::pin::pin!(store.last_run_outcome("other", &other_view));
    assert!(futures::poll!(queued.as_mut()).is_pending());
    store
        .append("other", &other_view, &[finished_draft()])
        .unwrap();
    assert_eq!(store.high_watermark("other").unwrap().ordinal, 1);

    gate.release();
    let guard = tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, retire)
        .await
        .expect("retirement did not finish after releasing its reader");
    let other_guard = store.retire_activity_readers("chat").await;
    drop(guard);
    assert_eq!(
        store
            .last_run_outcome("chat", &view)
            .await
            .unwrap_err()
            .to_string(),
        "Ledger activity read was retired",
        "the second retirement still fences admission"
    );
    assert_eq!(
        queued.await.unwrap(),
        None,
        "other chat keeps its captured head"
    );
    drop(pin);
    store.close_chat_for_test("chat").await.unwrap();
    assert!(
        !root.path().join("chat/ledger-v4.sqlite-wal").exists(),
        "no SQLite handle remains"
    );
    store.delete_chat_for_test("chat").await.unwrap();
    assert!(!root.path().join("chat").exists());
    assert!(store.last_run_outcome("chat", &view).await.is_err());
    assert!(
        !root.path().join("chat").exists(),
        "a fenced read cannot reopen storage"
    );
    drop(other_guard);

    let _pin = store.pin_chat_for_test("chat").await.unwrap();
    store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: Some(view.clone()),
                content_start_ordinal: 1,
                rows: &[finished_draft()],
            },
        )
        .unwrap();
    assert_eq!(
        store.last_run_outcome("chat", &view).await.unwrap(),
        Some(ChatRunOutcome::Finished)
    );
}

#[tokio::test]
async fn sealing_activity_joins_dropped_reads_even_after_a_dropped_seal_waiter() {
    tokio::task::LocalSet::new()
        .run_until(check_seal_joins_dropped_reads())
        .await;
}

async fn check_seal_joins_dropped_reads() {
    let (root, store, view, pin) = paged_activity_fixture().await;
    let mut gate = hold_activity_between_pages(&store);
    let mut read = Box::pin(store.last_run_outcome("chat", &view));
    wait_until_activity_holds(&mut gate, read.as_mut()).await;
    drop(read);

    let mut seal = Box::pin(store.seal_activity_readers());
    assert!(
        futures::poll!(&mut seal).is_pending(),
        "dropped read still owns a handle"
    );
    drop(seal);
    let mut seal = Box::pin(store.seal_activity_readers());
    assert!(
        futures::poll!(&mut seal).is_pending(),
        "dropped waiter must not lose the join"
    );
    assert_eq!(
        store
            .last_run_outcome("chat", &view)
            .await
            .unwrap_err()
            .to_string(),
        "Ledger activity is closed"
    );
    gate.release();
    tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, seal)
        .await
        .expect("seal did not finish after releasing its reader");
    drop(pin);
    store.close_for_test().await.unwrap();
    assert!(!root.path().join("chat/ledger-v4.sqlite-wal").exists());
}

#[cfg(target_os = "linux")]
fn open_ledger_descriptors(directory: &std::path::Path) -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter(|target| target.starts_with(directory))
        .count()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sealing_joins_dropped_readers_only_after_their_connections_close() {
    tokio::task::LocalSet::new()
        .run_until(check_seal_waits_for_connections())
        .await;
}

#[cfg(target_os = "linux")]
async fn check_seal_waits_for_connections() {
    let (root, store, view, pin) = paged_activity_fixture().await;
    let ledger = std::fs::canonicalize(root.path().join("chat")).unwrap();
    let writer = open_ledger_descriptors(&ledger);
    let mut gate = hold_activity_between_pages(&store);
    let mut active = Box::pin(store.last_run_outcome("chat", &view));
    wait_until_activity_holds(&mut gate, active.as_mut()).await;
    assert!(open_ledger_descriptors(&ledger) > writer);
    let mut queued = Box::pin(store.last_run_outcome("chat", &view));
    assert!(futures::poll!(queued.as_mut()).is_pending());
    drop(queued);
    drop(active);

    let mut seal = Box::pin(store.seal_activity_readers());
    assert!(
        futures::poll!(&mut seal).is_pending(),
        "seal returned while the reader still owned a connection"
    );
    gate.release();
    tokio::time::timeout(ACTIVITY_TEST_TIMEOUT, seal)
        .await
        .expect("seal did not finish after releasing its reader");
    let after_seal = open_ledger_descriptors(&ledger);
    if after_seal != writer {
        assert_eq!(after_seal, writer + 1, "unexpected ledger descriptors");
        let _reopened = Connection::open_with_flags(
            ledger.join("ledger-v4.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            open_ledger_descriptors(&ledger),
            after_seal,
            "a joined reader still owns a connection"
        );
    }
    drop(pin);
    store.close_for_test().await.unwrap();
    assert_eq!(open_ledger_descriptors(&ledger), 0);
}
