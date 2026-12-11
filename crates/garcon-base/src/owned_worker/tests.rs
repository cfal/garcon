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
