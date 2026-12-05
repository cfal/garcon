//! Owned executor service handles for controller callers.

mod abort;
pub mod backend;
mod credentials;
mod error;

use std::sync::Arc;

use garcon_contract::tickets::TicketProjectDefault;
use garcon_interface::{
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutionProjectInspectResponse, ExecutorAvailability,
        ExecutorInfo, ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    resources::ExecutorCallOptions,
};

pub use abort::ExecutorAbortSignal;
pub use credentials::{CredentialFuture, CredentialOrigin, CredentialResolver, CredentialResult};
pub use error::OwnedExecutorError;

use backend::{InventoryPort, ProjectPort};

#[derive(Clone)]
pub struct ExecutorFacade {
    inventory: Arc<dyn InventoryPort>,
    project: ProjectFacade,
}

impl ExecutorFacade {
    /// Binds the handles to the selected executor, without a fallback backend.
    pub fn from_backend(backend: Arc<impl InventoryPort + ProjectPort + 'static>) -> Self {
        Self {
            inventory: backend.clone(),
            project: ProjectFacade::from_backend(backend),
        }
    }

    pub fn availability(&self) -> ExecutorAvailability {
        self.inventory.availability()
    }

    pub async fn info(&self) -> Result<ExecutorInfo, OwnedExecutorError> {
        self.inventory.info().await
    }

    pub fn project(&self) -> &ProjectFacade {
        &self.project
    }
}

#[derive(Clone)]
pub struct ProjectFacade(Arc<dyn ProjectPort>);

impl ProjectFacade {
    pub fn from_backend(backend: Arc<dyn ProjectPort>) -> Self {
        Self(backend)
    }

    pub async fn inspect_project(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<ExecutionProjectInspectResponse, OwnedExecutorError> {
        self.0.inspect_project(request, options).await
    }

    pub async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> Result<String, OwnedExecutorError> {
        self.0.resolve_file_mentions(request, options).await
    }

    pub async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<ExecutorAbortSignal>>,
    ) -> Result<TicketProjectDefault, OwnedExecutorError> {
        self.0.ticket_project_default(request, options).await
    }
}
