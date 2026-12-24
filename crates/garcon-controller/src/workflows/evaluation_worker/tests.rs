use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use garcon_interface::diagnostics::is_abort_error;

use super::*;

const LIMIT: Duration = Duration::from_secs(10);

fn budget(deadline_ms: u64, grace_ms: u64, queued: usize) -> EvaluationBudget {
    EvaluationBudget {
        queue_wait: Duration::from_secs(5),
        deadline: Duration::from_millis(deadline_ms),
        grace: Duration::from_millis(grace_ms),
        queued,
    }
}

fn code(error: &(dyn Error + 'static)) -> ErrorCode {
    error
        .downcast_ref::<DomainError>()
        .expect("workflow evaluation errors are domain errors")
        .code
}

#[tokio::test]
async fn returns_the_evaluator_result_off_the_calling_thread() {
    let caller = std::thread::current().id();
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(1_000, 1_000, 2),
        move |value: u32, _| (value * 2, std::thread::current().id() != caller),
    );
    let signal = CancellationToken::new();
    assert_eq!(worker.run(21, &signal).await.unwrap(), (42, true));
    worker.close_and_join().await;
}

#[tokio::test]
async fn interrupts_a_pure_loop_at_its_deadline_and_keeps_its_result() {
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(30, 5_000, 2),
        |(), interrupt| {
            let mut spins = 0u64;
            while !interrupt.is_cancelled() {
                spins = spins.wrapping_add(1);
                std::hint::spin_loop();
            }
            "interrupted"
        },
    );
    let started = Instant::now();
    let result = tokio::time::timeout(LIMIT, worker.run((), &CancellationToken::new()))
        .await
        .unwrap();
    assert_eq!(result.unwrap(), "interrupted");
    assert!(started.elapsed() < Duration::from_secs(5));
    worker.close_and_join().await;
}

#[tokio::test]
async fn abandons_an_evaluator_that_ignores_its_deadline_and_recovers() {
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(20, 50, 2),
        move |hold: bool, _| {
            if hold {
                let _ = held.lock().unwrap().recv_timeout(LIMIT);
            }
            hold
        },
    );
    let signal = CancellationToken::new();
    let error = tokio::time::timeout(LIMIT, worker.run(true, &signal))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        code(error.as_ref()),
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE
    );
    assert!(error.downcast_ref::<DomainError>().unwrap().retryable);
    let started = Instant::now();
    let gated = worker.run(false, &signal).await.unwrap_err();
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(
        code(gated.as_ref()),
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE
    );
    assert!(gated.to_string().contains("recovering"), "{gated}");
    release.send(()).unwrap();
    let recovered = tokio::time::timeout(LIMIT, async {
        loop {
            match worker.run(false, &signal).await {
                Ok(value) => break value,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    assert!(!recovered);
    worker.close_and_join().await;
}

#[tokio::test]
async fn an_abandoned_evaluation_that_panics_releases_the_worker_for_the_next_job() {
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(20, 50, 2),
        move |hold: bool, _| {
            if hold {
                let _ = held.lock().unwrap().recv_timeout(LIMIT);
                panic!("synthetic abandoned evaluation failure");
            }
            hold
        },
    );
    let signal = CancellationToken::new();
    let error = tokio::time::timeout(LIMIT, worker.run(true, &signal))
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("did not stop"), "{error}");
    release.send(()).unwrap();
    let recovered = tokio::time::timeout(LIMIT, async {
        loop {
            match worker.run(false, &signal).await {
                Ok(value) => break value,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("the next job runs once the abandoned evaluation unwinds");
    assert!(!recovered);
    worker.close_and_join().await;
}

#[tokio::test]
async fn a_queued_caller_waits_at_most_its_queue_bound() {
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let (entered, running) = mpsc::channel::<()>();
    let entered = Mutex::new(entered);
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        EvaluationBudget {
            queue_wait: Duration::from_millis(100),
            ..budget(5_000, 5_000, 2)
        },
        move |hold: bool, _| {
            if hold {
                entered.lock().unwrap().send(()).unwrap();
                let _ = held.lock().unwrap().recv_timeout(LIMIT);
            }
        },
    );
    let signal = CancellationToken::new();
    let mut first = Box::pin(worker.run(true, &signal));
    assert!(futures::poll!(&mut first).is_pending());
    tokio::task::spawn_blocking(move || running.recv_timeout(LIMIT).unwrap())
        .await
        .unwrap();
    let started = Instant::now();
    let error = worker.run(false, &signal).await.unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_EVALUATION_BUSY);
    assert!(started.elapsed() < Duration::from_secs(2));
    release.send(()).unwrap();
    tokio::time::timeout(LIMIT, first).await.unwrap().unwrap();
    worker.close_and_join().await;
}

#[tokio::test]
async fn refuses_work_beyond_its_admission_bound() {
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let (entered, running) = mpsc::channel::<()>();
    let entered = Mutex::new(entered);
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(5_000, 5_000, 1),
        move |(), _| {
            entered.lock().unwrap().send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(LIMIT);
        },
    );
    let signal = CancellationToken::new();
    let mut first = Box::pin(worker.run((), &signal));
    assert!(futures::poll!(&mut first).is_pending());
    tokio::task::spawn_blocking(move || running.recv_timeout(LIMIT).unwrap())
        .await
        .unwrap();
    let error = worker.run((), &signal).await.unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_EVALUATION_BUSY);
    assert!(error.downcast_ref::<DomainError>().unwrap().retryable);
    release.send(()).unwrap();
    tokio::time::timeout(LIMIT, first).await.unwrap().unwrap();
    worker.close_and_join().await;
}

#[tokio::test]
async fn a_cancelled_caller_interrupts_its_running_evaluation() {
    let observed = Arc::new(AtomicBool::new(false));
    let (entered, running) = mpsc::channel::<()>();
    let entered = Mutex::new(entered);
    let worker =
        EvaluationWorker::new("workflow-test", "Workflow test", budget(5_000, 5_000, 2), {
            let observed = observed.clone();
            move |(), interrupt| {
                entered.lock().unwrap().send(()).unwrap();
                let started = Instant::now();
                while !interrupt.is_cancelled() && started.elapsed() < LIMIT {
                    std::thread::yield_now();
                }
                observed.store(interrupt.is_cancelled(), Ordering::SeqCst);
            }
        });
    let signal = CancellationToken::new();
    let mut run = Box::pin(worker.run((), &signal));
    assert!(futures::poll!(&mut run).is_pending());
    tokio::task::spawn_blocking(move || running.recv_timeout(LIMIT).unwrap())
        .await
        .unwrap();
    signal.cancel();
    let error = run.await.unwrap_err();
    assert!(is_abort_error(error.as_ref()));
    worker.close_and_join().await;
    assert!(observed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn refuses_new_work_after_close() {
    let worker = EvaluationWorker::new(
        "workflow-test",
        "Workflow test",
        budget(1_000, 1_000, 2),
        |(), _| (),
    );
    worker.close_and_join().await;
    let error = worker.run((), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(
        code(error.as_ref()),
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = worker.run((), &cancelled).await.unwrap_err();
    assert!(is_abort_error(error.as_ref()));
}

#[tokio::test]
async fn another_live_run_waits_for_an_overdue_worker_without_burning_a_retry() {
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let worker = EvaluationWorker::new(
        "workflow-recovery",
        "Workflow recovery",
        budget(50, 50, 2),
        move |run: &'static str, _| {
            if run == "first" {
                let _ = held.lock().unwrap().recv_timeout(LIMIT);
            }
            run
        },
    );
    let signal = CancellationToken::new();
    let error = worker.run_live("first", &signal).await.unwrap_err();
    assert!(
        error
            .source()
            .is_some_and(|cause| cause.is::<DeadlineExceeded>())
    );
    let second = worker.run_live("second", &signal);
    tokio::pin!(second);
    assert!(futures::poll!(&mut second).is_pending());
    let cancelled = signal.child_token();
    let waiting = worker.run_live("cancelled", &cancelled);
    tokio::pin!(waiting);
    assert!(futures::poll!(&mut waiting).is_pending());
    cancelled.cancel();
    assert!(is_abort_error(waiting.await.unwrap_err().as_ref()));
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(LIMIT, second).await.unwrap().unwrap(),
        "second"
    );
    worker.close_and_join().await;
}
