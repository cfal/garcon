use std::time::Duration;

use garcon_base::{domain_error::DomainError, errors::abort_error, task_worker::TaskWorker};
use garcon_contract::{
    error_codes::ErrorCode,
    script::{SCRIPT_MAX_STEP_BYTES, ScriptStepReply, ScriptStepRequest, script_fits_encoded},
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::SCRIPT_STEP_TIMEOUT_MS,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_script::Interrupt;

struct InterruptOnDrop(Interrupt);

impl Drop for InterruptOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub struct ScriptWorker(TaskWorker<(ScriptStepRequest, Interrupt), (), ScriptStepReply>);

impl Default for ScriptWorker {
    fn default() -> Self {
        Self(TaskWorker::new(
            "executor-script",
            "Script evaluation",
            |(request, interrupt), _, _| Ok(garcon_script::step(&request, &interrupt)),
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
        let interrupt = InterruptOnDrop(Interrupt::new());
        let work = self.0.run_with_abort_reason(
            (request, interrupt.0.clone()),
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
        })?
        .map_err(|error| {
            if error
                .downcast_ref::<DomainError>()
                .is_some_and(|error| error.code == ErrorCode::TRANSCRIPT_WORK_BUSY)
            {
                AgentCallError::with_code(
                    AgentDeliveryOutcome::NotDispatched,
                    "Executor script evaluation is busy",
                    AgentIntegrationErrorCode::EXECUTOR_BUSY,
                )
                .into()
            } else {
                error
            }
        })
    }

    pub async fn close_and_join(&self) {
        self.0.close_and_join().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::script::{SCRIPT_VERSION, ScriptProfile, ScriptReturn, ScriptValue};
    use std::sync::mpsc;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    fn request() -> ScriptStepRequest {
        ScriptStepRequest {
            version: SCRIPT_VERSION,
            source: "return false".into(),
            profile: ScriptProfile::Interactive {
                persist: None,
                args: None,
            },
            answers: Vec::new(),
        }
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
            move |job: (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                let barrier = barrier.lock().unwrap().take();
                if let Some((entered, check_interrupt, interrupted)) = barrier {
                    entered.send(()).unwrap();
                    check_interrupt
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                    interrupted.send(job.1.is_cancelled()).unwrap();
                }
                Ok(garcon_script::step(&job.0, &job.1))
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
                persist: None,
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
            move |job: (ScriptStepRequest, Interrupt), _: Vec<()>, _| {
                let barrier = barrier.lock().unwrap().take();
                if let Some((entered, released)) = barrier {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                Ok(garcon_script::step(&job.0, &job.1))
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
