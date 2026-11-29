//! Tasks that shutdown drains, and may cancel.

use std::future::Future;

use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// Tasks that `wait` drains at shutdown. Cancellation drops a running task
/// without polling it again, so it can neither publish nor admit work afterwards.
#[derive(Clone, Default)]
pub struct TrackedTasks {
    tracker: TaskTracker,
    cancel: CancellationToken,
}

impl TrackedTasks {
    /// Runs `task` on the current `LocalSet`. The handle answers `None` when
    /// cancellation ended the task first.
    pub fn spawn_local<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: 'static,
    {
        let cancel = self.cancel.clone();
        self.tracker.spawn_local(async move {
            tokio::select! { biased;
                () = cancel.cancelled() => None,
                result = task => Some(result),
            }
        })
    }

    /// Lets `wait` return once no task is running.
    pub fn close(&self) {
        self.tracker.close();
    }

    pub fn is_closed(&self) -> bool {
        self.tracker.is_closed()
    }

    /// Whether no task is running.
    pub fn is_empty(&self) -> bool {
        self.tracker.is_empty()
    }

    pub async fn wait(&self) {
        self.tracker.wait().await;
    }

    /// Ends every task that is still running.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}
