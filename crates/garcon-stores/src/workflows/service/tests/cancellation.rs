use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    time::Duration,
};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::support::{Harness, pending};
use crate::{
    private_sqlite::worker::Class,
    workflows::{
        errors::{self, WorkflowStoreErrorKind},
        service::NORMAL_CAPACITY,
        store::{WorkflowCommit, WorkflowStoreOptions},
    },
};

#[test]
fn cancelled_admission_returns_cancelled_and_keeps_storage_available() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let signal = CancellationToken::new();
        signal.cancel();
        let result = harness
            .journal
            .read_cancellable(&signal, |_, _| Ok(7u32))
            .await;
        assert_eq!(result.unwrap_err().kind, WorkflowStoreErrorKind::Cancelled);
        assert_eq!(harness.journal.revision(), 0);
        assert!(harness.journal.is_available());
        assert_eq!(
            harness
                .journal
                .read_cancellable(&CancellationToken::new(), |_, _| Ok(7u32))
                .await
                .unwrap(),
            7
        );
    });
}

#[test]
fn cancellation_while_queued_refuses_admission_and_releases_capacity() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let held = CancellationToken::new();
        let mut permits = Vec::new();
        for _ in 0..NORMAL_CAPACITY {
            permits.push(
                harness
                    .journal
                    .worker
                    .reserve(Class::Normal, &held)
                    .await
                    .unwrap(),
            );
        }
        let signal = CancellationToken::new();
        let ran = Arc::new(AtomicBool::new(false));
        let observed = ran.clone();
        let mut read = Box::pin(harness.journal.read_cancellable(&signal, move |_, _| {
            observed.store(true, Ordering::SeqCst);
            Ok(1u32)
        }));
        pending(read.as_mut()).await;
        signal.cancel();
        assert_eq!(
            read.await.unwrap_err().kind,
            WorkflowStoreErrorKind::Cancelled
        );
        assert!(!ran.load(Ordering::SeqCst));
        drop(permits);
        assert_eq!(
            harness
                .journal
                .read_cancellable(&CancellationToken::new(), |_, _| Ok(2u32))
                .await
                .unwrap(),
            2
        );
        assert!(harness.journal.is_available());
    });
}

#[test]
fn cancellation_on_worker_entry_skips_the_read_and_keeps_storage_available() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = sync_channel(1);
        let held = harness
            .journal
            .worker
            .reserve(Class::Normal, &CancellationToken::new())
            .await
            .unwrap()
            .submit(
                move |_| {
                    let _ = entered_tx.send(());
                    release_rx.recv().unwrap();
                    ((), None::<WorkflowCommit>)
                },
                None::<()>,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), entered_rx)
            .await
            .unwrap()
            .unwrap();
        let signal = CancellationToken::new();
        let ran = Arc::new(AtomicBool::new(false));
        let observed = ran.clone();
        let mut read = Box::pin(harness.journal.read_cancellable(&signal, move |_, _| {
            observed.store(true, Ordering::SeqCst);
            Ok(3u32)
        }));
        pending(read.as_mut()).await;
        signal.cancel();
        release_tx.send(()).unwrap();
        assert_eq!(
            read.await.unwrap_err().kind,
            WorkflowStoreErrorKind::Cancelled
        );
        assert!(!ran.load(Ordering::SeqCst));
        let _ = held.await;
        assert_eq!(harness.journal.revision(), 0);
        assert!(harness.journal.is_available());
    });
}

#[test]
fn cancellation_during_the_read_discards_the_snapshot_without_closing_storage() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let signal = CancellationToken::new();
        let inner = signal.clone();
        let result = harness
            .journal
            .read_cancellable(&signal, move |_, _| {
                inner.cancel();
                Ok(5u32)
            })
            .await;
        assert_eq!(result.unwrap_err().kind, WorkflowStoreErrorKind::Cancelled);
        let cancelled = harness
            .journal
            .read_cancellable::<u32>(&CancellationToken::new(), |_, _| Err(errors::cancelled()))
            .await;
        assert_eq!(
            cancelled.unwrap_err().kind,
            WorkflowStoreErrorKind::Cancelled
        );
        assert!(harness.journal.is_available());
        assert_eq!(
            harness
                .journal
                .read_cancellable(&CancellationToken::new(), |_, _| Ok(6u32))
                .await
                .unwrap(),
            6
        );
    });
}

#[test]
fn dropping_the_read_receiver_settles_the_job_and_releases_worker_capacity() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = sync_channel(1);
        let held = harness
            .journal
            .worker
            .reserve(Class::Normal, &CancellationToken::new())
            .await
            .unwrap()
            .submit(
                move |_| {
                    let _ = entered_tx.send(());
                    release_rx.recv().unwrap();
                    ((), None::<WorkflowCommit>)
                },
                None::<()>,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), entered_rx)
            .await
            .unwrap()
            .unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let observed = ran.clone();
        let signal = CancellationToken::new();
        let mut read = Box::pin(harness.journal.read_cancellable(&signal, move |_, _| {
            observed.store(true, Ordering::SeqCst);
            Ok(9u32)
        }));
        pending(read.as_mut()).await;
        drop(read);
        release_tx.send(()).unwrap();
        let _ = held.await;
        let permits = tokio::time::timeout(Duration::from_secs(10), async {
            let mut permits = Vec::new();
            for _ in 0..NORMAL_CAPACITY {
                permits.push(
                    harness
                        .journal
                        .worker
                        .reserve(Class::Normal, &CancellationToken::new())
                        .await
                        .unwrap(),
                );
            }
            permits
        })
        .await
        .unwrap();
        assert!(ran.load(Ordering::SeqCst));
        drop(permits);
        assert!(harness.journal.is_available());
    });
}

#[test]
fn closed_worker_refusal_stays_unavailable_when_cancelled() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        harness.journal.close().await;
        let signal = CancellationToken::new();
        signal.cancel();
        let result = harness
            .journal
            .read_cancellable(&signal, |_, _| Ok(1u32))
            .await;
        assert_eq!(
            result.unwrap_err().kind,
            WorkflowStoreErrorKind::Unavailable
        );
    });
}

#[test]
fn storage_failure_stays_unavailable_and_fenced() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let flag = armed.clone();
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_read: Some(Box::new(move || {
                if flag.load(Ordering::SeqCst) {
                    Err("Synthetic read failure".into())
                } else {
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
    )
    .unwrap();
    harness.block(async {
        armed.store(true, Ordering::SeqCst);
        let result = harness
            .journal
            .read_cancellable(&CancellationToken::new(), |_, _| Ok(1u32))
            .await;
        assert_eq!(
            result.unwrap_err().kind,
            WorkflowStoreErrorKind::Unavailable
        );
        assert!(!harness.journal.is_available());
        let read = harness.journal.definitions(None).await;
        assert_eq!(read.unwrap_err().kind, WorkflowStoreErrorKind::Unavailable);
    });
}

#[test]
fn sidebar_history_page_cancels_before_admission_and_reads_when_active() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.block(async {
        let signal = CancellationToken::new();
        signal.cancel();
        let cancelled = harness.journal.sidebar_history_page(&signal, 0).await;
        assert_eq!(
            cancelled.unwrap_err().kind,
            WorkflowStoreErrorKind::Cancelled
        );
        assert!(harness.journal.is_available());
        let snapshot = harness
            .journal
            .sidebar_history_page(&CancellationToken::new(), 0)
            .await
            .unwrap();
        assert_eq!(snapshot.revision, 0);
        assert!(snapshot.runs.is_empty());
        assert!(!snapshot.has_more_terminal);
    });
}
