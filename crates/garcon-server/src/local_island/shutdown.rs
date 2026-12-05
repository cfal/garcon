use std::thread;

use garcon_interface::errors::AgentDeliveryOutcome;
use tokio::{
    sync::oneshot,
    task::{JoinHandle, spawn_blocking},
};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::OwnedExecutorError;

pub(super) type ShutdownResult = Result<(), OwnedExecutorError>;

pub(super) struct Shutdown {
    seal: CancellationToken,
    _seal_on_drop: DropGuard,
    joined: JoinHandle<ShutdownResult>,
}

impl Shutdown {
    pub(super) fn watch(
        seal: CancellationToken,
        thread: thread::JoinHandle<ShutdownResult>,
        exited: oneshot::Receiver<()>,
        reverse: JoinHandle<()>,
    ) -> Self {
        let joined = tokio::spawn(async move {
            // The thread drops the sender after its runtime, even when it unwinds.
            let _ = exited.await;
            let island_result = spawn_blocking(move || thread.join()).await;
            let reverse_result = reverse.await;
            island_result
                .map_err(|error| OwnedExecutorError::from_local(Box::new(error)))?
                .map_err(|_| island_failed())??;
            reverse_result.map_err(|error| OwnedExecutorError::from_local(Box::new(error)))
        });
        Self {
            _seal_on_drop: seal.clone().drop_guard(),
            seal,
            joined,
        }
    }

    pub(super) async fn join(self) -> ShutdownResult {
        self.seal.cancel();
        self.joined
            .await
            .map_err(|error| OwnedExecutorError::from_local(Box::new(error)))?
    }
}

pub(super) fn island_failed() -> OwnedExecutorError {
    OwnedExecutorError::delivery(
        AgentDeliveryOutcome::Unknown,
        "Local executor island failed.",
    )
}
