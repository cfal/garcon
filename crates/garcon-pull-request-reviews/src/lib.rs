use std::rc::Rc;

use async_trait::async_trait;
use garcon_interface::{git::ExecutionGhService, resources::ExecutorResult};
use garcon_remote_client::executor_manager::ExecutorManager;

pub mod commands;
pub mod host;
pub mod permission_delivery;
pub mod poster_worker;
pub mod review_removal;
pub mod runner_dispatch;
pub mod runner_worker;
pub mod scanner_worker;
pub mod selection;
pub mod service_worker;
pub mod setup_worker;
pub mod storage;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(any(test, feature = "test-support"))]
pub mod test_seeds;

#[async_trait(?Send)]
pub trait GhServiceSource {
    async fn gh(&self, executor_id: &str) -> ExecutorResult<Rc<dyn ExecutionGhService>>;
}

#[async_trait(?Send)]
impl GhServiceSource for ExecutorManager {
    async fn gh(&self, executor_id: &str) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.require_executor(executor_id)?
            .get_gh_service(None)
            .await
    }
}
