//! The controller's pull-request review domain. The HTTP routes stay unported
//! until the controller can supply scheduled chat start and stop.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{git::ExecutionGhService, resources::ExecutorResult};

pub mod poster;
pub mod runner;
pub mod scanner;
pub mod selection;
pub mod service;
pub mod setup;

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
