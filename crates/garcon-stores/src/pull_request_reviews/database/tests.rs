use std::{
    cell::RefCell, error::Error, future::poll_fn, pin::Pin, rc::Rc, task::Poll, time::Duration,
};

use garcon_base::errors::is_abort_error;
use garcon_interface::domain_error::as_domain_error;
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use super::*;
use crate::pull_request_reviews::test_fixtures::{pending_scan, repository};

const BOUND: Duration = Duration::from_secs(10);

async fn assert_pending<T>(mut future: Pin<&mut impl Future<Output = T>>) {
    poll_fn(move |cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
}

async fn db(path: &Path) -> ReviewDb {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ReviewDb>();
    let (db, ready) = timeout(BOUND, ReviewDb::open(path, 1_900_000_000_000, |_| {}))
        .await
        .unwrap()
        .unwrap();
    assert!(ready.is_some());
    db
}

#[tokio::test]
async fn only_the_open_given_fault_options_is_refused() {
    LocalSet::new()
        .run_until(async {
            let faulted = tempfile::tempdir().unwrap();
            let healthy = tempfile::tempdir().unwrap();
            let options = super::super::store::ReviewStoreTestOptions {
                after_database_open: Some(Box::new(|| Err("Synthetic open failure".into()))),
                ..Default::default()
            };
            let (refused, opened) = timeout(BOUND, async {
                tokio::join!(
                    ReviewDb::open_with_options(faulted.path(), 1_900_000_000_000, |_| {}, options),
                    ReviewDb::open(healthy.path(), 1_900_000_000_000, |_| {}),
                )
            })
            .await
            .unwrap();
            let (refused, failed_ready) = refused.unwrap();
            let (opened, ready) = opened.unwrap();
            assert!(failed_ready.is_none());
            assert_eq!(ready.unwrap().revision, 0);
            refused.close().await;
            opened.close().await;
        })
        .await;
}

fn assert_unavailable(error: impl Into<Box<dyn Error>>) {
    let error: Box<dyn Error> = error.into();
    let error = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        error.code,
        ErrorCode::PULL_REQUEST_REVIEW_STORAGE_UNAVAILABLE
    );
    assert_eq!(error.status, 503);
}

#[tokio::test]
async fn two_run_lifecycle_credits_cannot_consume_the_two_removal_credits() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let db = db(workspace.path()).await;
            let cancel = CancellationToken::new();
            let mut normal = Vec::new();
            for _ in 0..28 {
                normal.push(
                    db.reserve_public(NormalPayload::Small, &cancel)
                        .await
                        .unwrap(),
                );
            }
            let mut extra_normal = Box::pin(db.reserve_public(NormalPayload::Small, &cancel));
            assert_pending(extra_normal.as_mut()).await;

            let run_a = db.reserve_run_lifecycle().await.unwrap();
            let run_b = db.reserve_run_lifecycle().await.unwrap();
            let mut extra_run = Box::pin(db.reserve_run_lifecycle());
            assert_pending(extra_run.as_mut()).await;
            let remove_a = timeout(BOUND, db.reserve_removal())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let remove_b = timeout(BOUND, db.reserve_removal())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let mut extra_remove = Box::pin(db.reserve_removal());
            assert_pending(extra_remove.as_mut()).await;

            drop(remove_a);
            let settled_remove = timeout(BOUND, extra_remove)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_pending(extra_run.as_mut()).await;
            release_and_read(settled_remove).await;
            drop(remove_b);
            drop(run_a);
            release_and_read(timeout(BOUND, extra_run).await.unwrap().unwrap()).await;
            drop(run_b);
            drop(extra_normal);
            drop(normal);
            db.close().await;
        })
        .await;
}

async fn release_and_read(permit: ReviewPermit) {
    let read = permit.read(PullRequestReviewStore::revision).unwrap();
    assert_eq!(timeout(BOUND, read).await.unwrap().unwrap(), 0);
}

#[tokio::test]
async fn bytes_are_held_until_publication_even_when_the_reply_is_abandoned() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let published = Rc::new(RefCell::new(Vec::new()));
            let (db, ready) = ReviewDb::open(workspace.path(), 1_900_000_000_000, {
                let published = published.clone();
                move |commit| published.borrow_mut().push(commit.revision)
            })
            .await
            .unwrap();
            assert_eq!(ready.unwrap().revision, 0);
            let (entered, hold) = oneshot::channel();
            let (release, held) = std::sync::mpsc::sync_channel(1);
            let cancel = CancellationToken::new();
            let abandoned = db
                .reserve_public(NormalPayload::Large(24 * 1024 * KIB), &cancel)
                .await
                .unwrap()
                .write(move |store| {
                    store.insert_repository(&repository("repo"), &pending_scan(), &[])?;
                    entered.send(()).unwrap();
                    held.recv_timeout(BOUND).map_err(Box::<dyn Error>::from)?;
                    store.revision()
                })
                .unwrap();
            timeout(BOUND, hold).await.unwrap().unwrap();
            drop(abandoned);
            let fitting = db
                .reserve_public(NormalPayload::Large(8 * 1024 * KIB), &cancel)
                .await
                .unwrap();
            let mut next =
                Box::pin(db.reserve_public(NormalPayload::Large(9 * 1024 * KIB), &cancel));
            assert_pending(next.as_mut()).await;
            drop(fitting);
            assert_pending(next.as_mut()).await;
            assert!(published.borrow().is_empty());
            release.send(()).unwrap();
            let next = timeout(BOUND, next).await.unwrap().unwrap();
            assert_eq!(*published.borrow(), [1]);
            let revision = next
                .write(|store| {
                    store.delete_repository("repo")?;
                    store.revision()
                })
                .unwrap()
                .await
                .unwrap();
            assert_eq!(revision, 2);
            assert_eq!(*published.borrow(), [1, 2]);
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn request_cancellation_and_worker_loss_wake_parked_byte_waiters() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let db = db(workspace.path()).await;
            let signal = CancellationToken::new();
            let oversized = db
                .reserve_public(NormalPayload::Large(40 * 1024 * KIB), &signal)
                .await
                .unwrap();
            let mut cancelled = Box::pin(db.reserve_public(NormalPayload::Snapshot, &signal));
            assert_pending(cancelled.as_mut()).await;
            signal.cancel();
            let cancelled: Box<dyn Error> = timeout(BOUND, cancelled)
                .await
                .unwrap()
                .err()
                .unwrap()
                .into();
            assert!(is_abort_error(cancelled.as_ref()));

            let mut sealed = Box::pin(db.reserve_settlement(NormalPayload::Snapshot));
            assert_pending(sealed.as_mut()).await;
            let failure = db
                .reserve_run_lifecycle()
                .await
                .unwrap()
                .read::<()>(|_| panic!("synthetic database job panic"))
                .unwrap();
            assert_unavailable(timeout(BOUND, failure).await.unwrap().unwrap_err());
            assert_unavailable(timeout(BOUND, sealed).await.unwrap().err().unwrap());
            assert!(db.is_sealed());
            drop(oversized);
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn run_credit_outlives_publication_until_the_lifecycle_slot_is_returned() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let (published, mut witness) = tokio::sync::mpsc::unbounded_channel();
            let (db, ready) = ReviewDb::open(workspace.path(), 1_900_000_000_000, move |commit| {
                published.send(commit.revision).unwrap();
            })
            .await
            .unwrap();
            assert!(ready.is_some());
            let mut replies = Vec::new();
            for _ in 0..2 {
                let permit = db.reserve_run_lifecycle().await.unwrap();
                replies.push(
                    permit
                        .submit(|store| {
                            let revision = store.revision().unwrap();
                            (
                                Ok(()),
                                Some(ReviewCommit {
                                    revision,
                                    references: None,
                                    defer_scan_invalidation: false,
                                }),
                            )
                        })
                        .unwrap(),
                );
            }
            for _ in 0..2 {
                assert_eq!(timeout(BOUND, witness.recv()).await.unwrap(), Some(0));
            }
            let mut third = Box::pin(db.reserve_run_lifecycle());
            assert_pending(third.as_mut()).await;
            let remove_a = db.reserve_removal().await.unwrap().unwrap();
            let remove_b = db.reserve_removal().await.unwrap().unwrap();
            drop(replies.pop().unwrap());
            release_and_read(timeout(BOUND, third).await.unwrap().unwrap()).await;
            drop(remove_a);
            drop(remove_b);
            drop(replies);
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn public_stop_wakes_a_large_waiter_before_the_worker_seals() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let db = db(workspace.path()).await;
            let request = CancellationToken::new();
            let oversized = db
                .reserve_public(NormalPayload::Large(40 * 1024 * KIB), &request)
                .await
                .unwrap();
            let mut large = Box::pin(db.reserve_public(NormalPayload::Snapshot, &request));
            assert_pending(large.as_mut()).await;
            let small = timeout(BOUND, db.reserve_public(NormalPayload::Small, &request))
                .await
                .unwrap()
                .unwrap();
            let run = timeout(BOUND, db.reserve_run_lifecycle())
                .await
                .unwrap()
                .unwrap();
            release_and_read(small).await;
            release_and_read(run).await;
            db.stop_public();
            assert_unavailable(timeout(BOUND, large).await.unwrap().err().unwrap());
            assert!(!db.is_sealed());
            drop(oversized);
            let established = timeout(BOUND, db.reserve_settlement(NormalPayload::Snapshot))
                .await
                .unwrap()
                .unwrap();
            release_and_read(established).await;
            db.close().await;
        })
        .await;
}
