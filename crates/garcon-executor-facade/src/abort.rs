use std::sync::{Arc, OnceLock};

use tokio_util::sync::CancellationToken;

use crate::OwnedExecutorError;

/// Cross-thread sibling of the local provider signal. The first reason wins.
/// The local signal remains thread-affine until providers move off the island.
#[derive(Debug, Clone, Default)]
pub struct ExecutorAbortSignal {
    token: CancellationToken,
    reason: Arc<OnceLock<Arc<OwnedExecutorError>>>,
}

impl ExecutorAbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self, reason: OwnedExecutorError) {
        let _ = self.reason.set(Arc::new(reason));
        self.token.cancel();
    }

    pub fn is_aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    pub fn reason(&self) -> Option<Arc<OwnedExecutorError>> {
        self.reason.get().cloned()
    }
}
