//! Ports `server-agents/common/src/execution/admission.ts` (TypeScript reference).

use garcon_base::errors::abort_error;
use garcon_interface::{
    execution::AgentExecutionAdmission,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use tokio_util::sync::CancellationToken;

pub fn assert_execution_open(admission: &dyn AgentExecutionAdmission) -> ExecutorResult<()> {
    if admission.signal().is_cancelled() {
        return Err(admission
            .abort_reason()
            .map_or_else(abort_error, Into::into));
    }
    Ok(())
}

pub async fn mark_execution_started(admission: &dyn AgentExecutionAdmission) -> ExecutorResult<()> {
    assert_execution_open(admission)?;
    admission.mark_started().await
}

pub fn check_signal(signal: Option<&CancellationToken>) -> ExecutorResult<()> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(abort_error());
    }
    Ok(())
}

pub(super) fn check_options(options: Option<&ExecutorCallOptions>) -> ExecutorResult<()> {
    check_signal(options.and_then(|options| options.signal.as_ref()))
}
