use std::time::Duration;

use garcon_base::{errors::abort_error, task_worker::TaskWorker};
use garcon_contract::script::{
    SCRIPT_MAX_STEP_BYTES, ScriptStepReply, ScriptStepRequest, script_fits_encoded,
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::SCRIPT_STEP_TIMEOUT_MS,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_script::{Interrupt, PassFailure, step};

type Evaluation = Result<ScriptStepReply, PassFailure>;

pub struct ScriptWorker(TaskWorker<(ScriptStepRequest, Interrupt), (), Evaluation>);

fn evaluator_error(failure: PassFailure) -> AgentCallError {
    if failure == PassFailure::Busy {
        AgentCallError::with_code(
            AgentDeliveryOutcome::NotDispatched,
            "Executor script evaluation is busy",
            AgentIntegrationErrorCode::EXECUTOR_BUSY,
        )
    } else {
        AgentCallError::new(
            AgentDeliveryOutcome::Rejected,
            "Script evaluator unavailable",
        )
    }
}

fn script_busy(_: &str) -> Box<dyn std::error::Error> {
    evaluator_error(PassFailure::Busy).into()
}

impl Default for ScriptWorker {
    fn default() -> Self {
        Self(TaskWorker::new(
            "executor-script",
            "Script evaluation",
            script_busy,
            |(request, interrupt), _, _| Ok(step(&request, &interrupt)),
        ))
    }
}

impl ScriptWorker {
    pub fn close(&self) {
        self.0.close();
    }

    pub async fn step(
        &self,
        request: ScriptStepRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ScriptStepReply> {
        let options = options.unwrap_or_default();
        let max_wait_ms = SCRIPT_STEP_TIMEOUT_MS as f64;
        let timeout_ms = options.timeout_ms.unwrap_or(max_wait_ms);
        if !timeout_ms.is_finite() || timeout_ms <= 0.0 {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Invalid script step deadline",
            )
            .into());
        }
        if !script_fits_encoded(&request, SCRIPT_MAX_STEP_BYTES) {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Script step request exceeds the encoded size limit",
            )
            .into());
        }
        let interrupt = Interrupt::new();
        let _cancel = interrupt.cancel_on_drop();
        let work = self.0.run_with_abort_reason(
            (request, interrupt.clone()),
            Vec::new(),
            options.signal.as_ref(),
            abort_error,
        );
        tokio::time::timeout(
            Duration::from_secs_f64(timeout_ms.min(max_wait_ms) / 1000.0),
            work,
        )
        .await
        .map_err(|_| {
            AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                "Script step timed out",
                AgentIntegrationErrorCode::TIMEOUT,
            )
        })??
        .map_err(|failure| evaluator_error(failure).into())
    }

    pub async fn close_and_join(&self) {
        self.0.close_and_join().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::script::{
        SCRIPT_VERSION, ScriptErrorCode, ScriptProfile, ScriptReturn, ScriptValue,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    fn request() -> ScriptStepRequest {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        ScriptStepRequest {
            libraries: vec![],
            version: SCRIPT_VERSION,
            source: "return False".into(),
            profile: ScriptProfile::Interactive {
                chat_data: None,
                args: None,
            },
            answers: Vec::new(),
        }
    }

    #[tokio::test]
    async fn evaluator_service_faults_leave_the_script_reply_channel() {
        for (failure, code) in [
            (PassFailure::Busy, AgentIntegrationErrorCode::EXECUTOR_BUSY),
            (
                PassFailure::Protocol,
                AgentIntegrationErrorCode::UNAVAILABLE,
            ),
            (PassFailure::Crash, AgentIntegrationErrorCode::UNAVAILABLE),
        ] {
            let worker = ScriptWorker(TaskWorker::new(
                "test-script",
                "Script evaluation",
                script_busy,
                move |_, _, _| Ok(Err(failure)),
            ));
            let error = worker.step(request(), None).await.unwrap_err();
            assert_eq!(error.downcast_ref::<AgentCallError>().unwrap().code, code);
            worker.close_and_join().await;
        }
    }

    #[tokio::test]
    async fn invalid_deadlines_and_oversized_requests_never_enter_the_worker() {
        let calls = Arc::new(AtomicUsize::new(0));
        let worker = ScriptWorker(TaskWorker::new(
            "test-script",
            "Script evaluation",
            script_busy,
            {
                let calls = calls.clone();
                move |(request, interrupt): (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Ok(step(&request, &interrupt))
                }
            },
        ));
        for timeout in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0] {
            let error = worker
                .step(
                    request(),
                    Some(ExecutorCallOptions {
                        timeout_ms: Some(timeout),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap_err();
            let call = error.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(call.outcome, AgentDeliveryOutcome::NotDispatched);
            assert_eq!(call.to_string(), "Invalid script step deadline");
        }

        let oversized = ScriptStepRequest {
            libraries: vec![],
            source: "\u{e9}".repeat(SCRIPT_MAX_STEP_BYTES / 2),
            ..request()
        };
        let error = worker.step(oversized, None).await.unwrap_err();
        let call = error.downcast_ref::<AgentCallError>().unwrap();
        assert_eq!(call.outcome, AgentDeliveryOutcome::NotDispatched);
        assert_eq!(
            call.to_string(),
            "Script step request exceeds the encoded size limit"
        );
        assert_eq!(
            worker.step(request(), None).await.unwrap(),
            ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Bool(false)),
                chat_data: None,
            },
        );
        worker.close_and_join().await;
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn worker_timeout_interrupts_dispatched_evaluation_and_allows_recovery() {
        let (entered, running) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (interrupted, observed) = oneshot::channel();
        let barrier = std::sync::Mutex::new(Some((entered, released, interrupted)));
        let worker = ScriptWorker(TaskWorker::new(
            "test-script",
            "Script evaluation",
            script_busy,
            move |job: (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                let barrier = barrier.lock().unwrap().take();
                let interrupted = if let Some((entered, released, interrupted)) = barrier {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    Some(interrupted)
                } else {
                    None
                };
                let reply = step(&job.0, &job.1);
                if let Some(interrupted) = interrupted {
                    interrupted
                        .send((job.1.is_cancelled(), reply.clone()))
                        .unwrap();
                }
                Ok(reply)
            },
        ));
        let mut timed = Box::pin(worker.step(
            ScriptStepRequest {
                source: "while True: pass".into(),
                ..request()
            },
            Some(ExecutorCallOptions {
                timeout_ms: Some(1_000.0),
                ..Default::default()
            }),
        ));
        assert!(futures::poll!(&mut timed).is_pending());
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        let error = timed.await.unwrap_err();
        let call = error.downcast_ref::<AgentCallError>().unwrap();
        assert_eq!(call.outcome, AgentDeliveryOutcome::Rejected);
        assert_eq!(call.code, AgentIntegrationErrorCode::TIMEOUT);
        release.send(()).unwrap();
        tokio::time::resume();
        let (was_interrupted, reply) = observed.await.unwrap();
        assert!(was_interrupted);
        assert!(matches!(
            reply.unwrap(),
            ScriptStepReply::Failed {
                code: ScriptErrorCode::Cancelled,
                ..
            }
        ));
        assert_eq!(
            worker.step(request(), None).await.unwrap(),
            ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Bool(false)),
                chat_data: None,
            },
        );
        worker.close_and_join().await;
    }

    #[tokio::test]
    async fn cancelled_running_step_is_interrupted_and_does_not_take_the_next_slot() {
        let (entered, running) = oneshot::channel();
        let (read_interrupt, check_interrupt) = mpsc::channel();
        let (interrupted, observed) = oneshot::channel();
        let barrier = std::sync::Mutex::new(Some((entered, check_interrupt, interrupted)));
        let worker = ScriptWorker(TaskWorker::new(
            "test-script",
            "Script evaluation",
            script_busy,
            move |job: (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                let barrier = barrier.lock().unwrap().take();
                if let Some((entered, check_interrupt, interrupted)) = barrier {
                    entered.send(()).unwrap();
                    check_interrupt
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                    interrupted.send(job.1.is_cancelled()).unwrap();
                }
                Ok(step(&job.0, &job.1))
            },
        ));
        let token = CancellationToken::new();
        let run = worker.step(
            request(),
            Some(ExecutorCallOptions {
                signal: Some(token.clone()),
                ..Default::default()
            }),
        );
        let cancel = async {
            running.await.unwrap();
            token.cancel();
        };
        let (result, ()) = tokio::join!(run, cancel);
        assert!(result.is_err());
        read_interrupt.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), observed)
                .await
                .unwrap()
                .unwrap()
        );
        assert_eq!(
            worker.step(request(), None).await.unwrap(),
            ScriptStepReply::Done {
                result: ScriptReturn::Value(ScriptValue::Bool(false)),
                chat_data: None,
            }
        );
        worker.close_and_join().await;
    }

    #[tokio::test]
    async fn held_script_work_neither_blocks_the_loop_nor_grows_an_unbounded_queue() {
        let (entered, running) = oneshot::channel();
        let (release, released) = mpsc::channel();
        let barrier = std::sync::Mutex::new(Some((entered, released)));
        let worker = ScriptWorker(TaskWorker::new(
            "test-script",
            "Script evaluation",
            script_busy,
            move |job: (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                let barrier = barrier.lock().unwrap().take();
                if let Some((entered, released)) = barrier {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                Ok(step(&job.0, &job.1))
            },
        ));
        let step = worker.step(request(), None);
        let concurrent = async {
            running.await.unwrap();
            tokio::task::yield_now().await;
            let mut queued: Vec<_> = (0..8)
                .map(|_| Box::pin(worker.step(request(), None)))
                .collect();
            for future in &mut queued {
                assert!(futures::poll!(future).is_pending());
            }
            let error = worker.step(request(), None).await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentCallError>().unwrap().code,
                AgentIntegrationErrorCode::EXECUTOR_BUSY
            );
            release.send(()).unwrap();
        };
        let (completed, ()) = tokio::join!(step, concurrent);
        completed.unwrap();
        worker.close_and_join().await;
    }
}
