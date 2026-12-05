//! The controller's pull-request review domain.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{git::ExecutionGhService, resources::ExecutorResult};

pub mod commands;
pub mod host;
pub mod permission_delivery;
#[cfg(test)]
mod poster;
pub mod poster_worker;
pub mod review_removal;
#[cfg(test)]
mod runner;
pub mod runner_dispatch;
pub mod runner_worker;
#[cfg(test)]
mod scanner;
pub mod scanner_worker;
pub mod selection;
#[cfg(test)]
mod service;
pub mod service_worker;
#[cfg(test)]
mod setup;
pub mod setup_worker;
pub mod storage;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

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
