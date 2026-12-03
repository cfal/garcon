use async_trait::async_trait;
use garcon_interface::resources::ExecutorCallOptions;

use crate::{executor_manager::ExecutorManager, types::ExecutionOperationResult};

#[async_trait(?Send)]
pub trait ResolveFileMentions {
    async fn resolve(
        &self,
        content: &str,
        project_path: &str,
        executor_id: Option<&str>,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String>;
}

#[async_trait(?Send)]
impl ResolveFileMentions for ExecutorManager {
    async fn resolve(
        &self,
        content: &str,
        project_path: &str,
        executor_id: Option<&str>,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        self.resolve_file_mentions(
            content.into(),
            project_path.into(),
            executor_id,
            Some(options),
        )
        .await
    }
}
