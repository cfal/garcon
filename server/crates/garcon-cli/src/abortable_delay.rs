use std::time::Duration;

use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("terminal interrupted")]
pub struct Cancelled;

pub async fn abortable_delay(
    duration: Duration,
    signal: Option<&CancellationToken>,
) -> Result<(), Cancelled> {
    tokio::select! {
        biased;
        () = cancelled(signal) => Err(Cancelled),
        () = tokio::time::sleep(duration) => Ok(()),
    }
}

pub(crate) async fn cancelled(signal: Option<&CancellationToken>) {
    match signal {
        Some(signal) => signal.cancelled().await,
        None => std::future::pending().await,
    }
}
