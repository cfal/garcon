//! The controller's pull-request review domain.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::event_loop::microtask_hop;
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{git::ExecutionGhService, resources::ExecutorResult};

pub mod commands;
pub mod host;
pub mod poster;
pub mod runner;
pub mod scanner;
pub mod selection;
pub mod service;
pub mod setup;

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
        let service = self
            .require_executor(executor_id)?
            .get_gh_service(None)
            .await;
        microtask_hop().await;
        service
    }
}
