use std::future::Future;

use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Clone, Default)]
pub(crate) struct WorkspaceTasks {
    tracker: TaskTracker,
    cancel: CancellationToken,
}

impl WorkspaceTasks {
    pub(crate) fn spawn_local<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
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

    pub(crate) fn close(&self) {
        self.tracker.close();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.tracker.is_closed()
    }

    pub(crate) async fn wait(&self) {
        self.tracker.wait().await;
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }
}
