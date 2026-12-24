use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc::sync_channel,
    },
    time::Duration,
};

use tokio::task::LocalSet;

use super::*;

const BOUND: Duration = Duration::from_secs(10);
const NAME: &str = "owned-worker-test";

fn unit() -> Option<((), ())> {
    Some(((), ()))
}

fn closes_cleanly<R>(_: R) -> io::Result<()> {
    Ok(())
}

#[tokio::test]
async fn admission_is_bounded_per_pool_and_cancellable_before_admission() {
    LocalSet::new()
        .run_until(async {
            let (worker, ready) = OwnedWorker::open(
                NAME,
                &[1, 1],
                || Some((AtomicUsize::new(0), ())),
                |_| true,
                closes_cleanly,
                |(): ()| {},
            )
            .await
            .unwrap();
            assert_eq!(ready, Some(()));
            let request = CancellationToken::new();
            let held = worker.reserve(0, &request).await.unwrap();
            let cancel = CancellationToken::new();
            let mut waiting = Box::pin(worker.reserve(0, &cancel));
            assert!(futures::poll!(&mut waiting).is_pending());
            let other_pool = worker.reserve(1, &request).await.unwrap();
            cancel.cancel();
            assert!(matches!(waiting.await, Err(Refused::Cancelled)));
            assert!(matches!(
                worker.reserve(2, &request).await,
                Err(Refused::Closed)
            ));

            let before = held.call(|count| (count.fetch_add(1, SeqCst), None)).await;
            assert_eq!(before.unwrap(), 0);
            let again = worker.reserve(0, &request).await.unwrap();
            drop(other_pool);
            assert_eq!(
                again
                    .call(|count| (count.load(SeqCst), None))
                    .await
                    .unwrap(),
                1
            );
            worker.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_job_fences_queued_work_and_still_closes_on_the_worker_thread() {
    LocalSet::new()
        .run_until(async {
            let (closed_on, closing) = sync_channel(1);
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[2],
                unit,
                |_| true,
                move |()| {
                    closed_on
                        .send(thread::current().name().map(str::to_owned))
                        .unwrap();
                    Ok(())
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            let request = CancellationToken::new();
            let (release, released) = sync_channel::<()>(1);
            let panicking = worker
                .reserve(0, &request)
                .await
                .unwrap()
                .submit::<()>(
                    move |_| {
                        released.recv_timeout(BOUND).unwrap();
                        panic!("synthetic job panic");
                    },
                    None::<()>,
                )
                .unwrap();
            let queued = worker
                .reserve(0, &request)
                .await
                .unwrap()
                .submit(|_| ((), None), None::<()>)
                .unwrap();
            release.send(()).unwrap();

            assert!(matches!(panicking.await, Err(Refused::Closed)));
            assert!(matches!(queued.await, Err(Refused::Closed)));
            assert!(worker.is_sealed());
            assert!(matches!(
                worker.reserve(0, &request).await,
                Err(Refused::Closed)
            ));
            assert_eq!(closing.recv_timeout(BOUND).unwrap().as_deref(), Some(NAME));
            worker.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_unavailable_resource_delivers_its_reply_and_then_seals() {
    LocalSet::new()
        .run_until(async {
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                || Some((AtomicBool::new(true), ())),
                |available: &AtomicBool| available.load(SeqCst),
                closes_cleanly,
                |(): ()| {},
            )
            .await
            .unwrap();
            let reply = worker
                .reserve(0, &CancellationToken::new())
                .await
                .unwrap()
                .call(|available| {
                    available.store(false, SeqCst);
                    (7, None)
                })
                .await;
            assert_eq!(reply.unwrap(), 7);
            assert!(worker.is_sealed());
            worker.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_availability_check_seals_and_still_reports_the_close() {
    LocalSet::new()
        .run_until(async {
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| panic!("synthetic availability panic"),
                |()| Err(io::Error::other("synthetic close failure")),
                |(): ()| {},
            )
            .await
            .unwrap();
            let reply = worker
                .reserve(0, &CancellationToken::new())
                .await
                .unwrap()
                .call(|_| (7, None))
                .await;
            assert_eq!(reply.unwrap(), 7);
            assert!(worker.is_sealed());
            assert_eq!(
                worker.close().await.unwrap_err().to_string(),
                "synthetic close failure"
            );
        })
        .await;
}

#[tokio::test]
async fn close_returns_the_result_of_closing_on_the_worker_thread() {
    LocalSet::new()
        .run_until(async {
            let (failing, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                |()| {
                    Err(io::Error::other(format!(
                        "closed on {}",
                        thread::current().name().unwrap_or_default()
                    )))
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            assert_eq!(
                failing.close().await.unwrap_err().to_string(),
                format!("closed on {NAME}")
            );

            let (panicking, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                |()| panic!("synthetic close panic"),
                |(): ()| {},
            )
            .await
            .unwrap();
            assert_eq!(
                panicking.close().await.unwrap_err().to_string(),
                format!("{NAME} panicked closing its resource")
            );
        })
        .await;
}

#[tokio::test]
async fn every_closer_sees_a_failed_close() {
    LocalSet::new()
        .run_until(async {
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                |()| Err(io::Error::other("synthetic close failure")),
                |(): ()| {},
            )
            .await
            .unwrap();
            let (first, second) = tokio::join!(worker.close(), worker.close());
            for outcome in [first, second, worker.close().await] {
                assert_eq!(outcome.unwrap_err().to_string(), "synthetic close failure");
            }
        })
        .await;
}

#[tokio::test]
async fn a_failed_open_seals_without_a_resource_to_close() {
    LocalSet::new()
        .run_until(async {
            let (worker, ready) = OwnedWorker::<(), ()>::open(
                NAME,
                &[1],
                || None::<((), ())>,
                |_| true,
                |()| panic!("nothing was opened"),
                |()| {},
            )
            .await
            .unwrap();
            assert_eq!(ready, None);
            assert!(matches!(
                worker.reserve(0, &CancellationToken::new()).await,
                Err(Refused::Closed)
            ));
            worker.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn closing_joins_the_worker_off_the_loop() {
    LocalSet::new()
        .run_until(async {
            let (entered, closing) = oneshot::channel();
            let (release, released) = sync_channel::<()>(1);
            let closed = Arc::new(AtomicBool::new(false));
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                {
                    let closed = closed.clone();
                    move |()| {
                        entered.send(()).unwrap();
                        released.recv_timeout(BOUND).unwrap();
                        closed.store(true, SeqCst);
                        Ok(())
                    }
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            let mut close = Box::pin(worker.close());
            assert!(futures::poll!(&mut close).is_pending());
            tokio::time::timeout(BOUND, closing).await.unwrap().unwrap();
            assert!(futures::poll!(&mut close).is_pending());
            assert!(!closed.load(SeqCst));
            release.send(()).unwrap();
            tokio::time::timeout(BOUND, close).await.unwrap().unwrap();
            assert!(closed.load(SeqCst));
        })
        .await;
}

#[tokio::test]
async fn dropping_the_worker_joins_its_close_before_returning() {
    LocalSet::new()
        .run_until(async {
            let closed = Arc::new(AtomicBool::new(false));
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                {
                    let closed = closed.clone();
                    move |()| {
                        thread::sleep(Duration::from_millis(100));
                        closed.store(true, SeqCst);
                        Ok(())
                    }
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            drop(worker);
            assert!(closed.load(SeqCst));
        })
        .await;
}

#[tokio::test]
async fn detaching_returns_at_once_and_releases_custody_only_after_closing() {
    LocalSet::new()
        .run_until(async {
            let custody = Arc::new(tokio::sync::Mutex::new(()));
            let held = custody.clone().lock_owned().await;
            let (release, released) = sync_channel::<()>(1);
            let closed = Arc::new(AtomicBool::new(false));
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                {
                    let closed = closed.clone();
                    move |()| {
                        released.recv_timeout(BOUND).unwrap();
                        closed.store(true, SeqCst);
                        drop(held);
                        Ok(())
                    }
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            let sealed = worker.sealed().clone();
            worker.detach_without_joining();
            assert!(sealed.is_cancelled());
            assert!(!closed.load(SeqCst));
            let mut reacquire = Box::pin(custody.clone().lock_owned());
            assert!(futures::poll!(&mut reacquire).is_pending());
            release.send(()).unwrap();
            tokio::time::timeout(BOUND, reacquire).await.unwrap();
            assert!(closed.load(SeqCst));
        })
        .await;
}

#[tokio::test]
async fn a_detached_worker_releases_custody_after_a_panicking_job_and_close() {
    LocalSet::new()
        .run_until(async {
            let custody = Arc::new(tokio::sync::Mutex::new(()));
            let held = custody.clone().lock_owned().await;
            let (worker, _) = OwnedWorker::open(
                NAME,
                &[1],
                unit,
                |_| true,
                move |()| {
                    let _held = held;
                    panic!("synthetic close panic")
                },
                |(): ()| {},
            )
            .await
            .unwrap();
            let (entered, entering) = oneshot::channel();
            let (release, released) = sync_channel::<()>(1);
            let job = worker
                .reserve(0, &CancellationToken::new())
                .await
                .unwrap()
                .submit::<()>(
                    move |_| {
                        entered.send(()).unwrap();
                        released.recv_timeout(BOUND).unwrap();
                        panic!("synthetic job panic");
                    },
                    None::<()>,
                )
                .unwrap();
            tokio::time::timeout(BOUND, entering)
                .await
                .unwrap()
                .unwrap();
            worker.detach_without_joining();
            release.send(()).unwrap();
            assert!(matches!(job.await, Err(Refused::Closed)));
            tokio::time::timeout(BOUND, custody.lock_owned())
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelling_a_detaching_open_returns_at_once_and_still_closes() {
    LocalSet::new()
        .run_until(async {
            let custody = Arc::new(tokio::sync::Mutex::new(()));
            let held = custody.clone().lock_owned().await;
            let (entered, entering) = oneshot::channel();
            let (release, released) = sync_channel::<()>(1);
            let mut opening = Box::pin(OwnedWorker::<(), ()>::open_detaching(
                NAME,
                &[1],
                move || {
                    entered.send(()).unwrap();
                    released.recv_timeout(BOUND).unwrap();
                    Some(((), ()))
                },
                |_| true,
                move |()| {
                    drop(held);
                    Ok(())
                },
                |()| {},
            ));
            tokio::select! {
                _ = &mut opening => panic!("the open settled while its resource was held"),
                reached = entering => reached.unwrap(),
            }
            drop(opening);
            let mut reacquire = Box::pin(custody.clone().lock_owned());
            assert!(futures::poll!(&mut reacquire).is_pending());
            release.send(()).unwrap();
            tokio::time::timeout(BOUND, reacquire).await.unwrap();
        })
        .await;
}

fn held_close(
    closed: &Arc<AtomicBool>,
) -> (
    impl FnOnce(()) -> io::Result<()> + Send + 'static,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::SyncSender<()>,
) {
    let (entered, entering) = sync_channel(1);
    let (release, released) = sync_channel::<()>(1);
    let closed = closed.clone();
    let close = move |()| {
        entered.send(()).unwrap();
        released.recv_timeout(BOUND).unwrap();
        closed.store(true, SeqCst);
        Ok(())
    };
    (close, entering, release)
}

fn release_after_entry(
    entering: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::SyncSender<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        entering.recv_timeout(BOUND).unwrap();
        thread::sleep(Duration::from_millis(200));
        release.send(()).unwrap();
    })
}

#[tokio::test]
async fn concurrent_closes_both_return_only_after_the_resource_is_closed() {
    LocalSet::new()
        .run_until(async {
            let closed = Arc::new(AtomicBool::new(false));
            let (close, entering, release) = held_close(&closed);
            let (worker, _) = OwnedWorker::open(NAME, &[1], unit, |_| true, close, |(): ()| {})
                .await
                .unwrap();
            let releaser = release_after_entry(entering, release);
            let observed = |result: io::Result<()>| {
                result.unwrap();
                closed.load(SeqCst)
            };
            let (first, second) = tokio::join!(async { observed(worker.close().await) }, async {
                observed(worker.close().await)
            },);
            assert!(first && second);
            releaser.join().unwrap();
        })
        .await;
}

#[tokio::test]
async fn dropping_a_joined_worker_after_a_cancelled_close_waits_for_the_close() {
    LocalSet::new()
        .run_until(async {
            let closed = Arc::new(AtomicBool::new(false));
            let (close, entering, release) = held_close(&closed);
            let (entered, reached) = sync_channel(1);
            let (worker, _) = OwnedWorker::open(NAME, &[1], unit, |_| true, close, |(): ()| {})
                .await
                .unwrap();
            let forward = thread::spawn(move || {
                entering.recv_timeout(BOUND).unwrap();
                entered.send(()).unwrap();
            });
            {
                let mut closing = Box::pin(worker.close());
                assert!(futures::poll!(&mut closing).is_pending());
                tokio::task::spawn_blocking(move || reached.recv_timeout(BOUND).unwrap())
                    .await
                    .unwrap();
            }
            let releaser = thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                release.send(()).unwrap();
            });
            drop(worker);
            assert!(closed.load(SeqCst));
            forward.join().unwrap();
            releaser.join().unwrap();
        })
        .await;
}
