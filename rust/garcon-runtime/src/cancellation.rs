use garcon_base::errors::{NamedError, abort_error};
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

/// The `AbortError` of an operation the original reports with its own message.
pub(crate) fn aborted(message: &str) -> NamedError {
    NamedError {
        name: "AbortError".to_owned(),
        message: message.to_owned(),
        code: None,
    }
}

pub(crate) fn check_cancelled(signal: Option<&CancellationToken>) -> ExecutorResult<()> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        Err(abort_error())
    } else {
        Ok(())
    }
}
