//! Ports implemented by the Local island and, later, the controller's remote client.

use async_trait::async_trait;
use garcon_contract::tickets::TicketProjectDefault;
use garcon_interface::{
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutionProjectInspectResponse, ExecutorAvailability,
        ExecutorInfo, ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    resources::ExecutorCallOptions,
};

use crate::{ExecutorAbortSignal, OwnedExecutorError};

#[async_trait]
pub trait InventoryPort: Send + Sync {
    fn availability(&self) -> ExecutorAvailability;
    async fn info(&self) -> Result<ExecutorInfo, OwnedExecutorError>;
}

#[async_trait]
pub trait ProjectPort: Send + Sync {
    async fn inspect_project(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<ExecutionProjectInspectResponse, OwnedExecutorError>;

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<String, OwnedExecutorError>;

    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<ExecutorAbortSignal>>,
    ) -> Result<TicketProjectDefault, OwnedExecutorError>;
}
