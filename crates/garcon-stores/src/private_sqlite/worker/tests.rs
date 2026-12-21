use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::{Arc, mpsc::sync_channel},
    task::Poll,
    time::Duration,
};

use rusqlite::Connection;
use tokio::{
    sync::{Semaphore, oneshot},
    task::LocalSet,
};

use super::*;

const BOUND: Duration = Duration::from_secs(10);

async fn pending<F: Future>(mut operation: Pin<&mut F>) {
    poll_fn(move |context| {
        assert!(operation.as_mut().poll(context).is_pending());
        Poll::Ready(())
    })
    .await;
}

fn database() -> Option<(Connection, ())> {
    let db = Connection::open_in_memory().unwrap();
    db.execute("CREATE TABLE changes (n INTEGER)", []).unwrap();
    Some((db, ()))
}

#[tokio::test]
async fn full_normal_quota_cancels_before_admission_and_dropped_write_still_settles_in_fifo() {
    LocalSet::new()
        .run_until(async {
            use std::{cell::RefCell, rc::Rc};
            let revisions = Rc::new(RefCell::new(Vec::new()));
            let recorded = revisions.clone();
            let (worker, ready) = Worker::open(
                "test-sqlite",
                (1, 1),
                database,
                |_| true,
                move |revision| recorded.borrow_mut().push(revision),
            )
            .await
            .unwrap();
            assert_eq!(ready, Some(()));
            let request = CancellationToken::new();
            let (entered, held) = oneshot::channel();
            let (release, released) = sync_channel(1);
            let first = worker.reserve(Class::Normal, &request).await.unwrap();
            let mut write = Box::pin(first.call(move |db| {
                let tx = db.unchecked_transaction().unwrap();
                tx.execute("INSERT INTO changes VALUES (1)", []).unwrap();
                entered.send(()).unwrap();
                released.recv_timeout(BOUND).unwrap();
                tx.commit().unwrap();
                ((), Some(1))
            }));
            pending(write.as_mut()).await;
            tokio::time::timeout(BOUND, held).await.unwrap().unwrap();
            assert!(
                revisions.borrow().is_empty(),
                "no publication before commit"
            );
            drop(write);

            let cancel = CancellationToken::new();
            let mut refused = Box::pin(worker.reserve(Class::Normal, &cancel));
            pending(refused.as_mut()).await;
            cancel.cancel();
            assert!(matches!(refused.await, Err(Refused::Cancelled)));
            let second = worker.reserve(Class::Lifecycle, &request).await.unwrap();
            let mut write = Box::pin(second.call(|db| {
                db.execute("INSERT INTO changes VALUES (2)", []).unwrap();
                ((), Some(2))
            }));
            pending(write.as_mut()).await;
            drop(write);
            release.send(()).unwrap();
            let read = worker.reserve(Class::Normal, &request).await.unwrap();
            let read = read.call(|db| {
                let count = db
                    .query_row("SELECT count(*) FROM changes", [], |row| {
                        row.get::<_, i32>(0)
                    })
                    .unwrap();
                (count, None)
            });
            assert_eq!(tokio::time::timeout(BOUND, read).await.unwrap().unwrap(), 2);
            assert_eq!(*revisions.borrow(), [1, 2]);
            worker.close().await;
        })
        .await;
}

#[tokio::test]
async fn submit_admits_before_poll_and_retains_the_delivery_guard_for_a_dropped_reply() {
    LocalSet::new()
        .run_until(async {
            let bytes = Arc::new(Semaphore::new(1));
            let delivery_guard = bytes.clone().try_acquire_owned().unwrap();
            let (published, publication) = oneshot::channel();
            let mut published = Some(published);
            let observed_bytes = bytes.clone();
            let (worker, _) = Worker::open(
                "test-sqlite",
                (1, 0),
                database,
                |_| true,
                move |()| {
                    let _ = published
                        .take()
                        .unwrap()
                        .send(observed_bytes.available_permits());
                },
            )
            .await
            .unwrap();
            let sealed = worker.sealed().clone();
            let permit = worker
                .reserve(Class::Normal, &CancellationToken::new())
                .await
                .unwrap();
            let (entered, held) = oneshot::channel();
            let (release, released) = sync_channel(1);
            let reply = permit
                .submit(
                    move |db| {
                        let tx = db.unchecked_transaction().unwrap();
                        tx.execute("INSERT INTO changes VALUES (1)", []).unwrap();
                        entered.send(()).unwrap();
                        released.recv_timeout(BOUND).unwrap();
                        tx.commit().unwrap();
                        ((), Some(()))
                    },
                    Some(delivery_guard),
                )
                .unwrap();
            drop(reply);
            tokio::time::timeout(BOUND, held).await.unwrap().unwrap();
            assert_eq!(bytes.available_permits(), 0);
            release.send(()).unwrap();
            assert_eq!(
                tokio::time::timeout(BOUND, publication)
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
            worker.close().await;
            assert!(sealed.is_cancelled() && worker.is_sealed());
            assert_eq!(bytes.available_permits(), 1);
        })
        .await;
}

#[tokio::test]
async fn panicking_job_rolls_back_and_fences_the_worker_before_reopen() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<crate::tickets::TicketDb>();
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("test.sqlite");
            let open_path = path.clone();
            let (worker, ready) = Worker::open(
                "test-sqlite",
                (1, 0),
                move || {
                    let db = Connection::open(open_path).unwrap();
                    db.execute("CREATE TABLE changes (n INTEGER)", []).unwrap();
                    Some((db, ()))
                },
                |_| true,
                |(): ()| panic!("nothing committed"),
            )
            .await
            .unwrap();
            assert_eq!(ready, Some(()));
            let request = CancellationToken::new();
            let result = worker
                .reserve(Class::Normal, &request)
                .await
                .unwrap()
                .call::<()>(|db| {
                    let tx = db.unchecked_transaction().unwrap();
                    tx.execute("INSERT INTO changes VALUES (1)", []).unwrap();
                    panic!("synthetic failure before commit");
                })
                .await;
            assert!(matches!(result, Err(Refused::Closed)));
            assert!(matches!(
                worker.reserve(Class::Normal, &request).await,
                Err(Refused::Closed)
            ));
            worker.close().await;
            let reopened = Connection::open(path).unwrap();
            let count: i32 = reopened
                .query_row("SELECT count(*) FROM changes", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 0);
        })
        .await;
}

#[tokio::test]
async fn panicking_publication_does_not_hide_the_commit_or_block_later_jobs() {
    LocalSet::new()
        .run_until(async {
            let (next, published) = oneshot::channel();
            let mut next = Some(next);
            let (worker, _) = Worker::open(
                "test-sqlite",
                (1, 0),
                database,
                |_| true,
                move |revision| {
                    assert_ne!(revision, 1, "synthetic post-commit publication panic");
                    next.take().unwrap().send(revision).unwrap();
                },
            )
            .await
            .unwrap();
            let request = CancellationToken::new();
            worker
                .reserve(Class::Normal, &request)
                .await
                .unwrap()
                .call(|db| {
                    db.execute("INSERT INTO changes VALUES (1)", []).unwrap();
                    ((), Some(1))
                })
                .await
                .unwrap();
            let count = worker
                .reserve(Class::Normal, &request)
                .await
                .unwrap()
                .call(|db| {
                    let count = db
                        .query_row("SELECT count(*) FROM changes", [], |row| {
                            row.get::<_, i32>(0)
                        })
                        .unwrap();
                    (count, Some(2))
                })
                .await
                .unwrap();
            assert_eq!(count, 1);
            assert_eq!(
                tokio::time::timeout(BOUND, published)
                    .await
                    .unwrap()
                    .unwrap(),
                2
            );
            worker.close().await;
        })
        .await;
}
