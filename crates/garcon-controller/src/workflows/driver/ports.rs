use async_trait::async_trait;
use garcon_contract::{
    script::{ScriptStepReply, ScriptStepRequest},
    script_permissions::ScriptPermissions,
    start_selection::ResolvedStartSelection,
    workflows::WorkflowAction,
};
use garcon_execution::managed_operation::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedSignalIntake,
    ManagedSignalScript, ManagedStopOutcome, ManagedTurnEvent, ManagedTurnKey,
    observer::{ManagedPermissionWatch, ManagedWatchError},
};
use garcon_interface::domain_error::DomainError;
use garcon_remote_client::operation_result::ExecutionOperationResult;
use garcon_stores::workflows::records::CheckpointCapture;
use tokio_util::sync::CancellationToken;

use super::super::launch::LaunchBatch;

#[async_trait(?Send)]
pub(crate) trait SignalScriptExecutor {
    async fn ensure_ready(&self, occurrence: &ManagedSignalScript) -> bool {
        self.is_current(occurrence)
    }

    fn is_current(&self, occurrence: &ManagedSignalScript) -> bool;

    async fn step(
        &self,
        request: ScriptStepRequest,
        cancel: &CancellationToken,
    ) -> ExecutionOperationResult<ScriptStepReply>;
}

pub(crate) struct LaunchCheck<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) action: &'a WorkflowAction,
    pub(crate) fork_source: Option<&'a CheckpointCapture>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AdmissionGeneration(pub(crate) u64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovedLaunch {
    pub(crate) executor_id: String,
    pub(crate) project_path: String,
    pub(crate) requested_project_path: String,
    pub(crate) agent_id: String,
    pub(crate) selection: ResolvedStartSelection,
    pub(crate) script_permissions: Option<ScriptPermissions>,
    pub(crate) generation: AdmissionGeneration,
}

impl ApprovedLaunch {
    pub(crate) fn same_launch(&self, other: &ApprovedLaunch) -> bool {
        self.executor_id == other.executor_id
            && self.project_path == other.project_path
            && self.requested_project_path == other.requested_project_path
            && self.agent_id == other.agent_id
            && self.selection == other.selection
            && self.script_permissions == other.script_permissions
    }
}

#[async_trait(?Send)]
pub(crate) trait LaunchAdmission {
    fn executor_ready(&self, executor_id: &str) -> bool;

    fn generation(&self) -> AdmissionGeneration;

    async fn refresh_script_ready(&self, executor_id: &str) -> bool;

    async fn recheck(
        &self,
        batch: &mut LaunchBatch<'_>,
        check: &LaunchCheck<'_>,
    ) -> Result<ApprovedLaunch, DomainError>;

    fn confirm(
        &self,
        check: &LaunchCheck<'_>,
        approved: &ApprovedLaunch,
    ) -> Result<(), DomainError>;
}

#[async_trait(?Send)]
pub(crate) trait TurnEvents {
    async fn next(&mut self) -> Option<ManagedTurnEvent>;
}

#[async_trait(?Send)]
pub(crate) trait ManagedExecution {
    fn watch(
        &self,
        turn: ManagedTurnKey,
        intake: ManagedSignalIntake,
        permissions: Option<ManagedPermissionWatch>,
    ) -> Result<Box<dyn TurnEvents>, ManagedWatchError>;

    fn signal_script_executor(&self, _executor_id: &str) -> Option<Box<dyn SignalScriptExecutor>> {
        None
    }

    fn start_signal_script(
        &self,
        _occurrence: &ManagedSignalScript,
    ) -> (
        Option<garcon_ledger::store::LedgerKey>,
        Option<garcon_base::subscription::Subscription>,
    ) {
        (None, None)
    }

    async fn record_signal_script(
        &self,
        _occurrence: &ManagedSignalScript,
        _key: Option<garcon_ledger::store::LedgerKey>,
        _status: garcon_contract::script_result::ScriptResultStatus,
        _code: Option<String>,
        _cancel: &CancellationToken,
        _shutdown: &CancellationToken,
    ) {
    }

    async fn start(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError>;

    async fn fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError>;

    async fn stop(&self, turn: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome>;

    async fn interrupt_review(
        &self,
        turn: &ManagedTurnKey,
    ) -> ExecutionOperationResult<ManagedStopOutcome>;
}
