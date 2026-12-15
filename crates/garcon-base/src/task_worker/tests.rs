use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread::ThreadId,
    time::Duration,
};

use super::*;
use crate::errors::base_error_metadata;

const LIMIT: Duration = Duration::from_secs(5);
type Worker = TaskWorker<Request, String, (ThreadId, Vec<String>)>;

fn busy_error(label: &str) -> Box<dyn Error> {
    io::Error::new(io::ErrorKind::WouldBlock, label.to_owned()).into()
}

struct DropThread(Option<oneshot::Sender<ThreadId>>);

impl Drop for DropThread {
    fn drop(&mut self) {
        if let Some(reply) = self.0.take() {
            let _ = reply.send(thread::current().id());
        }
    }
}

#[tokio::test]
async fn dropping_an_unpolled_or_rejected_job_releases_its_payload_off_core() {
    let worker = TaskWorker::new(
        "garcon-task-worker-test",
        "Synthetic task",
        busy_error,
        |(), _: Vec<DropThread>, _| Ok(()),
    );
    let (reply, unpolled_drop) = oneshot::channel();
    drop(worker.run((), vec![DropThread(Some(reply))], None));

    worker.close();
    let (reply, rejected_drop) = oneshot::channel();
    assert!(
        worker
            .run((), vec![DropThread(Some(reply))], None)
            .await
            .is_err()
    );
    for dropped in [unpolled_drop, rejected_drop] {
        assert_ne!(
            tokio::time::timeout(LIMIT, dropped).await.unwrap().unwrap(),
            thread::current().id()
        );
    }
}

#[tokio::test]
async fn discards_a_ready_retired_reply_off_core() {
    let (reply, result) = oneshot::channel();
    let result = RetireReply(result);
    let (notify, dropped) = oneshot::channel();
    let slots = Arc::new(Semaphore::new(2));
    reply
        .send(Completion {
            result: Ok(Ok(DropThread(Some(notify)))),
            _slots: (
                slots.clone().try_acquire_owned().unwrap(),
                slots.try_acquire_owned().unwrap(),
            ),
        })
        .ok()
        .expect("reply is ready before cancellation");
    drop(result);
    assert_ne!(
        tokio::time::timeout(LIMIT, dropped).await.unwrap().unwrap(),
        thread::current().id()
    );
}

#[derive(Debug, Clone, Copy)]
enum Request {
    Hold,
    Echo,
    Fail,
    Panic,
    ArmJobFault,
}

fn worker() -> Worker {
    TaskWorker::new(
        "garcon-task-worker-test",
        "Synthetic task",
        busy_error,
        |request, items, _| match request {
            Request::Hold => unreachable!(),
            Request::Echo => Ok((thread::current().id(), items)),
            Request::Fail => Err(TaskFailure {
                message: "synthetic task failure".into(),
                code: Some("SYNTHETIC".into()),
            }),
            Request::Panic => panic!("synthetic worker failure"),
            Request::ArmJobFault => {
                std::mem::forget(test_fault::arm_once("task_worker.job"));
                Ok((thread::current().id(), items))
            }
        },
    )
}

struct HeldWorker {
    worker: Worker,
    started: oneshot::Receiver<(ThreadId, CancellationToken)>,
    release: mpsc::Sender<()>,
    echoes: Arc<AtomicUsize>,
}

fn held_worker() -> HeldWorker {
    let (notify, started) = oneshot::channel();
    let (release, resume) = mpsc::channel();
    let notify = Mutex::new(Some(notify));
    let resume = Mutex::new(resume);
    let echoes = Arc::new(AtomicUsize::new(0));
    let worker = TaskWorker::new("garcon-task-worker-test", "Synthetic task", busy_error, {
        let echoes = echoes.clone();
        move |request, items, token| {
            if matches!(request, Request::Hold) {
                notify
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send((thread::current().id(), token.clone()))
                    .unwrap();
                resume.lock().unwrap().recv_timeout(LIMIT).unwrap();
                return Ok((thread::current().id(), vec!["retired result".into()]));
            }
            echoes.fetch_add(1, Ordering::SeqCst);
            Ok((thread::current().id(), items))
        }
    });
    HeldWorker {
        worker,
        started,
        release,
        echoes,
    }
}

#[tokio::test]
async fn starts_lazily_and_moves_typed_items_off_thread_without_copying() {
    let worker = worker();
    assert!(worker.thread.borrow().is_none());
    let core = thread::current().id();
    let input = vec!["synthetic payload".repeat(32_768)];
    let allocated = input[0].as_ptr();
    let (worker_id, output) = worker.run(Request::Echo, input, None).await.unwrap();
    assert_ne!(worker_id, core);
    assert_eq!(output[0].as_ptr(), allocated);
    assert_eq!(
        worker.run(Request::Echo, Vec::new(), None).await.unwrap().0,
        worker_id
    );
}

#[tokio::test]
async fn a_task_error_preserves_its_code_and_does_not_restart_the_thread() {
    let worker = worker();
    let (id, _) = worker.run(Request::Echo, vec![], None).await.unwrap();
    let error = worker.run(Request::Fail, vec![], None).await.unwrap_err();
    assert_eq!(error.to_string(), "synthetic task failure");
    assert_eq!(base_error_metadata(error.as_ref()).code, Some("SYNTHETIC"));
    assert_eq!(worker.run(Request::Echo, vec![], None).await.unwrap().0, id);
}

#[tokio::test]
async fn a_worker_panic_only_fails_its_active_job_and_queued_work_continues() {
    let worker = worker();
    let (id, _) = worker.run(Request::Echo, vec![], None).await.unwrap();
    let (failure, echo) = tokio::join!(
        worker.run(Request::Panic, vec![], None),
        worker.run(Request::Echo, vec!["next".into()], None),
    );
    assert_eq!(
        failure.unwrap_err().to_string(),
        "Synthetic task worker failed: synthetic worker failure"
    );
    let (successor, echo) = echo.unwrap();
    assert_ne!(id, successor);
    assert_eq!(echo, ["next"]);
}

#[tokio::test]
async fn a_job_fault_fails_that_job_and_a_fresh_thread_serves_the_next() {
    let worker = worker();
    let (armed, _) = worker
        .run(Request::ArmJobFault, vec![], None)
        .await
        .unwrap();
    assert_eq!(
        worker
            .run(Request::Echo, vec!["planted".into()], None)
            .await
            .unwrap_err()
            .to_string(),
        "Synthetic task worker failed: test fault at task_worker.job"
    );
    assert!(worker.thread.borrow().is_none());
    let (successor, echo) = worker
        .run(Request::Echo, vec!["next".into()], None)
        .await
        .unwrap();
    assert_ne!(successor, armed);
    assert_eq!(echo, ["next"]);
}

#[tokio::test]
async fn cancellation_rejects_immediately_but_does_not_run_next_to_a_retired_handler() {
    let HeldWorker {
        worker,
        started,
        release,
        echoes,
    } = held_worker();
    let signal = CancellationToken::new();
    let mut active = Box::pin(worker.run_with_abort_reason(
        Request::Hold,
        vec![],
        Some(&signal),
        || io::Error::other("synthetic abort reason").into(),
    ));
    assert!(futures::poll!(&mut active).is_pending());
    let (original, token) = tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();

    let mut next = Box::pin(worker.run(Request::Echo, vec!["fresh result".into()], None));
    assert!(futures::poll!(&mut next).is_pending());
    signal.cancel();
    let error = tokio::time::timeout(LIMIT, active)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().to_string(),
        "synthetic abort reason"
    );
    assert!(token.is_cancelled());
    assert!(worker.thread.borrow().is_none());
    assert_eq!(worker.running.available_permits(), 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut next)
            .await
            .is_err()
    );
    assert_eq!(echoes.load(Ordering::SeqCst), 0);

    release.send(()).unwrap();
    let (successor, value) = tokio::time::timeout(LIMIT, next).await.unwrap().unwrap();
    assert_ne!(original, successor);
    assert_eq!(value, ["fresh result"]);
    assert_eq!(echoes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dropping_a_job_signals_its_handler_and_retires_the_thread() {
    let HeldWorker {
        worker,
        started,
        release,
        ..
    } = held_worker();
    let mut active = Box::pin(worker.run(Request::Hold, vec![], None));
    assert!(futures::poll!(&mut active).is_pending());
    let (original, token) = tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    drop(active);
    assert!(token.is_cancelled());

    let mut next = Box::pin(worker.run(Request::Echo, vec![], None));
    assert!(futures::poll!(&mut next).is_pending());
    release.send(()).unwrap();
    let (successor, _) = tokio::time::timeout(LIMIT, next).await.unwrap().unwrap();
    assert_ne!(original, successor);
}

#[tokio::test]
async fn an_already_aborted_job_does_not_start_a_thread() {
    let worker = worker();
    let signal = CancellationToken::new();
    signal.cancel();
    let error = worker
        .run(Request::Echo, vec![], Some(&signal))
        .await
        .unwrap_err();
    assert!(error.is::<LockAborted>());
    assert!(worker.thread.borrow().is_none());
}

#[tokio::test]
async fn bounds_the_queue_and_removes_aborted_waiters_before_they_get_a_slot() {
    let HeldWorker {
        worker,
        started,
        release,
        echoes,
    } = held_worker();
    let mut active = Box::pin(worker.run(Request::Hold, vec![], None));
    assert!(futures::poll!(&mut active).is_pending());
    tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    let signals = std::array::from_fn::<_, MAX_QUEUED_TASKS, _>(|_| CancellationToken::new());
    let mut queued = Vec::new();
    for (i, signal) in signals.iter().enumerate() {
        let mut request = Box::pin(worker.run(Request::Echo, vec![i.to_string()], Some(signal)));
        assert!(futures::poll!(&mut request).is_pending());
        queued.push(request);
    }

    let busy = worker.run(Request::Echo, vec![], None).await.unwrap_err();
    let busy = busy.downcast_ref::<io::Error>().unwrap();
    assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(busy.to_string(), "Synthetic task");
    signals[3].cancel();
    let mut replacement = Box::pin(worker.run(Request::Echo, vec!["replacement".into()], None));
    assert!(futures::poll!(&mut replacement).is_pending());
    let error = queued.remove(3).await.unwrap_err();
    assert!(error.is::<LockAborted>());

    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(LIMIT, active)
            .await
            .unwrap()
            .unwrap()
            .1,
        ["retired result"]
    );
    for (request, i) in queued
        .into_iter()
        .zip((0..MAX_QUEUED_TASKS).filter(|&i| i != 3))
    {
        assert_eq!(
            tokio::time::timeout(LIMIT, request)
                .await
                .unwrap()
                .unwrap()
                .1,
            [i.to_string()]
        );
    }
    assert_eq!(
        tokio::time::timeout(LIMIT, replacement)
            .await
            .unwrap()
            .unwrap()
            .1,
        ["replacement"]
    );
    assert_eq!(echoes.load(Ordering::SeqCst), MAX_QUEUED_TASKS);
}

#[tokio::test]
async fn close_signals_the_active_thread_and_rejects_queued_and_new_jobs() {
    let HeldWorker {
        worker,
        started,
        release,
        echoes,
    } = held_worker();
    let mut active = Box::pin(worker.run(Request::Hold, vec![], None));
    assert!(futures::poll!(&mut active).is_pending());
    let (_, token) = tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    let mut queued = Box::pin(worker.run(Request::Echo, vec![], None));
    assert!(futures::poll!(&mut queued).is_pending());
    worker.close();
    worker.close();
    assert!(token.is_cancelled());
    let signal = CancellationToken::new();
    signal.cancel();
    for error in [
        tokio::time::timeout(LIMIT, active)
            .await
            .unwrap()
            .unwrap_err(),
        tokio::time::timeout(LIMIT, queued)
            .await
            .unwrap()
            .unwrap_err(),
        worker
            .run(Request::Echo, vec![], Some(&signal))
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.to_string(), "Synthetic task is closed");
    }
    assert_eq!(echoes.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
}

#[tokio::test]
async fn dropping_the_worker_on_the_loop_does_not_wait_for_a_busy_handler() {
    let HeldWorker {
        worker,
        started,
        release,
        ..
    } = held_worker();
    let mut active = Box::pin(worker.run(Request::Hold, vec![], None));
    assert!(futures::poll!(&mut active).is_pending());
    tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    drop(active);

    tokio::task::LocalSet::new()
        .run_until(async move { drop(worker) })
        .await;

    assert!(
        release.send(()).is_ok(),
        "dropping the worker waited for its busy handler"
    );
}

#[tokio::test]
async fn close_and_join_waits_for_a_retired_handler_to_exit() {
    let (started, entered) = oneshot::channel();
    let started = Mutex::new(Some(started));
    let (finished, mut completion) = oneshot::channel();
    let finished = Mutex::new(Some(finished));
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    let worker = TaskWorker::new(
        "held-test-job",
        "Test job",
        busy_error,
        move |(), _: Vec<()>, _| {
            started.lock().unwrap().take().unwrap().send(()).unwrap();
            held.lock().unwrap().recv_timeout(LIMIT).unwrap();
            finished.lock().unwrap().take().unwrap().send(()).unwrap();
            Ok(())
        },
    );
    let mut job = Box::pin(worker.run((), vec![], None));
    tokio::select! {
        result = &mut job => panic!("job settled before entering: {result:?}"),
        reached = entered => reached.unwrap(),
    }
    drop(job);
    let mut close = Box::pin(worker.close_and_join());
    assert!(futures::poll!(&mut close).is_pending());
    release.send(()).unwrap();
    tokio::time::timeout(LIMIT, close).await.unwrap();
    completion.try_recv().unwrap();
}
