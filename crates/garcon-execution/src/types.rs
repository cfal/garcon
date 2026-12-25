use garcon_base::{
    errors::{DiagnosticError, ErrorInput, ErrorMetadata},
    panic_containment::ScopeGuard,
};
use garcon_contract::{chat_id::ChatId, chat_stop::ChatStopOutcome, error_codes::ErrorCode};
pub(crate) use garcon_remote_client::operation_result::contained_panic_error;
pub use garcon_remote_client::operation_result::{ExecutionOperationResult, contained_result};
use std::{error::Error, fmt, future::Future, pin::Pin, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    async_user_questions::AsyncQuestionReply,
    chat_command_contracts::{QueueEntryPlacement, SteerAcknowledgement, SteerDeliveryOutcome},
    script_permissions::ScriptTurnProfile,
    user_message_presentation::UserMessagePresentation,
    ws_requests::AgentCommandImage,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::AgentExecutionAdmission,
    services::{AgentSteerResult, AgentSteerTarget},
};
use garcon_js::Number;
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerKey, LedgerPin},
};
use garcon_stores::diagnostics::store_diagnostic;
use tokio_util::sync::CancellationToken;

use serde::{Deserialize, Serialize};

use crate::chat_execution_control_transitions::TransitionRejection;
use crate::control_state::{
    MAX_QUEUED_ATTACHMENT_BYTES, StoredChatExecutionControlState, StoredControlInput,
    clone_stored_chat_execution_control,
};
use crate::managed_operation::ManagedStopOutcome;
use crate::{
    execution_attempt::QueueExecutionAttempt,
    execution_ownership::{AdmissionAbortReason, ExecutionAdmission},
};
use crate::{
    session_types::{AgentSteerOptions, NativeForkTurnPlan, RunAgentTurnOptions},
    turn_identity::{TurnCommandType, TurnIdentity},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEntryMutationCode {
    NotFound,
    AlreadySent,
    InFlight,
    RevisionConflict,
    ReorderConflict,
    UnsupportedOrder,
    StaleDestination,
}

impl From<QueueEntryMutationCode> for ErrorCode {
    fn from(value: QueueEntryMutationCode) -> Self {
        match value {
            QueueEntryMutationCode::NotFound => ErrorCode::QUEUE_ENTRY_NOT_FOUND,
            QueueEntryMutationCode::AlreadySent => ErrorCode::QUEUE_ENTRY_ALREADY_SENT,
            QueueEntryMutationCode::InFlight => ErrorCode::QUEUE_ENTRY_IN_FLIGHT,
            QueueEntryMutationCode::RevisionConflict => ErrorCode::QUEUE_ENTRY_REVISION_CONFLICT,
            QueueEntryMutationCode::ReorderConflict => ErrorCode::QUEUE_ENTRY_REORDER_CONFLICT,
            QueueEntryMutationCode::UnsupportedOrder => ErrorCode::OPERATION_UNSUPPORTED,
            QueueEntryMutationCode::StaleDestination => ErrorCode::STALE_CHAT_OWNERSHIP,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{domain}")]
pub struct QueueEntryMutationError {
    #[source]
    pub domain: DomainError,
    pub control: Box<StoredChatExecutionControlState>,
}

impl QueueEntryMutationError {
    pub fn new(
        code: QueueEntryMutationCode,
        message: impl Into<String>,
        control: &StoredChatExecutionControlState,
    ) -> Self {
        let status = if code == QueueEntryMutationCode::NotFound {
            404
        } else {
            409
        };
        Self {
            domain: DomainError::new(code.into(), message, status, false),
            control: Box::new(clone_stored_chat_execution_control(control)),
        }
    }
}

impl DiagnosticError for QueueEntryMutationError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "QueueEntryMutationError",
            code: Some(self.domain.code.as_str()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{domain}")]
pub struct QueuePauseChangedError {
    #[source]
    pub domain: DomainError,
    pub control: Box<StoredChatExecutionControlState>,
}

impl QueuePauseChangedError {
    pub fn new(control: &StoredChatExecutionControlState) -> Self {
        Self {
            domain: DomainError::new(
                ErrorCode::QUEUE_PAUSE_CHANGED,
                "The queue pause changed before it could be resumed",
                409,
                false,
            ),
            control: Box::new(clone_stored_chat_execution_control(control)),
        }
    }
}

impl DiagnosticError for QueuePauseChangedError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "QueuePauseChangedError",
            code: Some(self.domain.code.as_str()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ControlTransitionError {
    #[error(transparent)]
    Domain(#[from] DomainError),
    #[error(transparent)]
    Mutation(#[from] QueueEntryMutationError),
    #[error(transparent)]
    Pause(#[from] QueuePauseChangedError),
}

impl ControlTransitionError {
    pub fn domain_error(&self) -> &DomainError {
        match self {
            Self::Domain(error) => error,
            Self::Mutation(error) => &error.domain,
            Self::Pause(error) => &error.domain,
        }
    }
}

impl DiagnosticError for ControlTransitionError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::Domain(error) => ErrorMetadata {
                name: error.kind.name(),
                code: Some(error.code.as_str()),
            },
            Self::Mutation(error) => error.diagnostic_metadata(),
            Self::Pause(error) => error.diagnostic_metadata(),
        }
    }
}

pub fn execution_error_input<'a>(error: &'a (dyn Error + 'static)) -> ErrorInput<'a> {
    match execution_diagnostic(error).or_else(|| store_diagnostic(error)) {
        Some(diagnostic) => ErrorInput::Diagnostic(diagnostic),
        None => ErrorInput::Error(error),
    }
}

fn execution_diagnostic<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a dyn DiagnosticError> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return Some(error);
            })*
        };
    }
    diagnostic!(
        crate::accepted_input_handler::ExecutionAggregateError,
        crate::accepted_input_transcript::MissingAcceptedInputRequestId,
        crate::chat_execution_coordinator::SharedCoordinatorError,
        crate::command_ledger::CommandLedgerError,
        crate::command_ledger::SteerIdentityCapacityError,
        crate::command_project_path::StartProjectUnavailableError,
        crate::command_validation_error::CommandValidationError,
        crate::queue_steer_error::QueueEntrySteerError,
        crate::session_commands::CommandExecutionControlError,
        crate::steering_errors::SteerDeliveryError,
        ControlTransitionError,
        QueueEntryMutationError,
        QueuePauseChangedError,
    );
    None
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCommandMutationResult {
    pub entry_id: String,
    pub control: StoredChatExecutionControlState,
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StopActiveTurnResult {
    pub outcome: ChatStopOutcome,
    pub control: StoredChatExecutionControlState,
}

pub type ServerControlInput = StoredControlInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UserInputCommandType {
    ChatStart,
    AgentRun,
    ForkRun,
    AgentCompact,
    Steer,
}

impl From<TurnCommandType> for UserInputCommandType {
    fn from(command_type: TurnCommandType) -> Self {
        match command_type {
            TurnCommandType::ChatStart => Self::ChatStart,
            TurnCommandType::AgentRun => Self::AgentRun,
            TurnCommandType::ForkRun => Self::ForkRun,
            TurnCommandType::AgentCompact => Self::AgentCompact,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserInputAdmissionOptions {
    pub client_request_id: Option<String>,
    pub client_message_id: Option<String>,
    pub transcript_view_id: Option<String>,
    pub turn_id: Option<String>,
    pub model: Option<String>,
    pub images: Option<Vec<AgentCommandImage>>,
    pub excluded_resend_ordinals: Option<Vec<Number>>,
    pub question_reply: Option<AsyncQuestionReply>,
    pub inter_agent_message:
        Option<garcon_contract::chat_message_coercion::InterAgentMessageMetadata>,
    pub command_type: Option<UserInputCommandType>,
    pub created_at: Option<String>,
    pub user_message_presentation: Option<UserMessagePresentation>,
    pub managed_script_origin: bool,
    pub script_profile: ScriptTurnProfile,
    pub script_control_guard: Option<crate::control_state::ScriptControlCheck>,
    pub workflow_control_guard: Option<crate::workflow_control::WorkflowControlCheck>,
    pub run_dispatch_fence: Option<crate::session_commands::RunDispatchFence>,
    pub fork_dispatch_fence: Option<crate::fork_commands::ForkDispatchFence>,
    pub cli_authority: Option<CliInputAuthority>,
}

#[derive(Clone)]
pub struct CliInputAuthority(pub garcon_interface::domain_error::AssertAuthority);

impl std::fmt::Debug for CliInputAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliInputAuthority").finish_non_exhaustive()
    }
}

impl PartialEq for CliInputAuthority {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl UserInputAdmissionOptions {
    pub(crate) fn from_run_options(
        options: &RunAgentTurnOptions,
        user_message_presentation: Option<UserMessagePresentation>,
    ) -> Self {
        Self {
            client_request_id: options.client_request_id.clone(),
            client_message_id: options.client_message_id.clone(),
            transcript_view_id: options.transcript_view_id.clone(),
            turn_id: options.turn_id.clone(),
            model: options.model.clone(),
            images: options.images.clone(),
            excluded_resend_ordinals: options.excluded_resend_ordinals.clone(),
            question_reply: options.question_reply.clone(),
            inter_agent_message: options.inter_agent_message.clone(),
            command_type: options.command_type.map(Into::into),
            created_at: options.created_at.clone(),
            user_message_presentation,
            managed_script_origin: options.managed_script_origin,
            script_profile: if options.literal_script_reply
                || options.script_control_guard.is_some()
            {
                ScriptTurnProfile::Unattended
            } else {
                options.script_profile
            },
            script_control_guard: options.script_control_guard.clone(),
            workflow_control_guard: options.workflow_control_guard.clone(),
            run_dispatch_fence: options.run_dispatch_fence.clone(),
            fork_dispatch_fence: options.fork_dispatch_fence.clone(),
            cli_authority: options.cli_authority.clone().map(CliInputAuthority),
        }
    }

    pub(crate) fn script_preamble_profile(&self) -> ScriptTurnProfile {
        if self.managed_script_origin && self.script_profile != ScriptTurnProfile::Interactive {
            ScriptTurnProfile::EmitOnly
        } else if self.cli_authority.is_some()
            || self
                .workflow_control_guard
                .as_ref()
                .is_some_and(|guard| guard.reserved_turn.is_none())
        {
            ScriptTurnProfile::Unattended
        } else {
            self.script_profile
        }
    }
}

#[cfg(test)]
mod script_preamble_tests {
    use super::*;

    #[test]
    fn managed_resume_guidance_respects_the_turn_profile() {
        use crate::workflow_control::{WorkflowControlCheck, WorkflowTurnReservation};
        for (profile, guidance) in [
            (
                ScriptTurnProfile::Interactive,
                ScriptTurnProfile::Interactive,
            ),
            (ScriptTurnProfile::Unattended, ScriptTurnProfile::EmitOnly),
        ] {
            let mut guard = WorkflowControlCheck::new(|| Ok(()));
            guard.reserved_turn = Some(WorkflowTurnReservation {
                turn_id: "reserved".into(),
                script_profile: profile,
            });
            let mut options = RunAgentTurnOptions::default();
            guard.bind_run(&mut options);
            assert_eq!(options.script_profile, profile);
            assert!(options.managed_script_origin);
            let admission = UserInputAdmissionOptions::from_run_options(&options, None);
            assert_eq!(admission.script_preamble_profile(), guidance);
        }
    }

    #[test]
    fn synthetic_controls_cannot_inherit_interactive_script_guidance() {
        let mut options = RunAgentTurnOptions {
            script_profile: ScriptTurnProfile::Interactive,
            ..Default::default()
        };
        let profile = |options: &RunAgentTurnOptions| {
            UserInputAdmissionOptions::from_run_options(options, None).script_preamble_profile()
        };
        assert_eq!(profile(&options), ScriptTurnProfile::Interactive);
        options.workflow_control_guard = Some(crate::workflow_control::WorkflowControlCheck::new(
            || Ok(()),
        ));
        assert_eq!(profile(&options), ScriptTurnProfile::Unattended);
        options.workflow_control_guard = None;
        options.literal_script_reply = true;
        assert_eq!(profile(&options), ScriptTurnProfile::Unattended);
        options.literal_script_reply = false;
        options.script_control_guard = Some(crate::control_state::ScriptControlCheck::from_turn(
            ScriptTurnProfile::Interactive,
            false,
            || true,
        ));
        assert_eq!(profile(&options), ScriptTurnProfile::Unattended);
        options.managed_script_origin = true;
        assert_eq!(profile(&options), ScriptTurnProfile::EmitOnly);
        options.script_control_guard = None;
        assert_eq!(profile(&options), ScriptTurnProfile::Interactive);
        options.script_profile = ScriptTurnProfile::EmitOnly;
        assert_eq!(profile(&options), ScriptTurnProfile::EmitOnly);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedExecutionCommand<EntryId = Option<String>> {
    pub key: String,
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub turn_id: Option<String>,
    pub entry_id: EntryId,
}

impl AcceptedExecutionCommand<String> {
    pub(crate) fn for_settlement(&self) -> AcceptedExecutionCommand {
        AcceptedExecutionCommand {
            key: self.key.clone(),
            chat_id: self.chat_id.clone(),
            client_request_id: self.client_request_id.clone(),
            turn_id: self.turn_id.clone(),
            entry_id: Some(self.entry_id.clone()),
        }
    }
}

pub struct PreScheduleFailure<'a> {
    pub error: &'a (dyn Error + 'static),
    pub retryable: bool,
    pub preserve_fork_preparation: bool,
}

#[async_trait(?Send)]
pub trait CommandSettlementPort {
    async fn mark_scheduled(
        &self,
        command: &AcceptedExecutionCommand,
        turn_id: Option<&str>,
    ) -> ExecutionOperationResult<()>;
    async fn mark_pre_schedule_failure(
        &self,
        command: &AcceptedExecutionCommand,
        failure: PreScheduleFailure<'_>,
    ) -> ExecutionOperationResult<()>;
    async fn settle_queue_mutation(
        &self,
        command: &AcceptedExecutionCommand,
        entry_id: &str,
    ) -> ExecutionOperationResult<()>;
    async fn settle_queue_mutation_failure(
        &self,
        command: &AcceptedExecutionCommand,
        error: &(dyn Error + 'static),
    ) -> ExecutionOperationResult<()>;
    async fn settle_steer_success(
        &self,
        command: &AcceptedExecutionCommand,
        turn_id: &str,
        acknowledgement: SteerAcknowledgement,
    ) -> ExecutionOperationResult<()>;
    async fn settle_steer_failure(
        &self,
        command: &AcceptedExecutionCommand,
        error: &(dyn Error + 'static),
        delivery_outcome: Option<SteerDeliveryOutcome>,
    ) -> ExecutionOperationResult<()>;
    async fn settle_operation_failure(
        &self,
        command: &AcceptedExecutionCommand,
        error: &(dyn Error + 'static),
    ) -> ExecutionOperationResult<()>;
    async fn settle_duplicate_input(
        &self,
        command: &AcceptedExecutionCommand,
    ) -> ExecutionOperationResult<()>;
}

pub type LocalExecutionFuture<'a, T = ()> =
    Pin<Box<dyn Future<Output = ExecutionOperationResult<T>> + 'a>>;
pub type DirectDispatch =
    Box<dyn FnOnce(Rc<dyn AgentExecutionAdmission>) -> LocalExecutionFuture<'static>>;
pub type BeforeFailureRelease =
    Box<dyn FnOnce(AdmissionAbortReason) -> LocalExecutionFuture<'static>>;
pub(crate) type AfterPendingRegistered<'a> =
    Box<dyn FnOnce(String) -> LocalExecutionFuture<'a> + 'a>;
pub type PrepareSteerDelivery<'a> = Box<dyn FnOnce() -> LocalExecutionFuture<'a> + 'a>;

pub struct PreparedTurnLedger {
    pub(crate) key: LedgerKey,
    pub(crate) pin: LedgerPin,
    pub(crate) view: TranscriptViewId,
}

#[async_trait(?Send)]
pub trait AgentTurnRunnerPort {
    async fn run_agent_turn(
        &self,
        chat_id: &str,
        command: &str,
        options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()>;
    async fn run_prepared_agent_turn(
        &self,
        _command: &str,
        _options: RunAgentTurnOptions,
        _prepared: PreparedTurnLedger,
    ) -> ExecutionOperationResult<()> {
        Err("This turn runner does not accept prepared ledger views".into())
    }
    async fn capture_steer_target(
        &self,
        chat_id: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>>;
    async fn steer_input(
        &self,
        chat_id: &str,
        input: &str,
        options: &AgentSteerOptions,
        target: Option<&AgentSteerTarget>,
        prepare_delivery: PrepareSteerDelivery<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<AgentSteerResult>;
    async fn abort_session(&self, chat_id: &str) -> ExecutionOperationResult<bool>;
    fn is_chat_running(&self, chat_id: &str) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectInputPreparationOperation {
    ChatStart,
    ForkRun,
    AgentHandoff,
}

impl DirectInputPreparationOperation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatStart => "chat-start",
            Self::ForkRun => "fork-run",
            Self::AgentHandoff => "agent-handoff",
        }
    }
}

pub struct DirectInputPreparationContext<'a> {
    pub signal: &'a CancellationToken,
    pub assert_admission_active: &'a dyn Fn() -> ExecutionOperationResult<()>,
}

#[derive(Debug, Default)]
pub struct DirectInputPreparationOutcome {
    pub native_fork: Option<NativeForkTurnPlan>,
}

#[async_trait(?Send)]
pub trait DirectInputPreparation {
    fn operation(&self) -> DirectInputPreparationOperation;
    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<DirectInputPreparationOutcome>;
    async fn compensate(&self) -> ExecutionOperationResult<()>;
}

pub struct AcceptedDirectInput {
    pub command: AcceptedExecutionCommand,
    pub content: String,
    pub options: RunAgentTurnOptions,
    pub settlement: Rc<dyn CommandSettlementPort>,
    pub preparation: Option<Rc<dyn DirectInputPreparation>>,
    pub dispatch: Option<DirectDispatch>,
    pub user_message_presentation: Option<UserMessagePresentation>,
    pub admission_deadline: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DirectInputScheduleOutcome {
    Scheduled,
    Duplicate,
}

pub struct AcceptedDirectOperation {
    pub command: AcceptedExecutionCommand,
    pub settlement: Rc<dyn CommandSettlementPort>,
    pub dispatch: DirectDispatch,
    pub admission_deadline: Option<f64>,
}

pub struct AcceptedQueueCreate {
    pub expected_queue_destination:
        Option<garcon_contract::chat_command_contracts::QueueDestination>,
    pub owner: Option<crate::control_state::QueueOwnerPlan>,
    pub handoff: Option<Box<garcon_contract::chat_command_contracts::AgentHandoffRequest>>,
    pub command: AcceptedExecutionCommand<String>,
    pub content: String,
    pub images: Vec<AgentCommandImage>,
    pub client_message_id: String,
    pub transcript_view_id: String,
    pub excluded_resend_ordinals: Option<Vec<Number>>,
    pub script_profile: ScriptTurnProfile,
    pub settlement: Rc<dyn CommandSettlementPort>,
    pub admission_deadline: Option<f64>,
}

pub struct AcceptedQueueReplace {
    pub command: AcceptedExecutionCommand<String>,
    pub content: String,
    pub expected_revision: u64,
    pub settlement: Rc<dyn CommandSettlementPort>,
}

pub struct AcceptedQueueDelete {
    pub command: AcceptedExecutionCommand<String>,
    pub settlement: Rc<dyn CommandSettlementPort>,
}

pub struct AcceptedQueueMove {
    pub command: AcceptedExecutionCommand<String>,
    pub target_entry_id: String,
    pub placement: QueueEntryPlacement,
    pub expected_reorder_revision: u64,
    pub expected_source_revision: u64,
    pub expected_target_revision: u64,
    pub settlement: Rc<dyn CommandSettlementPort>,
}

#[derive(Debug, Clone)]
pub struct CapturedSteerTarget {
    pub attempt: Rc<QueueExecutionAttempt>,
    pub turn_id: String,
    pub client_request_id: Option<String>,
    pub provider_target: Option<AgentSteerTarget>,
    pub deadline: Option<f64>,
}

impl CapturedSteerTarget {
    pub fn identity(&self) -> TurnIdentity {
        TurnIdentity {
            turn_id: Some(self.turn_id.clone()),
            client_request_id: self.client_request_id.clone(),
        }
    }
}

pub enum CapturedControlOffer {
    Delivered,
    AfterTurn { attempt: Rc<QueueExecutionAttempt> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerControlDisposition {
    Delivered,
    Queued,
}

pub enum ServerControlOffer {
    Delivered,
    AfterTurn { attempt: Rc<QueueExecutionAttempt> },
    Queued,
}

pub struct AcceptedSteerInput<EntryId = Option<String>> {
    pub question_reply: Option<AsyncQuestionReply>,
    pub command: AcceptedExecutionCommand<EntryId>,
    pub content: String,
    pub provider_content: String,
    pub client_message_id: String,
    pub transcript_view_id: String,
    pub target: CapturedSteerTarget,
    pub settlement: Rc<dyn CommandSettlementPort>,
    pub user_message_presentation: Option<UserMessagePresentation>,
}

pub struct AcceptedQueueEntrySteer {
    pub steer: AcceptedSteerInput<String>,
    pub expected_revision: u64,
    pub expected_reorder_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedSteerOutcome {
    pub turn_id: String,
    pub acknowledgement: Option<SteerAcknowledgement>,
}

#[derive(Debug, Serialize)]
pub struct AcceptedQueueEntrySteerOutcome {
    #[serde(flatten)]
    pub outcome: AcceptedSteerOutcome,
    pub control: StoredChatExecutionControlState,
}

pub struct AcceptedQueueSteerCreate {
    pub command: AcceptedExecutionCommand<String>,
    pub content: String,
    pub client_message_id: String,
    pub transcript_view_id: String,
    pub settlement: Rc<dyn CommandSettlementPort>,
}

pub struct AcceptedQueueEntrySteerMark {
    pub command: AcceptedExecutionCommand<String>,
    pub expected_revision: u64,
    pub expected_reorder_revision: u64,
    pub settlement: Rc<dyn CommandSettlementPort>,
}

#[async_trait(?Send)]
pub trait ProjectAdmissionPort {
    async fn resolve_available(
        &self,
        chat_id: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<String>;
    async fn assert_available(
        &self,
        chat_id: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<()> {
        self.resolve_available(chat_id, deadline).await.map(drop)
    }
}

pub trait QueuedAttachmentAdmissionPort {
    fn assert_supported(
        &self,
        chat_id: &str,
        attachments: &[AgentCommandImage],
    ) -> ExecutionOperationResult<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DrainSuppressionReason {
    Abort,
    ManualStop,
    Deletion,
}

#[derive(Debug, Clone)]
pub struct DirectTurnReservation {
    pub chat_id: ChatId,
    pub reservation_id: String,
    pub execution_admission: Rc<ExecutionAdmission>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSnapshotReservation {
    pub chat_id: String,
    pub reservation_id: String,
    #[serde(skip)]
    pub(crate) release: Option<Rc<SnapshotReleaseGuard>>,
}

impl TranscriptSnapshotReservation {
    pub fn new(chat_id: String, reservation_id: String) -> Self {
        Self {
            chat_id,
            reservation_id,
            release: None,
        }
    }
}

impl fmt::Debug for TranscriptSnapshotReservation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TranscriptSnapshotReservation")
            .field("chat_id", &self.chat_id)
            .field("reservation_id", &self.reservation_id)
            .finish()
    }
}

impl PartialEq for TranscriptSnapshotReservation {
    fn eq(&self, other: &Self) -> bool {
        self.chat_id == other.chat_id && self.reservation_id == other.reservation_id
    }
}

impl Eq for TranscriptSnapshotReservation {}

pub(crate) type SnapshotReleaseGuard = ScopeGuard<Box<dyn FnOnce()>>;

#[async_trait(?Send)]
pub trait ChatExecutionCommands {
    async fn delete_chat_queue_file(&self, chat_id: &str) -> ExecutionOperationResult<()>;
    async fn schedule_direct_input(
        &self,
        input: AcceptedDirectInput,
    ) -> ExecutionOperationResult<DirectInputScheduleOutcome>;
    async fn run_initial_input(&self, input: AcceptedDirectInput) -> ExecutionOperationResult<()>;
    async fn schedule_direct_operation(
        &self,
        input: AcceptedDirectOperation,
    ) -> ExecutionOperationResult<()>;
    async fn enqueue_accepted(
        &self,
        input: AcceptedQueueCreate,
    ) -> ExecutionOperationResult<crate::chat_execution_control_operations::QueueEntryMutationResult>;
    async fn replace_accepted(
        &self,
        input: AcceptedQueueReplace,
    ) -> ExecutionOperationResult<crate::chat_execution_control_operations::QueueEntryMutationResult>;
    async fn delete_accepted(
        &self,
        input: AcceptedQueueDelete,
    ) -> ExecutionOperationResult<QueueCommandMutationResult>;
    async fn move_accepted(
        &self,
        input: AcceptedQueueMove,
    ) -> ExecutionOperationResult<crate::chat_execution_control_operations::QueueMoveResult>;
    async fn capture_steer_target(
        &self,
        chat_id: &str,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>>;
    async fn deliver_accepted_steer(
        &self,
        input: AcceptedSteerInput,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome>;
    async fn deliver_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteer,
    ) -> ExecutionOperationResult<AcceptedQueueEntrySteerOutcome>;
    async fn enqueue_accepted_steer(
        &self,
        input: AcceptedQueueSteerCreate,
    ) -> ExecutionOperationResult<QueueCommandMutationResult>;
    async fn mark_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteerMark,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn recover_queue_entry_steer(
        &self,
        chat_id: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn stop_active_turn(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StopActiveTurnResult>;
    async fn interrupt_active_turn(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<ChatStopOutcome>;
    async fn stop_exact_turn(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<ManagedStopOutcome>;
    async fn abort_for_chat_deletion(&self, chat_id: &str) -> ExecutionOperationResult<bool>;
    fn rollback_chat_deletion(&self, chat_id: &str) -> ExecutionOperationResult<()>;
    fn reserve_transcript_snapshot(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation>;
    fn replace_turn_with_transcript_snapshot_reservation(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation>;
    async fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()>;
    async fn wait_for_dispatches(&self) -> ExecutionOperationResult<()>;
    fn owns_execution(&self, chat_id: &str) -> bool;
    async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    fn with_chat_execution_control<'a, T: 'a>(
        &'a self,
        chat_id: &'a str,
        operation: impl FnOnce(StoredChatExecutionControlState) -> LocalExecutionFuture<'a, T> + 'a,
    ) -> LocalExecutionFuture<'a, T>
    where
        Self: Sized;
    async fn clear_chat_queue(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn discard_pending_chat_input(
        &self,
        chat_id: &str,
        check_binding: &dyn Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn pause_chat_queue(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn resume_chat_queue(
        &self,
        chat_id: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn resume_and_drain(
        &self,
        chat_id: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
}

#[async_trait(?Send)]
pub trait ChatExecutionQueries {
    async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    fn owns_execution(&self, chat_id: &str) -> bool;
    fn is_chat_turn_reserved(&self, chat_id: &str) -> bool;
    fn get_turn_reserved_chat_ids(&self) -> Vec<String>;
    fn is_chat_stop_in_flight(&self, chat_id: &str) -> bool;
}

pub(crate) fn execution_turn_identity(turn: &TurnIdentity) -> Option<TurnIdentity> {
    let identity = TurnIdentity {
        turn_id: turn.turn_id.as_ref().filter(|id| !id.is_empty()).cloned(),
        client_request_id: turn
            .client_request_id
            .as_ref()
            .filter(|id| !id.is_empty())
            .cloned(),
    };
    (identity.turn_id.is_some() || identity.client_request_id.is_some()).then_some(identity)
}

pub fn transition_error(
    rejection: &TransitionRejection,
    control: &StoredChatExecutionControlState,
) -> ControlTransitionError {
    use QueueEntryMutationCode as Code;
    use TransitionRejection::*;
    let entry_error = |code, message| QueueEntryMutationError::new(code, message, control).into();
    match rejection {
        ValidationFailed => DomainError::new(ErrorCode::VALIDATION_FAILED, "content or attachments are required", 400, false).into(),
        IdempotencyConflict { client_message_id } => DomainError::new(
            ErrorCode::IDEMPOTENCY_CONFLICT,
            format!("Client message {client_message_id} was already queued with different content"), 409, false,
        ).into(),
        QueueEntryNotFound { .. } => entry_error(Code::NotFound, "This queued message is no longer available"),
        QueueEntryAlreadySent { .. } => entry_error(Code::AlreadySent, "This queued message has already been sent"),
        QueueEntryInFlight { .. } => entry_error(Code::InFlight, "This queued message is already being steered"),
        QueueEntryRevisionConflict { .. } => entry_error(Code::RevisionConflict, "This queued message changed before it could be saved"),
        QueueEntryReorderConflict => entry_error(Code::ReorderConflict, "The queue order changed before the item could be moved"),
        QueuePauseChanged => QueuePauseChangedError::new(control).into(),
        ControlInputQueueFull => DomainError::new(ErrorCode::CONTROL_INPUT_QUEUE_FULL, "The inter-agent control input lane is full", 409, false).into(),
        QueueAttachmentsFull => DomainError::new(
            ErrorCode::QUEUE_ATTACHMENTS_FULL,
            format!(
                "Queued attachments are limited to {} MB per chat. Send or remove queued messages with attachments first.",
                MAX_QUEUED_ATTACHMENT_BYTES / (1024 * 1024),
            ),
            409, false,
        ).into(),
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use garcon_contract::{
        chat_command_contracts::CommandErrorCode, project_resolution::ProjectUnavailableReason,
    };
    use garcon_interface::diagnostics::error_metadata;
    use garcon_js::InvalidTimeValue;
    use garcon_stores::api_providers::endpoint_resolver::{
        ModelSelectionError, ModelSelectionErrorCode,
    };
    use garcon_stores::chat_boards::errors::ChatBoardDomainError;

    use super::*;
    use crate::{
        accepted_input_handler::ExecutionAggregateError,
        accepted_input_transcript::MissingAcceptedInputRequestId,
        chat_execution_coordinator::SharedCoordinatorError,
        command_ledger::{CommandLedgerError, SteerIdentityCapacityError},
        command_project_path::StartProjectUnavailableError,
        command_validation_error::CommandValidationError,
        control_state::empty_stored_chat_execution_control,
        queue_steer_error::QueueEntrySteerError,
        session_commands::CommandExecutionControlError,
        steering_errors::{SteerDeliveryError, SteerDeliveryFailureOutcome},
    };

    type Case = (Box<dyn Error>, &'static str, Option<&'static str>);

    fn missing_file() -> Box<dyn Error> {
        std::io::Error::from(std::io::ErrorKind::NotFound).into()
    }

    fn validation() -> CommandValidationError {
        CommandValidationError::new(ErrorCode::VALIDATION_FAILED, "Invalid", 400, false)
    }

    fn queue_mutation(code: QueueEntryMutationCode) -> QueueEntryMutationError {
        QueueEntryMutationError::new(
            code,
            "Queue changed",
            &empty_stored_chat_execution_control("server"),
        )
    }

    fn cases() -> Vec<Case> {
        let control = empty_stored_chat_execution_control("server");
        let steer_code = CommandErrorCode::try_from(ErrorCode::STEER_TURN_CHANGED).unwrap();
        let mut cases: Vec<Case> = vec![
            (
                Box::new(ExecutionAggregateError {
                    primary: Rc::new(missing_file()),
                    secondary: missing_file(),
                    message: "Aggregate".into(),
                }),
                "AggregateError",
                None,
            ),
            (Box::new(MissingAcceptedInputRequestId), "TypeError", None),
            (
                Box::new(SharedCoordinatorError(Rc::new(Box::new(validation())))),
                "CommandValidationError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(SharedCoordinatorError(Rc::new(missing_file()))),
                "Error",
                Some("ENOENT"),
            ),
            (
                Box::new(CommandLedgerError::InvalidSteerIdentityLimit),
                "Error",
                None,
            ),
            (
                Box::new(CommandLedgerError::StaleIdentityIndex("turn".into())),
                "Error",
                None,
            ),
            (
                Box::new(CommandLedgerError::TurnAlreadyOwned("turn".into())),
                "Error",
                None,
            ),
            (
                Box::new(CommandLedgerError::from(SteerIdentityCapacityError)),
                "SteerIdentityCapacityError",
                None,
            ),
            (
                Box::new(CommandLedgerError::from(InvalidTimeValue)),
                "RangeError",
                None,
            ),
            (
                Box::new(SteerIdentityCapacityError),
                "SteerIdentityCapacityError",
                None,
            ),
            (
                Box::new(StartProjectUnavailableError {
                    reason: ProjectUnavailableReason::NotFound,
                    validation: validation(),
                }),
                "StartProjectUnavailableError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(validation()),
                "CommandValidationError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(QueueEntrySteerError::new(
                    steer_code,
                    "Turn changed",
                    409,
                    SteerDeliveryOutcome::NotSent,
                    Some(&control),
                    None,
                )),
                "QueueEntrySteerError",
                Some("STEER_TURN_CHANGED"),
            ),
            (
                Box::new(CommandExecutionControlError {
                    validation: validation(),
                    control: Box::new(control.clone()),
                }),
                "CommandExecutionControlError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(SteerDeliveryError::new(
                    missing_file(),
                    SteerDeliveryFailureOutcome::NotSent,
                )),
                "SteerDeliveryError",
                Some("STEER_NOT_DELIVERED"),
            ),
            (
                Box::new(SteerDeliveryError::new(
                    missing_file(),
                    SteerDeliveryFailureOutcome::Unknown,
                )),
                "SteerDeliveryError",
                Some("STEER_OUTCOME_UNKNOWN"),
            ),
            (
                Box::new(ControlTransitionError::from(DomainError::new_validation(
                    "Invalid",
                ))),
                "ValidationDomainError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(ControlTransitionError::from(queue_mutation(
                    QueueEntryMutationCode::NotFound,
                ))),
                "QueueEntryMutationError",
                Some("QUEUE_ENTRY_NOT_FOUND"),
            ),
            (
                Box::new(ControlTransitionError::from(QueuePauseChangedError::new(
                    &control,
                ))),
                "QueuePauseChangedError",
                Some("QUEUE_PAUSE_CHANGED"),
            ),
            (
                Box::new(QueuePauseChangedError::new(&control)),
                "QueuePauseChangedError",
                Some("QUEUE_PAUSE_CHANGED"),
            ),
            (
                Box::new(ModelSelectionError::new(
                    "No model",
                    ModelSelectionErrorCode::ModelNotFound,
                )),
                "ModelSelectionError",
                Some("MODEL_NOT_FOUND"),
            ),
        ];
        for (code, expected) in [
            (QueueEntryMutationCode::NotFound, "QUEUE_ENTRY_NOT_FOUND"),
            (
                QueueEntryMutationCode::AlreadySent,
                "QUEUE_ENTRY_ALREADY_SENT",
            ),
            (QueueEntryMutationCode::InFlight, "QUEUE_ENTRY_IN_FLIGHT"),
            (
                QueueEntryMutationCode::RevisionConflict,
                "QUEUE_ENTRY_REVISION_CONFLICT",
            ),
            (
                QueueEntryMutationCode::ReorderConflict,
                "QUEUE_ENTRY_REORDER_CONFLICT",
            ),
        ] {
            cases.push((
                Box::new(queue_mutation(code)),
                "QueueEntryMutationError",
                Some(expected),
            ));
        }
        cases
    }

    #[test]
    fn every_execution_diagnostic_error_keeps_its_name_and_code_once_erased() {
        for (error, name, code) in cases() {
            let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
                panic!("{name} is not resolved");
            };
            let metadata = diagnostic.diagnostic_metadata();
            assert_eq!((metadata.name, metadata.code), (name, code), "{error}");
        }
        assert!(matches!(
            execution_error_input(missing_file().as_ref()),
            ErrorInput::Error(_)
        ));
    }

    #[test]
    fn execution_error_input_preserves_erased_board_diagnostics() {
        let error: Box<dyn Error> = Box::new(ChatBoardDomainError::new(
            "CHAT_BOARD_REVISION_CONFLICT",
            "Board changed",
            409,
            true,
        ));
        let metadata = match execution_error_input(error.as_ref()) {
            ErrorInput::Diagnostic(error) => error.diagnostic_metadata(),
            ErrorInput::Error(error) => error_metadata(error),
            _ => panic!("expected an erased error"),
        };
        assert_eq!(metadata.name, "ChatBoardDomainError");
        assert_eq!(metadata.code, Some("CHAT_BOARD_REVISION_CONFLICT"));
    }
}
