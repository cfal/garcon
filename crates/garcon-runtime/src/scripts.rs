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
