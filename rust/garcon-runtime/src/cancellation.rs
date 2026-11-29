use garcon_base::errors::abort_error;
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

pub(crate) fn check_cancelled(signal: Option<&CancellationToken>) -> ExecutorResult<()> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        Err(abort_error())
    } else {
        Ok(())
    }
}
