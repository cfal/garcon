use async_trait::async_trait;
use garcon_base::{domain_error::DomainError, operation_result::ExecutionOperationResult};
use garcon_contract::{start_selection::ResolvedStartSelection, workflows::WorkflowAction};
use garcon_execution::managed_operation::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedStopOutcome,
    ManagedTurnEvent, ManagedTurnKey, observer::ManagedTurnAlreadyWatched,
};
use garcon_stores::workflows::records::{CheckpointCapture, RunSnapshot};

pub(crate) struct LaunchCheck<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) snapshot: &'a RunSnapshot,
    pub(crate) action: &'a WorkflowAction,
    pub(crate) fork_source: Option<&'a CheckpointCapture>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovedLaunch {
    pub(crate) executor_id: String,
    pub(crate) project_path: String,
    pub(crate) agent_id: String,
    pub(crate) selection: ResolvedStartSelection,
}

pub(crate) trait LaunchAdmission {
    fn recheck(&self, check: &LaunchCheck<'_>) -> Result<ApprovedLaunch, DomainError>;
}

#[async_trait(?Send)]
pub(crate) trait TurnEvents {
    async fn next(&mut self) -> Option<ManagedTurnEvent>;
}

#[async_trait(?Send)]
pub(crate) trait ManagedExecution {
    fn watch(&self, turn: ManagedTurnKey)
    -> Result<Box<dyn TurnEvents>, ManagedTurnAlreadyWatched>;

    async fn start(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError>;

    async fn fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError>;

    async fn stop(&self, turn: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome>;
}
