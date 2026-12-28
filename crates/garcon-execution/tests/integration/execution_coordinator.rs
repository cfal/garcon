use std::{
    cell::{Cell, RefCell},
    error::Error,
    future::Future,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    detached_failures::DetachedFailures,
    keyed_lock::KeyedLock,
    log::create_logger,
    panic_containment::{contain_future, test_fault},
    subscription::Subscription,
};
use garcon_cases::{CaseError, replay, text};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_command_contracts::SteerDeliveryOutcome,
    chat_modes::PermissionMode,
    chat_stop::ChatStopOutcome,
    chat_types::UserMessage,
    error_codes::ErrorCode,
    project_resolution::ProjectUnavailableReason,
    queue_state::{QueuePause, QueuePauseKind},
    script_permissions::ScriptTurnProfile,
    transcript_notice_details::TranscriptNoticeDetail,
    ws_requests::AgentCommandImage,
};
use garcon_execution::{
    accepted_input_transcript::{
        AcceptedInputTranscriptPort, AcceptedInputTranscriptResult, IdentifiedUserInput,
    },
    chat_command_settlement::ChatCommandSettlement,
    chat_execution_control_repository::{
        ChatExecutionControlRepository, InMemoryChatExecutionControlRepository,
    },
    chat_execution_coordinator::{
        ChatExecutionCoordinator, ChatExecutionCoordinatorDeps, ChatExecutionCoordinatorHost,
        ChatExecutionCoordinatorOptions, ProcessingInvalidation, RunEndedCommittedCallback,
        RunEndedCommittedListener, RunEndedCommittedSource,
    },
    command_ledger::{CommandLedger, LedgerAcceptInput, LedgerAcceptResult},
    control_input_delivery::ControlInputSignal,
    control_state::{StoredControlInputEntry, StoredControlReceipt, StoredQueueEntryStatus},
    managed_operation::DirectDispatchCertainty,
    queue_steer_error::QueueEntrySteerError,
    session_types::{AgentSteerOptions, RunAgentTurnOptions},
    transcript_mutation::TranscriptMutationCoordinator,
    turn_identity::TurnIdentity,
    turn_terminal_settlement::{
        AgentTurnSettlementOutcome, TurnEventMetadata, WorkingDirectorySettlement,
        WorkingDirectorySettlementPort,
    },
    types::{
        AcceptedExecutionCommand, AcceptedQueueEntrySteer, AcceptedQueueSteerCreate,
        AcceptedSteerInput, AgentTurnRunnerPort, ChatExecutionCommands, ChatExecutionQueries,
        DirectTurnReservation, ExecutionOperationResult, PrepareSteerDelivery,
        ProjectAdmissionPort, QueuedAttachmentAdmissionPort, ServerControlInput,
        ServerControlOffer, UserInputAdmissionOptions, execution_error_input,
    },
};
use garcon_interface::{
    diagnostics::error_metadata,
    domain_error::DomainError,
    execution::AgentExecutionAdmission,
    resources::{AgentResourceRef, AgentResourceScope},
    services::{
        AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult, AgentSteerTarget,
        AgentSteerTargetKind,
    },
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{clear::TranscriptClearExecution, view_mutation::TranscriptMutationExecution};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};
use tokio_util::sync::CancellationToken;

mod admission_abort;
mod chat_id_discovery;
#[path = "../support/checked_message_delivery.rs"]
mod checked_message_delivery;
mod coordinator_control_delivery;
mod coordinator_control_queue;
mod coordinator_control_terminal;
mod cwd_write_failure;
mod delete_command;
#[path = "../support/managed_operations.rs"]
mod managed_operations;
mod permission_commands;
mod queue_commands;
mod session_commands;
mod stop_commands;

const CHAT: &str = super::COMMAND_CHAT;
const VIEW: &str = "view-1";
const TIME: &str = "1970-01-01T00:01:00.123Z";

fn coordinator_chat_id() -> garcon_contract::chat_id::ChatId {
    crate::fixture_chat_id(CHAT)
}

pub(super) struct Ports {
    stopped: RefCell<Option<Subscription>>,
    control_repository: Rc<InMemoryChatExecutionControlRepository>,
    scenario: String,
    exists: Cell<bool>,
    ready: Cell<bool>,
    pub(super) running: Cell<bool>,
    steerable: Cell<bool>,
    settings_current: Cell<bool>,
    fence_on_admission: Cell<bool>,
    refresh_on_rejection: RefCell<std::rc::Weak<ChatExecutionCoordinator>>,
    target_captures: Cell<usize>,
    capture_entered: Notify,
    capture_released: Notify,
    capture_deadlines: RefCell<Vec<Option<f64>>>,
    steer_entered: Notify,
    steer_released: Notify,
    steer_deadlines: RefCell<Vec<Option<f64>>>,
    discarded_inputs: Cell<usize>,
    policy_override: Cell<Option<AgentExecutionPolicy>>,
    project_checks: Cell<usize>,
    resolved_project: RefCell<Option<String>>,
    hold_project_check: Cell<bool>,
    checking_project: Notify,
    project_checked: Notify,
    hold_commit_dispatch: Cell<bool>,
    commit_dispatch_entered: Notify,
    commit_dispatch_released: Notify,
    pub(super) selection_lock: Rc<KeyedLock>,
    saved_permission_mode: Cell<Option<PermissionMode>>,
    dispatched_permission_mode: Cell<Option<PermissionMode>>,
    dispatched_script_profile: Cell<ScriptTurnProfile>,
    dispatched_run_fence: Cell<bool>,
    effects: RefCell<Vec<Value>>,
    launched: Notify,
    last_turn: RefCell<Option<String>>,
    last_client_request: RefCell<Option<String>>,
    last_client_message: RefCell<Option<String>>,
    last_command_type: Cell<Option<garcon_execution::turn_identity::TurnCommandType>>,
    released: Notify,
    successor_released: Notify,
    aborting: Notify,
    abort: Notify,
    settling: Notify,
    settlement: Notify,
}

impl Ports {
    fn effect(&self, value: Value) {
        self.effects.borrow_mut().push(value);
    }
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for Ports {
    async fn run_agent_turn(
        &self,
        _: &str,
        content: &str,
        options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        self.dispatched_permission_mode.set(options.permission_mode);
        self.dispatched_script_profile.set(options.script_profile);
        self.dispatched_run_fence
            .set(options.run_dispatch_fence.is_some());
        self.effect(json!([
            "run",
            content,
            options.turn_id,
            options.transcript_view_id
        ]));
        *self.last_turn.borrow_mut() = options.turn_id;
        *self.last_client_request.borrow_mut() = options.client_request_id;
        *self.last_client_message.borrow_mut() = options.client_message_id;
        self.last_command_type.set(options.command_type);
        self.launched.notify_one();
        if self.scenario == "cancel-before-provider-run" {
            let admission = options.execution_admission.expect("launch admission");
            admission.signal().cancelled().await;
            return Err("Turn interrupted by the user".into());
        }
        if self.scenario == "control-launch-failure" && content == "first control" {
            return Err("control launch failed".into());
        }
        if self.scenario == "queued-commit-dispatch-held" {
            return Err("queued launch failed".into());
        }
        if matches!(content, "queued while stopping" | "queued successor") {
            self.successor_released.notified().await;
        } else if self.scenario != "terminal" {
            self.released.notified().await;
        }
        test_fault::maybe_panic("test.provider.run");
        if self.scenario == "late-interrupt-rejection" && content == "initial" {
            return Err("late provider failure".into());
        }
        if self.scenario == "literal-admission-failed" {
            return Err("Unavailable executable".into());
        }
        if self.scenario == "lost-launch-reply" {
            return Err(Box::new(garcon_interface::errors::AgentCallError::new(
                garcon_interface::errors::AgentDeliveryOutcome::Unknown,
                "Synthetic lost launch reply",
            )));
        }
        if self.scenario == "literal-start-compensation" {
            self.exists.set(false);
            return Err("Session limit reached".into());
        }
        if self.scenario == "direct-and-drain-failures" {
            return Err("Synthetic provider failure".into());
        }
        Ok(())
    }

    async fn capture_steer_target(
        &self,
        _: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
        self.target_captures.set(self.target_captures.get() + 1);
        self.capture_deadlines.borrow_mut().push(deadline);
        self.capture_entered.notify_one();
        match self.scenario.as_str() {
            "held-control-capture" => self.capture_released.notified().await,
            "capture-failure" => return Err("Synthetic capture failure".into()),
            "capture-unavailable" => return Err(node_reconnecting().into()),
            "checked-not-steerable" => return Ok(None),
            _ => {}
        }
        if matches!(
            self.scenario.as_str(),
            "queued-steer-ready" | "manual-steer-refused"
        ) && !self.steerable.get()
        {
            return Ok(None);
        }
        Ok(Some(AgentResourceRef {
            scope: AgentResourceScope {
                executor_id: "executor".into(),
                instance_id: "instance".into(),
                integration_id: "agent".into(),
            },
            kind: AgentSteerTargetKind::SteerTarget,
            id: "target".into(),
        }))
    }

    async fn steer_input(
        &self,
        _: &str,
        content: &str,
        _: &AgentSteerOptions,
        _: Option<&AgentSteerTarget>,
        prepare: PrepareSteerDelivery<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<AgentSteerResult> {
        if self.scenario == "held-queued-steer" {
            self.effect(json!(["steer", content]));
        } else {
            self.effect(json!(["steer"]));
        }
        self.steer_entered.notify_one();
        self.steer_deadlines.borrow_mut().push(deadline);
        if self.scenario == "dispatch-unavailable" {
            return Err(node_reconnecting().into());
        }
        if self.scenario == "control-unsupported" {
            return Err(DomainError::new(
                ErrorCode::OPERATION_UNSUPPORTED,
                "This turn cannot be steered",
                422,
                false,
            )
            .into());
        }
        if self.scenario == "checked-not-sent" {
            return Ok(AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::NotSent,
                message: "Synthetic undelivered steer".into(),
            });
        }
        if self.scenario == "checked-unknown" {
            prepare().await?;
            return Ok(AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::Unknown,
                message: "Synthetic lost steer acknowledgement".into(),
            });
        }
        if matches!(
            self.scenario.as_str(),
            "queued-steer-ready"
                | "manual-steer-refused"
                | "prepared-control-steer"
                | "held-queued-steer"
        ) {
            prepare().await?;
        }
        if self.scenario == "held-queued-steer" {
            self.steer_released.notified().await;
            self.effect(json!(["acknowledged"]));
        }
        if self.scenario == "manual-steer-refused" {
            return Ok(AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::TurnNotSteerable,
                message: "Synthetic refusal".into(),
            });
        }
        if self.scenario == "fallback" {
            Err(Box::new(DomainError::new(
                ErrorCode::STEER_TURN_CHANGED,
                "The active turn changed before steering could be applied",
                409,
                false,
            )))
        } else {
            Ok(AgentSteerResult::Accepted)
        }
    }

    async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
        self.effect(json!(["abort"]));
        self.aborting.notify_one();
        if self.scenario == "delete-abort-error" {
            return Err("synthetic abort failure".into());
        }
        if self.scenario == "delete-live" {
            self.abort.notified().await;
            self.running.set(false);
            return Ok(true);
        }
        if matches!(self.scenario.as_str(), "coalesced" | "suppressed-drain") {
            self.abort.notified().await;
        }
        test_fault::maybe_panic("test.provider.abort");
        Ok(matches!(
            self.scenario.as_str(),
            "suppressed-drain" | "interrupt-successor" | "late-interrupt-rejection"
        ))
    }

    fn is_chat_running(&self, _: &str) -> bool {
        self.running.get()
    }
}

#[async_trait(?Send)]
impl ChatExecutionCoordinatorHost for Ports {
    fn queue_settings_current(&self, _: &str) -> bool {
        self.settings_current.get()
    }

    fn chat_exists(&self, _: &str) -> bool {
        self.exists.get()
    }
    fn can_dispatch(&self, _: &str) -> bool {
        self.ready.get()
    }

    async fn wait_for_transcript_commit_dispatch(&self, _: &str) {
        if self.hold_commit_dispatch.replace(false) {
            self.commit_dispatch_entered.notify_one();
            self.commit_dispatch_released.notified().await;
        }
    }

    fn is_control_input_view_current(&self, _: &str, _: &str) -> ExecutionOperationResult<bool> {
        if self.scenario == "view-storage-error" {
            return Err(std::io::Error::other("storage unavailable").into());
        }
        Ok(self.scenario != "stale")
    }
    fn execution_policy(&self, _: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        if let Some(policy) = self.policy_override.get() {
            return Ok(policy);
        }
        if self.scenario == "policy-failure" {
            return Err("executor disappeared during policy lookup".into());
        }
        if self.scenario.starts_with("literal-") {
            if !self.exists.get() {
                return Err("Session not initialized".into());
            }
            return Ok(AgentExecutionPolicy::Literal);
        }
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn append_control_receipt(
        &self,
        _: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        self.effect(json!(["receipt", entry.input.content]));
        if self.scenario == "receipt-failure" {
            return Err(std::io::Error::other("receipt unavailable").into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for Ports {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<String> {
        self.project_checks.set(self.project_checks.get() + 1);
        if self.hold_project_check.replace(false) {
            self.checking_project.notify_one();
            self.project_checked.notified().await;
        }
        test_fault::maybe_panic("test.project.check");
        if let Some(path) = self.resolved_project.borrow().clone() {
            return Ok(path);
        }
        if self.scenario == "project-unavailable" {
            return Err(DomainError::new_project_unavailable(
                "/workspace/missing",
                ProjectUnavailableReason::NotFound,
            )
            .into());
        }
        if self.scenario == "browser-fork" && self.project_checks.get() == 1 {
            return Ok("/project".into());
        }
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for Ports {
    fn assert_supported(&self, _: &str, _: &[AgentCommandImage]) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl WorkingDirectorySettlementPort for Ports {
    async fn settle(
        &self,
        _: &str,
        _: &TurnEventMetadata,
        _: &dyn Fn() -> bool,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settling.notify_one();
        if self.scenario == "terminal" {
            self.settlement.notified().await;
        }
        match self.scenario.as_str() {
            "literal-cwd-failed" => Ok(WorkingDirectorySettlement::Failed {
                message: "Cwd persistence failed".into(),
            }),
            "literal-cwd-threw" => Err("Unexpected settlement failure".into()),
            _ => Ok(WorkingDirectorySettlement::Settled),
        }
    }
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for Ports {
    async fn has_matching_input(
        &self,
        _: &str,
        _: &UserMessage,
        _: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        Ok(false)
    }
    async fn admit_input(
        &self,
        _: &str,
        message: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        if self.fence_on_admission.replace(false) {
            self.settings_current.set(false);
            self.effect(json!(["settings-blocked"]));
            if let Some(execution) = self.refresh_on_rejection.take().upgrade() {
                self.settings_current.set(true);
                execution.settings_refreshed(CHAT);
            }
            return Err(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Settings require confirmation",
                409,
                false,
            )
            .into());
        }
        if self.scenario == "manual-steer-refused" {
            self.effect(json!(["direct-admission", message.content]));
        } else {
            self.effect(json!(["direct-admission"]));
        }
        Ok(AcceptedInputTranscriptResult { inserted: true })
    }
    fn admit_queued_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        self.effect(json!(["queued-admission"]));
        if self.scenario == "direct-and-drain-failures" {
            return Err("Synthetic transcript failure".into());
        }
        Ok(AcceptedInputTranscriptResult { inserted: true })
    }
    fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutionOperationResult<()> {
        self.discarded_inputs.set(self.discarded_inputs.get() + 1);
        Ok(())
    }
}

#[derive(Default)]
struct CommittedTerminals(garcon_base::listener_set::ListenerSet<RunEndedCommittedCallback>);

impl RunEndedCommittedSource for CommittedTerminals {
    fn subscribe_run_ended_committed(
        &self,
        listener: RunEndedCommittedListener,
    ) -> garcon_base::subscription::Subscription {
        self.0.subscribe(listener)
    }
}

impl Ports {
    pub(super) async fn finish_queued_turn(
        &self,
        execution: &ChatExecutionCoordinator,
        chat: &str,
    ) -> ExecutionOperationResult<()> {
        self.launched.notified().await;
        let id = self
            .last_turn
            .borrow()
            .clone()
            .ok_or("missing queued turn")?;
        execution
            .on_agent_turn_terminal(chat, Some(&turn(&id)), AgentTurnSettlementOutcome::Finished)
            .await?;
        self.released.notify_one();
        Ok(())
    }
}

pub(super) fn fixture(scenario: &str) -> (Rc<ChatExecutionCoordinator>, Rc<Ports>) {
    let sequence = Cell::new(0);
    fixture_with_ids(scenario, move || {
        let id = sequence.get() + 1;
        sequence.set(id);
        format!("id-{id}")
    })
}

fn node_reconnecting() -> DomainError {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "Node reconnecting",
        503,
        false,
    )
}

fn fixture_with_ids(
    scenario: &str,
    new_id: impl Fn() -> String + 'static,
) -> (Rc<ChatExecutionCoordinator>, Rc<Ports>) {
    fixture_with_settlement(scenario, new_id, None)
}

fn fixture_with_settlement(
    scenario: &str,
    new_id: impl Fn() -> String + 'static,
    settlement: Option<Rc<dyn WorkingDirectorySettlementPort>>,
) -> (Rc<ChatExecutionCoordinator>, Rc<Ports>) {
    let repository = Rc::new(InMemoryChatExecutionControlRepository::new("server".into()));
    let ports = Rc::new(Ports {
        stopped: RefCell::default(),
        control_repository: repository.clone(),
        scenario: scenario.into(),
        exists: Cell::new(scenario != "hidden-missing"),
        ready: Cell::new(!matches!(scenario, "receipt" | "receipt-failure" | "stale")),
        running: Cell::new(scenario == "provider"),
        steerable: Cell::new(false),
        settings_current: Cell::new(true),
        fence_on_admission: Cell::new(false),
        refresh_on_rejection: RefCell::default(),
        target_captures: Cell::new(0),
        capture_entered: Notify::new(),
        capture_released: Notify::new(),
        capture_deadlines: RefCell::default(),
        steer_entered: Notify::new(),
        steer_released: Notify::new(),
        steer_deadlines: RefCell::default(),
        discarded_inputs: Cell::new(0),
        policy_override: Cell::new(None),
        project_checks: Cell::new(0),
        resolved_project: RefCell::new(None),
        hold_project_check: Cell::new(false),
        checking_project: Notify::new(),
        project_checked: Notify::new(),
        hold_commit_dispatch: Cell::new(false),
        commit_dispatch_entered: Notify::new(),
        commit_dispatch_released: Notify::new(),
        selection_lock: Rc::new(KeyedLock::new()),
        saved_permission_mode: Cell::new(None),
        dispatched_permission_mode: Cell::new(None),
        dispatched_script_profile: Cell::default(),
        dispatched_run_fence: Cell::new(false),
        effects: RefCell::default(),
        launched: Notify::new(),
        last_turn: RefCell::default(),
        last_client_request: RefCell::default(),
        last_client_message: RefCell::default(),
        last_command_type: Cell::new(None),
        released: Notify::new(),
        successor_released: Notify::new(),
        aborting: Notify::new(),
        abort: Notify::new(),
        settling: Notify::new(),
        settlement: Notify::new(),
    });
    if scenario == "hidden-paused" {
        let mut control = repository.load(CHAT);
        Rc::make_mut(&mut control).pause = Some(QueuePause {
            id: "pause".into(),
            kind: QueuePauseKind::Manual {
                paused_at: TIME.into(),
            },
        });
        repository.save(CHAT, control).unwrap();
    }
    let no_options = scenario == "no-options";
    let coordinator = ChatExecutionCoordinator::new(
        ChatExecutionCoordinatorDeps {
            turn_runner: ports.clone(),
            input_transcript: ports.clone(),
            get_drain_options: Rc::new({
                let ports = ports.clone();
                move |_| {
                    if no_options {
                        return Err("session disappeared".into());
                    }
                    Ok(RunAgentTurnOptions {
                        permission_mode: ports.saved_permission_mode.get(),
                        ..RunAgentTurnOptions::default()
                    })
                }
            }),
            controls: if scenario == delete_command::DELETE_CONTROL_PANIC {
                Rc::new(delete_command::FailingDelete(repository))
            } else {
                repository
            },
            options: ChatExecutionCoordinatorOptions {
                host: ports.clone(),
                working_directory_settlement: settlement.or_else(|| Some(ports.clone())),
                project_admission: ports.clone(),
                attachment_admission: ports.clone(),
                selection_admission_lock: ports.selection_lock.clone(),
                detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            },
        },
        Rc::new(ManualClock::new(60_123)),
        new_id,
        || 0.0,
    );
    let log = Rc::downgrade(&ports);
    ports.stopped.replace(Some(coordinator.on_session_stopped(
        move |_, outcome, intent, turn| {
            if let Some(log) = log.upgrade() {
                log.effect(json!([
                    "stopped",
                    outcome,
                    intent,
                    turn.and_then(|turn| turn.turn_id.as_deref())
                ]));
            }
            Ok(())
        },
    )));
    (coordinator, ports)
}

fn turn(id: &str) -> TurnEventMetadata {
    TurnEventMetadata {
        turn_id: Some(id.into()),
        ..Default::default()
    }
}

fn identity(id: &str) -> TurnIdentity {
    TurnIdentity {
        turn_id: Some(id.into()),
        client_request_id: None,
    }
}

fn result<T: serde::Serialize>(result: ExecutionOperationResult<T>) -> Value {
    match result {
        Ok(value) => json!(value),
        Err(error) => {
            let metadata = match execution_error_input(error.as_ref()) {
                garcon_base::errors::ErrorInput::Diagnostic(error) => error.diagnostic_metadata(),
                _ => error_metadata(error.as_ref()),
            };
            json!({"code": metadata.code, "message": error.to_string()})
        }
    }
}

async fn run(
    coordinator: &ChatExecutionCoordinator,
    reservation: DirectTurnReservation,
) -> ExecutionOperationResult<()> {
    coordinator
        .run_reserved_turn(
            reservation,
            "initial".into(),
            RunAgentTurnOptions {
                turn_id: Some("first".into()),
                ..RunAgentTurnOptions::default()
            },
        )
        .await
}

#[tokio::test]
async fn a_failed_policy_lookup_does_not_hold_a_direct_reservation() {
    LocalSet::new()
        .run_until(async {
            let (coordinator, _) = fixture("policy-failure");
            let reservation = coordinator
                .reserve_direct_turn(&coordinator_chat_id(), &identity("initial"))
                .unwrap();
            let error = coordinator
                .fail_direct_turn(&reservation)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "executor disappeared during policy lookup"
            );
            let next = coordinator
                .reserve_direct_turn(&coordinator_chat_id(), &identity("replacement"))
                .unwrap();
            coordinator.complete_direct_turn(&next).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn the_command_facet_reports_ownership_only_until_the_reservation_is_released() {
    LocalSet::new()
        .run_until(async {
            let (execution, _) = fixture("command-ownership");
            let commands: &dyn ChatExecutionCommands = execution.as_ref();
            assert!(!commands.owns_execution(CHAT));
            let snapshot = commands.reserve_transcript_snapshot(CHAT).unwrap();
            assert!(commands.owns_execution(CHAT));
            commands
                .release_transcript_snapshot(&snapshot)
                .await
                .unwrap();
            assert!(!commands.owns_execution(CHAT));
        })
        .await;
}

async fn settle_launched(
    coordinator: &ChatExecutionCoordinator,
    ports: &Ports,
) -> ExecutionOperationResult<()> {
    ports.launched.notified().await;
    let id = ports.last_turn.borrow().clone().expect("provider turn");
    coordinator
        .on_agent_turn_terminal(CHAT, Some(&turn(&id)), AgentTurnSettlementOutcome::Finished)
        .await?;
    ports.released.notify_one();
    Ok(())
}

fn control_input() -> ServerControlInput {
    ServerControlInput {
        content: "control".into(),
        transcript_view_id: VIEW.into(),
        created_at: TIME.into(),
        receipt: Some(StoredControlReceipt {
            title: "Inter-agent message".into(),
            content: "control".into(),
            detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                from_run_id: None,
                from_chat_id: None,
            }),
        }),
    }
}

async fn trace(scenario: &str) -> ExecutionOperationResult<Value> {
    let (execution, ports) = fixture(scenario);
    let mut values = Vec::new();
    let token = CancellationToken::new();
    let signal = ControlInputSignal {
        token: &token,
        reason: &|| std::io::Error::other("cancelled").into(),
    };
    let input = control_input();
    let first = identity("first");
    match scenario {
        "provider" => {
            values.push(json!(ChatExecutionCommands::owns_execution(
                execution.as_ref(),
                CHAT
            )));
            let snapshot = execution.reserve_transcript_snapshot(CHAT);
            if let Ok(snapshot) = &snapshot {
                execution.release_transcript_snapshot(snapshot).await?;
            }
            values.push(result(snapshot.map(|_| ())));
            ports.running.set(false);
            values.push(json!(ChatExecutionQueries::owns_execution(
                execution.as_ref(),
                CHAT
            )));
        }
        "startup" => {
            let reservation = execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            let signal = reservation.execution_admission.clone();
            let stop = async {
                ports.launched.notified().await;
                values.push(json!(execution.stop_active_turn(CHAT).await?.outcome));
                values.push(json!(signal.signal().is_cancelled()));
                let successor = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("successor"))?;
                ports.released.notify_one();
                Ok::<_, Box<dyn Error>>(successor)
            };
            let (_, successor) = tokio::try_join!(run(&execution, reservation), stop)?;
            values.push(json!(execution.owns_execution(CHAT)));
            execution.release_direct_turn(&successor).await?;
        }
        "coalesced" => {
            let unblock = async {
                ports.aborting.notified().await;
                values.push(json!(execution.is_chat_stop_in_flight(CHAT)));
                ports.abort.notify_one();
                Ok::<_, Box<dyn Error>>(())
            };
            let (a, b, ()) = tokio::try_join!(
                execution.interrupt_active_turn(CHAT),
                execution.interrupt_active_turn(CHAT),
                unblock
            )?;
            values.extend([json!(a), json!(b)]);
        }
        "terminal" => {
            run(
                &execution,
                execution.reserve_direct_turn(&coordinator_chat_id(), &first)?,
            )
            .await?;
            let terminals = CommittedTerminals::default();
            let unsubscribe = execution.subscribe_run_ended_committed(&terminals);
            terminals.0.snapshot().pop().expect("subscription")(CHAT, "first");
            let metadata = turn("first");
            let ended = execution.on_agent_turn_terminal(
                CHAT,
                Some(&metadata),
                AgentTurnSettlementOutcome::Finished,
            );
            let stop = async {
                ports.settling.notified().await;
                execution
                    .create_chat_queue_entry(CHAT, "queued".into(), None)
                    .await?;
                values.push(json!(execution.interrupt_active_turn(CHAT).await?));
                values.push(json!(execution.stop_active_turn(CHAT).await?.outcome));
                values.push(json!(execution.owns_execution(CHAT)));
                ports.settlement.notify_one();
                Ok::<_, Box<dyn Error>>(())
            };
            tokio::try_join!(ended, stop)?;
            drop(unsubscribe);
            assert!(terminals.0.snapshot().is_empty());
        }
        "terminal-before-launch-return" => {
            let reservation = execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            let _processing = execution.on_processing_invalidated({
                let execution = Rc::downgrade(&execution);
                let ports = ports.clone();
                move |chat, cause| {
                    assert!(matches!(cause, ProcessingInvalidation::TerminalReleased));
                    let execution = execution.upgrade().unwrap();
                    ports.effect(json!([
                        "processing-invalidated",
                        chat,
                        execution.is_chat_turn_reserved(chat)
                    ]));
                    Ok(())
                }
            });
            let terminal = async {
                ports.launched.notified().await;
                values.push(json!(execution.is_chat_turn_reserved(CHAT)));
                execution.mark_run_terminal_committed(CHAT, "first");
                execution
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn("first")),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await?;
                values.push(json!(execution.owns_execution(CHAT)));
                ports.effect(json!(["terminal-settled"]));
                ports.released.notify_one();
                Ok::<_, Box<dyn Error>>(())
            };
            tokio::try_join!(run(&execution, reservation), terminal)?;
            ports.effect(json!(["launch-returned"]));
        }
        "snapshot" => {
            let snapshot = execution.reserve_transcript_snapshot(CHAT)?;
            values.push(result(
                execution
                    .reserve_direct_turn(&coordinator_chat_id(), &first)
                    .map(|_| ()),
            ));
            execution
                .create_chat_queue_entry(CHAT, "queued".into(), None)
                .await?;
            execution.trigger_drain(CHAT).await?;
            values.push(json!(ports.effects.borrow().len()));
            execution.release_transcript_snapshot(&snapshot).await?;
            settle_launched(&execution, &ports).await?;
        }
        "hidden" | "hidden-paused" | "hidden-missing" => {
            values.push(result(
                execution
                    .deliver_control_input(
                        coordinator_chat_id(),
                        "hidden",
                        VIEW,
                        None,
                        signal,
                        Box::new(|turn| {
                            ports.effect(json!(["reserved", turn]));
                            Ok(())
                        }),
                    )
                    .await,
            ));
            if scenario == "hidden" {
                values.extend([
                    json!(execution.owns_execution(CHAT)),
                    json!(ports.effects.borrow().len()),
                ]);
                settle_launched(&execution, &ports).await?;
            }
        }
        "receipt" | "receipt-failure" | "stale" => {
            values.push(json!(
                execution
                    .deliver_server_control_input(CHAT, input, signal)
                    .await?
            ));
            execution.wait_for_execution_owners().await;
            ports.ready.set(true);
            if scenario == "receipt" {
                tokio::try_join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )?;
            } else {
                values.push(result(execution.trigger_drain(CHAT).await));
            }
        }
        "fallback" | "ambiguous" => {
            let reservation = execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            if scenario == "fallback" {
                let offer = execution
                    .offer_server_control_input(CHAT, &input, signal, Some(123.0))
                    .await?;
                let ServerControlOffer::AfterTurn { attempt } = offer else {
                    return Err(std::io::Error::other("expected captured attempt").into());
                };
                values.push(json!("after-turn"));
                execution.release_direct_turn(&reservation).await?;
                attempt.wait_until_settled().await;
                ports.ready.set(false);
                values.push(json!(
                    execution
                        .queue_server_control_input(CHAT, &input, signal)
                        .await?
                ));
            } else {
                values.push(result(
                    execution
                        .deliver_server_control_input(CHAT, input, signal)
                        .await,
                ));
                execution.release_direct_turn(&reservation).await?;
            }
        }
        "plain-stop" => {
            execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            execution
                .create_chat_queue_entry(CHAT, "queued".into(), None)
                .await?;
            values.push(json!(execution.stop_active_turn(CHAT).await?.outcome));
        }
        "suppressed-drain" => {
            let reservation = execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            let orchestrate = async {
                ports.launched.notified().await;
                let enqueue_while_aborting = async {
                    ports.aborting.notified().await;
                    execution
                        .create_chat_queue_entry(CHAT, "queued while stopping".into(), None)
                        .await?;
                    execution.trigger_drain(CHAT).await?;
                    ports.abort.notify_one();
                    Ok::<_, Box<dyn Error>>(())
                };
                let (stopped, ()) =
                    tokio::try_join!(execution.stop_active_turn(CHAT), enqueue_while_aborting)?;
                values.extend([json!(stopped.outcome), pause_kind(stopped.control.pause)]);
                ports.launched.notified().await;
                let id = ports.last_turn.borrow().clone().expect("successor turn");
                execution
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn(&id)),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await?;
                ports.successor_released.notify_one();
                ports.released.notify_one();
                Ok::<_, Box<dyn Error>>(())
            };
            tokio::try_join!(run(&execution, reservation), orchestrate)?;
        }
        "shutdown" => {
            execution.reserve_direct_turn(&coordinator_chat_id(), &first)?;
            values.push(json!(execution.begin_shutdown()));
            values.push(result(
                execution
                    .reserve_direct_turn(&crate::fixture_chat_id("1700000000000002"), &first)
                    .map(|_| ()),
            ));
            values.push(json!(execution.abort_for_shutdown(CHAT).await?));
        }
        "deletion" => {
            let _snapshot = execution.reserve_transcript_snapshot(CHAT)?;
            execution
                .create_chat_queue_entry(CHAT, "queued".into(), None)
                .await?;
            execution.delete_chat_queue_file(CHAT).await?;
        }
        _ => {
            return Err(
                std::io::Error::other(format!("unknown coordinator scenario: {scenario}")).into(),
            );
        }
    }
    execution.wait_for_dispatches().await?;
    execution.wait_for_execution_owners().await;
    let state = execution.read_chat_execution_control(CHAT).await?;
    Ok(json!({
        "values": values,
        "effects": &*ports.effects.borrow(),
        "owned": execution.owns_execution(CHAT),
        "entries": state.entries.iter().map(|entry| &entry.content).collect::<Vec<_>>(),
        "control": state.control_entries.iter().map(|entry| &entry.input.content).collect::<Vec<_>>(),
        "pause": pause_kind(state.pause),
    }))
}

fn pause_kind(pause: Option<QueuePause>) -> Value {
    pause.map_or(Value::Null, |pause| {
        serde_json::to_value(pause).unwrap()["kind"].clone()
    })
}

#[test]
fn replays_coordinator_traces() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/execution-coordinator");
    replay(dir, |name, args| {
        if name != "coordinatorTrace" {
            return Err(CaseError::unhandled(name));
        }
        let scenario = text(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("expected a coordinator scenario"))?;
        local.block_on(&runtime, async {
            tokio::time::timeout(Duration::from_secs(2), trace(scenario))
                .await
                .map_err(|_| CaseError::undeliverable(format!("{scenario} deadlocked")))?
                .map_err(|error| CaseError::new("Error", error.to_string()))
        })
    });
}

#[tokio::test]
async fn direct_reservations_preserve_identity_for_new_and_existing_chats() {
    LocalSet::new()
        .run_until(async {
            for exists in [false, true] {
                let (execution, ports) = fixture("terminal");
                ports.exists.set(exists);
                let chat = coordinator_chat_id();
                let reservation = execution
                    .reserve_direct_turn(&chat, &identity("first"))
                    .unwrap();
                assert_eq!(reservation.chat_id.as_str(), CHAT);
                assert!(execution.owns_execution(CHAT));
                assert!(
                    execution
                        .reserve_direct_turn(&chat, &identity("second"))
                        .is_err()
                );
                execution.release_direct_turn(&reservation).await.unwrap();
                assert!(!execution.owns_execution(CHAT));
                assert!(
                    execution
                        .assert_direct_turn_reservation_active(&reservation)
                        .is_err()
                );
            }
        })
        .await;
}

#[tokio::test]
async fn query_facet_distinguishes_turn_reservations_from_other_execution_owners() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("terminal");
            let queries: &dyn ChatExecutionQueries = execution.as_ref();

            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            assert!(queries.owns_execution(CHAT));
            assert!(!queries.is_chat_turn_reserved(CHAT));
            assert!(queries.get_turn_reserved_chat_ids().is_empty());
            execution
                .release_transcript_snapshot(&snapshot)
                .await
                .unwrap();

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            assert!(queries.is_chat_turn_reserved(CHAT));
            assert_eq!(queries.get_turn_reserved_chat_ids(), [CHAT]);
            run(&execution, reservation).await.unwrap();

            execution.mark_run_terminal_committed(CHAT, "first");
            let metadata = turn("first");
            let settlement = execution.on_agent_turn_terminal(
                CHAT,
                Some(&metadata),
                AgentTurnSettlementOutcome::Finished,
            );
            let observe = async {
                ports.settling.notified().await;
                assert!(queries.owns_execution(CHAT));
                assert!(!queries.is_chat_turn_reserved(CHAT));
                assert!(queries.get_turn_reserved_chat_ids().is_empty());
                ports.settlement.notify_one();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(settlement, observe)
            })
            .await
            .unwrap();
            result.unwrap();
            assert!(!queries.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn clear_promotion_keeps_the_queue_lock_and_releases_only_its_reservation() {
    LocalSet::new()
        .run_until(async {
            use std::task::{Context, Waker};

            let (coordinator, _) = fixture("receipt");
            let adapter = TranscriptMutationCoordinator::new(coordinator.clone());
            let first = adapter.reserve_transcript_snapshot(CHAT).unwrap();
            assert!(adapter.reserve_transcript_snapshot(CHAT).is_err());
            assert!(!adapter.has_pending_turn_input(CHAT).await.unwrap());
            coordinator
                .create_chat_queue_entry(CHAT, "queued".into(), None)
                .await
                .unwrap();
            assert!(adapter.has_pending_turn_input(CHAT).await.unwrap());
            let mut competing = coordinator
                .with_chat_execution_control(CHAT, |_| Box::pin(std::future::ready(Ok(()))));
            let promoted = adapter
                .with_chat_execution_control(
                    CHAT,
                    Box::new(|pending| {
                        assert!(pending);
                        assert!(
                            competing
                                .as_mut()
                                .poll(&mut Context::from_waker(Waker::noop()))
                                .is_pending()
                        );
                        Ok(garcon_contract::chat_clear::ClearChatResponse {
                            success: true,
                            chat_id: garcon_contract::chat_id::parse_chat_id(&json!(
                                "1767225600000000"
                            ))
                            .unwrap(),
                            transcript_view_id: VIEW.into(),
                        })
                    }),
                )
                .await
                .unwrap();
            assert!(promoted.success);
            competing.await.unwrap();
            first().await.unwrap();
            let next = adapter.reserve_transcript_snapshot(CHAT).unwrap();
            assert!(coordinator.owns_execution(CHAT));
            next().await.unwrap();
            assert!(!coordinator.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn dropping_stop_waiter_does_not_cancel_provider_interrupt_or_state_cleanup() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("coalesced");
            let queries: &dyn ChatExecutionQueries = execution.as_ref();
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            {
                let stopping = execution.stop_active_turn(CHAT);
                tokio::pin!(stopping);
                tokio::select! {
                    biased;
                    _ = &mut stopping => panic!("stop must await the provider"),
                    () = ports.aborting.notified() => {}
                }
            }
            assert!(reservation.execution_admission.signal().is_cancelled());
            assert!(queries.is_chat_stop_in_flight(CHAT));
            ports.abort.notify_one();
            tokio::time::timeout(
                Duration::from_secs(2),
                execution.wait_for_execution_owners(),
            )
            .await
            .unwrap();
            assert!(!queries.is_chat_stop_in_flight(CHAT));
            assert!(
                execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("successor"))
                    .is_ok()
            );
        })
        .await;
}

#[tokio::test]
async fn treats_interruption_while_idle_as_a_no_op() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("idle");
            assert_eq!(
                execution.interrupt_active_turn(CHAT).await.unwrap(),
                ChatStopOutcome::AlreadyIdle
            );
            execution.wait_for_dispatches().await.unwrap();
            execution.wait_for_execution_owners().await;
            assert!(!execution.owns_execution(CHAT));
            assert_eq!(
                *ports.effects.borrow(),
                [
                    json!(["abort"]),
                    json!(["stopped", "already-idle", "interrupt-and-send", null]),
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn leaves_a_resumed_queue_unowned_and_untouched_until_its_executor_is_ready() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("resume-offline");
            execution
                .create_chat_queue_entry(CHAT, "queued input".into(), None)
                .await
                .unwrap();
            assert!(
                ports.effects.borrow().is_empty(),
                "enqueue does not write the transcript"
            );
            let paused = execution.pause_chat_queue(CHAT).await.unwrap();
            ports.ready.set(false);
            let resumed = execution
                .resume_chat_queue(CHAT, &paused.pause.unwrap().id)
                .await
                .unwrap();
            ports.project_checks.set(0);
            execution.trigger_drain(CHAT).await.unwrap();
            assert_eq!(
                execution.read_chat_execution_control(CHAT).await.unwrap(),
                resumed
            );
            assert!(resumed.pause.is_none());
            assert_eq!(resumed.entries.len(), 1);
            assert_eq!(ports.project_checks.get(), 0);
            assert!(ports.effects.borrow().is_empty());
            assert!(!execution.owns_execution(CHAT));

            ports.ready.set(true);
            let observe_launch = async {
                ports.launched.notified().await;
                let effects = ports.effects.borrow().clone();
                assert_eq!(effects.len(), 2);
                assert_eq!(effects[0], json!(["queued-admission"]));
                assert_eq!(effects[1][0], "run");
                assert_eq!(effects[1][1], "queued input");
                let results = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(results.entries.is_empty());
                assert!(results.pause.is_none());
                assert_eq!(results.recently_dispatched.len(), 1);
                assert_eq!(
                    results.recently_dispatched[0].entry_id,
                    resumed.entries[0].id
                );
                let id = ports.last_turn.borrow().clone().unwrap();
                execution
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn(&id)),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await
                    .unwrap();
                ports.released.notify_one();
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                let (drained, ()) = tokio::join!(execution.trigger_drain(CHAT), observe_launch);
                drained.unwrap();
                execution.wait_for_dispatches().await.unwrap();
                execution.wait_for_execution_owners().await;
            })
            .await
            .unwrap();
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn an_active_drain_cannot_publish_idle_when_its_provider_waiter_is_held() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("held-drain");
            execution
                .create_chat_queue_entry(CHAT, "draining".into(), None)
                .await
                .unwrap();
            let idles = Rc::new(Cell::new(0));
            let _idle = execution.on_chat_idle({
                let idles = idles.clone();
                move |_| {
                    idles.set(idles.get() + 1);
                    Ok(())
                }
            });
            let while_draining = async {
                ports.launched.notified().await;
                assert!(execution.owns_execution(CHAT));
                assert!(
                    execution
                        .read_chat_execution_control(CHAT)
                        .await
                        .unwrap()
                        .entries
                        .is_empty()
                );
                execution.check_chat_idle(CHAT).await.unwrap();
                assert_eq!(idles.get(), 0);
                let run = ports.last_turn.borrow().clone().unwrap();
                execution
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn(&run)),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await
                    .unwrap();
                ports.released.notify_one();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(execution.trigger_drain(CHAT), while_draining)
            })
            .await
            .unwrap();
            result.unwrap();
            assert_eq!(idles.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn publishes_idle_for_an_empty_unpaused_queue_on_a_ready_executor() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("idle-empty");
            let events = Rc::new(RefCell::new(Vec::new()));
            let _idle = execution.on_chat_idle({
                let events = events.clone();
                move |chat| {
                    events.borrow_mut().push(chat.to_owned());
                    Ok(())
                }
            });
            execution.check_chat_idle(CHAT).await.unwrap();
            assert_eq!(*events.borrow(), [CHAT]);
            assert_eq!(ports.project_checks.get(), 0);
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn idle_dispatch_requires_a_ready_executor_and_an_unpaused_queue() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("idle-dispatch");
            execution
                .create_chat_queue_entry(CHAT, "waiting".into(), None)
                .await
                .unwrap();
            let idle = Rc::new(Cell::new(0));
            let _idle = execution.on_chat_idle({
                let idle = idle.clone();
                move |_| {
                    idle.set(idle.get() + 1);
                    Ok(())
                }
            });
            ports.ready.set(false);
            execution.check_chat_idle(CHAT).await.unwrap();
            assert_eq!(idle.get(), 1, "offline work does not hold idle attention");
            assert!(ports.effects.borrow().is_empty());

            ports.ready.set(true);
            let paused = execution.pause_chat_queue(CHAT).await.unwrap();
            execution.check_chat_idle(CHAT).await.unwrap();
            assert_eq!(idle.get(), 2, "a paused queue is idle without dispatch");
            assert!(ports.effects.borrow().is_empty());
            execution
                .resume_chat_queue(CHAT, &paused.pause.unwrap().id)
                .await
                .unwrap();

            let (drained, settled) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(
                    execution.check_chat_idle(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await
            .unwrap();
            drained.unwrap();
            settled.unwrap();
            assert_eq!(ports.effects.borrow()[0], json!(["queued-admission"]));
            assert_eq!(ports.effects.borrow()[1][1], "waiting");
        })
        .await;
}

#[tokio::test]
async fn idle_notification_is_not_repeated_after_an_empty_drain() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("idle-notification");
            let count = Rc::new(Cell::new(0));
            let _idle = execution.on_chat_idle({
                let count = count.clone();
                move |_| {
                    count.set(count.get() + 1);
                    Ok(())
                }
            });
            ports.running.set(true);
            execution.check_chat_idle(CHAT).await.unwrap();
            assert_eq!(count.get(), 0, "the provider still holds the chat");

            ports.running.set(false);
            execution.trigger_drain(CHAT).await.unwrap();
            assert_eq!(
                count.get(),
                1,
                "no deferred request remains after the drain"
            );
        })
        .await;
}

#[tokio::test]
async fn queue_drain_cannot_take_a_direct_reservation_snapshot_or_settling_attempt() {
    LocalSet::new()
        .run_until(async {
            for owner in ["direct", "snapshot", "attempt"] {
                let (execution, ports) = fixture("terminal");
                let mut direct = None;
                let mut snapshot = None;
                if owner == "snapshot" {
                    snapshot = Some(execution.reserve_transcript_snapshot(CHAT).unwrap());
                } else {
                    direct = Some(
                        execution
                            .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                            .unwrap(),
                    );
                    if owner == "attempt" {
                        run(&execution, direct.take().unwrap()).await.unwrap();
                    }
                }
                execution
                    .create_chat_queue_entry(CHAT, "waiting".into(), None)
                    .await
                    .unwrap();
                let effects = ports.effects.borrow().clone();
                let project_checks = ports.project_checks.get();
                tokio::time::timeout(Duration::from_secs(3), execution.trigger_drain(CHAT))
                    .await
                    .expect("drain must defer instead of waiting on the current owner")
                    .unwrap();
                assert_eq!(
                    *ports.effects.borrow(),
                    effects,
                    "drain touched {owner}'s queue"
                );
                assert_eq!(
                    ports.project_checks.get(),
                    project_checks,
                    "drain inspected {owner}'s project"
                );
                assert!(execution.owns_execution(CHAT));
                assert_eq!(
                    execution
                        .read_chat_execution_control(CHAT)
                        .await
                        .unwrap()
                        .entries
                        .len(),
                    1
                );
                execution.begin_shutdown();
                if let Some(snapshot) = snapshot {
                    execution
                        .release_transcript_snapshot(&snapshot)
                        .await
                        .unwrap();
                } else {
                    if let Some(direct) = direct {
                        execution.complete_direct_turn(&direct).await.unwrap();
                    }
                    ports.settlement.notify_one();
                    execution
                        .on_agent_turn_terminal(
                            CHAT,
                            Some(&turn("first")),
                            AgentTurnSettlementOutcome::Finished,
                        )
                        .await
                        .unwrap();
                }
                execution.wait_for_execution_owners().await;
            }
        })
        .await;
}

#[tokio::test]
async fn a_server_control_turn_reads_the_permission_mode_after_an_in_flight_settings_save_commits()
{
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("control-settings");
            ports
                .saved_permission_mode
                .set(Some(PermissionMode::BypassPermissions));
            let (commit, committed) = tokio::sync::oneshot::channel();
            let lock_key = format!("chat:{CHAT}");
            let mut save = std::pin::pin!(ports.selection_lock.run_exclusive(
                &lock_key,
                || async {
                    committed.await.unwrap();
                    ports
                        .saved_permission_mode
                        .set(Some(PermissionMode::Default));
                },
                None,
            ));
            assert!(futures::poll!(&mut save).is_pending());

            ports.hold_project_check.set(true);
            let token = CancellationToken::new();
            let mut run = std::pin::pin!(execution.deliver_control_input(
                coordinator_chat_id(),
                "synthetic control",
                VIEW,
                None,
                ControlInputSignal {
                    token: &token,
                    reason: &|| "cancelled".into(),
                },
                Box::new(|_| Ok(())),
            ));
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::select! {
                    early = &mut run => panic!("control finished before project admission: {early:?}"),
                    () = ports.checking_project.notified() => {}
                }
            })
            .await
            .expect("control reaches project admission");
            assert_eq!(ports.project_checks.get(), 1);
            ports.project_checked.notify_one();
            assert!(futures::poll!(&mut run).is_pending());
            assert!(ports.last_turn.borrow().is_none());

            commit.send(()).unwrap();
            save.await.unwrap();
            run.await.unwrap();
            ports.released.notify_one();
            execution.wait_for_dispatches().await.unwrap();
            assert!(ports.last_turn.borrow().is_some());
            assert_eq!(
                ports.dispatched_permission_mode.get(),
                Some(PermissionMode::Default)
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_during_a_queue_project_check_prevents_transcript_and_provider_admission() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("shutdown-during-project-check");
            execution
                .create_chat_queue_entry(CHAT, "waiting".into(), None)
                .await
                .unwrap();
            ports.hold_project_check.set(true);
            let shutdown = async {
                ports.checking_project.notified().await;
                execution.begin_shutdown();
                ports.released.notify_one();
                ports.project_checked.notify_one();
            };
            let (drained, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(execution.trigger_drain(CHAT), shutdown)
            })
            .await
            .unwrap();
            drained.unwrap();
            assert!(ports.effects.borrow().is_empty());
            assert_eq!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .entries
                    .len(),
                1
            );
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn pauses_the_remaining_queue_before_releasing_a_failed_queued_turn() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("failed-queued-terminal");
            let head = execution.create_chat_queue_entry(CHAT, "failed head".into(), None).await.unwrap();
            execution.create_chat_queue_entry(CHAT, "queued tail".into(), None).await.unwrap();
            let terminal = async {
                ports.launched.notified().await;
                assert!(execution.is_chat_turn_reserved(CHAT));
                let id = ports.last_turn.borrow().clone().unwrap();
                execution.on_agent_turn_terminal(CHAT, Some(&turn(&id)), AgentTurnSettlementOutcome::Failed).await.unwrap();
                assert!(execution.owns_execution(CHAT), "the drain still owns the provider waiter");
                assert!(!execution.is_chat_turn_reserved(CHAT), "the retired entry no longer projects processing");
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(matches!(control.entries.as_slice(), [entry] if entry.content == "queued tail"));
                assert!(matches!(control.pause.unwrap().kind,
                    QueuePauseKind::QueuedTurnFailed { entry_id, .. } if entry_id == head.control.entries[0].id));
                ports.released.notify_one();
            };
            let (drain, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(execution.trigger_drain(CHAT), terminal)
            }).await.unwrap();
            drain.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stop_suppression_keeps_a_pending_request_from_starting_a_drain() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("suppressed-drain");
            let phases = Rc::new(Cell::new(0));
            let idles = Rc::new(Cell::new(0));
            let _idle = execution.on_chat_idle({
                let idles = idles.clone();
                move |_| {
                    idles.set(idles.get() + 1);
                    Ok(())
                }
            });
            let _phases = execution.on_processing_invalidated({
                let phases = phases.clone();
                move |_, _| {
                    phases.set(phases.get() + 1);
                    Ok(())
                }
            });
            let concurrent_enqueue = async {
                ports.aborting.notified().await;
                execution
                    .create_chat_queue_entry(CHAT, "queued while stopping".into(), None)
                    .await
                    .unwrap();
                execution.trigger_drain(CHAT).await.unwrap();
                execution.check_chat_idle(CHAT).await.unwrap();
                assert_eq!(idles.get(), 0, "Stop still has pending input");
                assert_eq!(
                    phases.get(),
                    0,
                    "no drain may start or finish under Stop suppression"
                );
                assert_eq!(*ports.effects.borrow(), [json!(["abort"])]);
                ports.abort.notify_one();
            };
            let (stopped, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(execution.stop_active_turn(CHAT), concurrent_enqueue)
            })
            .await
            .unwrap();
            assert_eq!(
                stopped.unwrap().outcome,
                ChatStopOutcome::InterruptRequested
            );
            assert_eq!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .entries
                    .len(),
                1
            );
            assert!(ports.last_turn.borrow().is_none());
        })
        .await;
}

#[tokio::test]
async fn shutdown_waits_after_a_ready_abort_before_retiring_the_attempt() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("interrupt-successor");
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let turn = tokio::task::spawn_local({
                let execution = execution.clone();
                async move { run(&execution, reservation).await }
            });
            tokio::time::timeout(Duration::from_secs(3), ports.launched.notified())
                .await
                .unwrap();
            let settled = Rc::new(Cell::new(false));
            let _settled = execution.on_turn_settled({
                let settled = settled.clone();
                move |_, _| {
                    settled.set(true);
                    Ok(())
                }
            });
            assert_eq!(execution.begin_shutdown(), [CHAT]);
            let mut abort = std::pin::pin!(execution.abort_for_shutdown(CHAT));
            assert!(futures::poll!(&mut abort).is_pending());
            assert!(ports.effects.borrow().contains(&json!(["abort"])));
            assert!(!settled.get());
            assert!(abort.await.unwrap());
            assert!(settled.get());
            ports.released.notify_one();
            turn.await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
async fn stops_reserved_and_dequeued_turns_before_the_provider_run_starts() {
    LocalSet::new()
        .run_until(async {
            for queued in [false, true] {
                let (execution, ports) = fixture("cancel-before-provider-run");
                let failures = Rc::new(RefCell::new(Vec::new()));
                let _failed = execution.on_turn_failed({
                    let failures = failures.clone();
                    move |_, failure, _| {
                        failures.borrow_mut().push(failure.to_owned());
                        Ok(())
                    }
                });
                let start = async {
                    if queued {
                        execution
                            .create_chat_queue_entry(CHAT, "queued".into(), None)
                            .await
                            .unwrap();
                        execution.trigger_drain(CHAT).await.unwrap();
                    } else {
                        let reserved = execution
                            .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                            .unwrap();
                        let admission = reserved.execution_admission.clone();
                        let rejected = run(&execution, reserved).await.unwrap_err();
                        assert_eq!(rejected.to_string(), "Turn interrupted by the user");
                        assert!(admission.signal().is_cancelled());
                    }
                };
                let stop = async {
                    ports.launched.notified().await;
                    let stopped = execution.stop_active_turn(CHAT).await.unwrap();
                    assert_eq!(stopped.outcome, ChatStopOutcome::InterruptRequested);
                };
                tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(start, stop);
                    execution.wait_for_dispatches().await.unwrap();
                    execution.wait_for_execution_owners().await;
                })
                .await
                .unwrap();
                assert!(!execution.owns_execution(CHAT));
                if queued {
                    assert!(
                        failures.borrow().is_empty(),
                        "a cancelled dequeue is not a failed run"
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn queued_pre_run_failure_cannot_follow_stop_or_a_committed_terminal() {
    LocalSet::new()
        .run_until(async {
            for user_entry in [true, false] {
                for stop in [true, false] {
                    let (execution, ports) = fixture("queued-commit-dispatch-held");
                    ports.ready.set(false);
                    let _failed = execution.on_turn_failed({
                        let ports = Rc::downgrade(&ports);
                        move |_, message, _| {
                            ports.upgrade().unwrap().effect(json!(["failed", message]));
                            Ok(())
                        }
                    });
                    if user_entry {
                        execution
                            .create_chat_queue_entry(CHAT, "queued input".into(), None)
                            .await
                            .unwrap();
                    } else {
                        let token = CancellationToken::new();
                        execution
                            .deliver_server_control_input(
                                CHAT,
                                control_input(),
                                ControlInputSignal {
                                    token: &token,
                                    reason: &|| "cancelled".into(),
                                },
                            )
                            .await
                            .unwrap();
                    }
                    tokio::time::timeout(Duration::from_secs(3), async {
                        execution.wait_for_execution_owners().await;
                        ports.ready.set(true);
                        ports.hold_commit_dispatch.set(true);
                        let interleave = async {
                            ports.commit_dispatch_entered.notified().await;
                            let run = ports
                                .last_turn
                                .borrow()
                                .clone()
                                .expect("queued provider turn");
                            assert!(execution.owns_execution(CHAT));
                            if stop {
                                let stopped = execution.stop_active_turn(CHAT).await.unwrap();
                                assert_eq!(stopped.outcome, ChatStopOutcome::InterruptRequested);
                                assert!(
                                    ports
                                        .effects
                                        .borrow()
                                        .iter()
                                        .any(|event| event[0] == "stopped" && event[3] == run)
                                );
                            } else {
                                execution.mark_run_terminal_committed(CHAT, &run);
                            }
                            ports.commit_dispatch_released.notify_one();
                            run
                        };
                        let (drain, run) = tokio::join!(execution.trigger_drain(CHAT), interleave);
                        drain.unwrap();
                        if !stop {
                            execution
                                .on_agent_turn_terminal(
                                    CHAT,
                                    Some(&turn(&run)),
                                    AgentTurnSettlementOutcome::Finished,
                                )
                                .await
                                .unwrap();
                        }
                        execution.wait_for_execution_owners().await;
                        let events = ports.effects.borrow();
                        assert!(
                            events.iter().all(|event| event[0] != "failed"),
                            "user={user_entry}, stop={stop}: {events:?}"
                        );
                    })
                    .await
                    .unwrap();
                }
            }
        })
        .await;
}

async fn queue_fixture_steer(execution: &ChatExecutionCoordinator) {
    let receipts =
        Rc::new(CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap());
    let LedgerAcceptResult::Accepted { record } = receipts
        .accept(&LedgerAcceptInput {
            command_type: "agent-steer".into(),
            chat_id: CHAT.into(),
            client_request_id: "steer-request".into(),
            payload: json!({}).into(),
            turn_id: None,
            entry_id: Some("steer-1".into()),
        })
        .await
        .unwrap()
    else {
        panic!("expected fresh steer receipt");
    };
    execution
        .enqueue_accepted_steer(AcceptedQueueSteerCreate {
            command: AcceptedExecutionCommand {
                key: record.key,
                chat_id: coordinator_chat_id(),
                client_request_id: "steer-request".into(),
                turn_id: None,
                entry_id: "steer-1".into(),
            },
            content: "early guidance".into(),
            client_message_id: "message-steer".into(),
            transcript_view_id: VIEW.into(),
            settlement: Rc::new(ChatCommandSettlement::new(receipts)),
        })
        .await
        .unwrap();
    execution.wait_for_dispatches().await.unwrap();
}

#[tokio::test]
async fn a_refused_manual_steer_leaves_the_queue_once_its_input_has_committed() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("manual-steer-refused");
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            queue_fixture_steer(&execution).await;
            assert!(
                execution
                    .pause_chat_queue(CHAT)
                    .await
                    .unwrap()
                    .pause
                    .is_some()
            );
            ports.steerable.set(true);
            let target = execution
                .capture_steer_target(CHAT, 1_000.0)
                .await
                .unwrap()
                .unwrap();
            let ledger = Rc::new(
                CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap(),
            );
            let LedgerAcceptResult::Accepted { record } = ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-steer".into(),
                    chat_id: CHAT.into(),
                    client_request_id: "manual-request".into(),
                    payload: json!({}).into(),
                    turn_id: None,
                    entry_id: Some("steer-1".into()),
                })
                .await
                .unwrap()
            else {
                panic!("expected a fresh manual steer command");
            };
            let rejected = execution
                .deliver_accepted_queue_entry_steer(AcceptedQueueEntrySteer {
                    steer: AcceptedSteerInput {
                        command: AcceptedExecutionCommand {
                            key: record.key,
                            chat_id: coordinator_chat_id(),
                            client_request_id: "manual-request".into(),
                            turn_id: None,
                            entry_id: "steer-1".into(),
                        },
                        content: "early guidance".into(),
                        provider_content: "early guidance".into(),
                        client_message_id: "message-steer".into(),
                        transcript_view_id: VIEW.into(),
                        target,
                        settlement: Rc::new(ChatCommandSettlement::new(ledger)),
                        question_reply: None,
                        user_message_presentation: None,
                    },
                    expected_revision: 1,
                    expected_reorder_revision: 0,
                })
                .await
                .expect_err("provider refused the admitted steer");
            assert_eq!(
                rejected
                    .downcast_ref::<QueueEntrySteerError>()
                    .unwrap()
                    .delivery_outcome,
                SteerDeliveryOutcome::NotSent
            );
            let admitted: Vec<_> = ports
                .effects
                .borrow()
                .iter()
                .filter(|event| event[0] == "direct-admission")
                .cloned()
                .collect();
            assert_eq!(admitted, [json!(["direct-admission", "early guidance"])]);
            let control = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(control.entries.is_empty());
            assert_eq!(control.recently_dispatched.len(), 1);
            assert_eq!(control.recently_dispatched[0].entry_id, "steer-1");
            assert_eq!(control.recently_dispatched[0].revision, 1);
            assert_eq!(
                json!(control.recently_dispatched[0].steer_outcome),
                json!("not-sent")
            );
            let cleared = execution.clear_chat_queue(CHAT).await.unwrap();
            assert!(cleared.entries.is_empty());
            assert_eq!(cleared.recently_dispatched, control.recently_dispatched);
            execution.complete_direct_turn(&reservation).await.unwrap();
            execution.wait_for_dispatches().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn settings_refresh_during_admission_or_release_retries_the_only_steer_once() {
    LocalSet::new()
        .run_until(async {
            for refresh_during_release in [false, true] {
                let (execution, ports) = fixture("queued-steer-ready");
                let reservation = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                ports.steerable.set(true);
                ports.fence_on_admission.set(true);
                let _subscription = if refresh_during_release {
                    let owner = Rc::downgrade(&execution);
                    let ports = ports.clone();
                    Some(
                        execution.on_execution_control_updated(move |chat, control| {
                            if !ports.settings_current.get()
                                && control.entries.first().is_some_and(|entry| {
                                    entry.status == StoredQueueEntryStatus::Queued
                                })
                            {
                                ports.settings_current.set(true);
                                owner.upgrade().unwrap().settings_refreshed(chat);
                            }
                            Ok(())
                        }),
                    )
                } else {
                    ports
                        .refresh_on_rejection
                        .replace(Rc::downgrade(&execution));
                    None
                };
                queue_fixture_steer(&execution).await;
                assert_eq!(ports.target_captures.get(), 2);
                assert_eq!(
                    *ports.effects.borrow(),
                    [
                        json!(["settings-blocked"]),
                        json!(["direct-admission"]),
                        json!(["steer"])
                    ]
                );
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(control.entries.is_empty());
                execution.complete_direct_turn(&reservation).await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn settings_refresh_retries_queued_steering_on_the_same_turn() {
    LocalSet::new()
        .run_until(async {
            for fence_on_admission in [false, true] {
                let (execution, ports) = fixture("queued-steer-ready");
                let reservation = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                ports.steerable.set(true);
                ports.settings_current.set(fence_on_admission);
                ports.fence_on_admission.set(fence_on_admission);
                queue_fixture_steer(&execution).await;
                assert_eq!(ports.target_captures.get(), usize::from(fence_on_admission));
                let mut expected = Vec::new();
                if fence_on_admission {
                    expected.push(json!(["settings-blocked"]));
                }
                assert_eq!(*ports.effects.borrow(), expected);
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert_eq!(control.entries.len(), 1);
                assert_eq!(control.entries[0].status, StoredQueueEntryStatus::Queued);

                ports.settings_current.set(true);
                execution.settings_refreshed(CHAT);
                execution.wait_for_dispatches().await.unwrap();
                expected.extend([json!(["direct-admission"]), json!(["steer"])]);
                assert_eq!(*ports.effects.borrow(), expected);
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(control.entries.is_empty());
                assert!(ports.last_turn.borrow().is_none());
                execution.complete_direct_turn(&reservation).await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn steers_a_queued_steer_into_the_active_turn_once_it_can_take_it() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("queued-steer-ready");
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            queue_fixture_steer(&execution).await;
            assert!(ports.effects.borrow().is_empty());
            assert_eq!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .entries
                    .len(),
                1
            );

            ports.steerable.set(true);
            execution.retry_queued_steers(CHAT).unwrap();
            execution.wait_for_dispatches().await.unwrap();
            assert_eq!(
                *ports.effects.borrow(),
                [json!(["direct-admission"]), json!(["steer"])]
            );
            assert!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .entries
                    .is_empty()
            );
            assert!(ports.last_turn.borrow().is_none());
            execution.complete_direct_turn(&reservation).await.unwrap();
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("first")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_queued_steer_stops_retrying_when_the_controller_shuts_down_or_the_chat_disappears() {
    LocalSet::new()
        .run_until(async {
            for shutdown in [true, false] {
                let (execution, ports) = fixture("queued-steer-ready");
                let _reservation = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                queue_fixture_steer(&execution).await;
                if shutdown {
                    execution.begin_shutdown();
                } else {
                    ports.exists.set(false);
                }
                ports.steerable.set(true);
                let captures = ports.target_captures.get();
                execution.retry_queued_steers(CHAT).unwrap();
                execution.wait_for_dispatches().await.unwrap();
                assert_eq!(ports.target_captures.get(), captures);
                assert!(ports.effects.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn shutdown_refuses_steering_to_a_still_current_control_turn() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("queued-steer-ready");
            let _reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            ports.steerable.set(true);
            execution.begin_shutdown();
            let token = CancellationToken::new();
            let error = execution
                .deliver_control_input(
                    coordinator_chat_id(),
                    "Synthetic control",
                    VIEW,
                    Some("first"),
                    ControlInputSignal {
                        token: &token,
                        reason: &|| "cancelled".into(),
                    },
                    Box::new(|_| panic!("shutdown must not schedule a control run")),
                )
                .await
                .unwrap_err();
            assert_eq!(
                garcon_interface::domain_error::as_domain_error(error.as_ref())
                    .unwrap()
                    .code,
                ErrorCode::SERVER_SHUTTING_DOWN,
            );
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn releases_hidden_control_ownership_when_project_or_run_options_are_unavailable() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["project-unavailable", "no-options"] {
                let (execution, ports) = fixture(scenario);
                let token = CancellationToken::new();
                let error = execution
                    .deliver_control_input(
                        coordinator_chat_id(),
                        "Synthetic control message",
                        VIEW,
                        None,
                        ControlInputSignal {
                            token: &token,
                            reason: &|| "cancelled".into(),
                        },
                        Box::new(|_| panic!("unavailable controls must not admit a run")),
                    )
                    .await
                    .unwrap_err();
                if scenario == "project-unavailable" {
                    assert_eq!(
                        garcon_interface::domain_error::as_domain_error(error.as_ref())
                            .unwrap()
                            .code,
                        ErrorCode::PROJECT_UNAVAILABLE,
                    );
                } else {
                    assert_eq!(error.to_string(), "session disappeared");
                }
                assert!(ports.effects.borrow().is_empty());
                assert!(!execution.owns_execution(CHAT));
            }
        })
        .await;
}

#[tokio::test]
async fn drops_a_stale_view_control_without_a_receipt_before_dispatch() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("stale");
            let token = CancellationToken::new();
            execution
                .deliver_server_control_input(
                    CHAT,
                    ServerControlInput {
                        content: "Synthetic control message".into(),
                        transcript_view_id: VIEW.into(),
                        created_at: TIME.into(),
                        receipt: None,
                    },
                    ControlInputSignal {
                        token: &token,
                        reason: &|| "cancelled".into(),
                    },
                )
                .await
                .unwrap();
            execution.wait_for_execution_owners().await;
            assert_eq!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .control_entries
                    .len(),
                1
            );
            ports.ready.set(true);
            execution.trigger_drain(CHAT).await.unwrap();
            assert!(
                execution
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap()
                    .control_entries
                    .is_empty()
            );
            assert!(ports.effects.borrow().is_empty());
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn pauses_waiting_literal_work_after_a_direct_terminal_failure() {
    LocalSet::new()
        .run_until(async {
            for (scenario, outcome) in [
                (
                    "literal-provider-failed",
                    AgentTurnSettlementOutcome::Failed,
                ),
                ("literal-cwd-failed", AgentTurnSettlementOutcome::Finished),
                ("literal-cwd-threw", AgentTurnSettlementOutcome::Finished),
            ] {
                tokio::time::timeout(Duration::from_secs(3), async {
                    let (execution, ports) = fixture(scenario);
                    let reserved = execution
                        .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                        .unwrap();
                    ports.released.notify_one();
                    run(&execution, reserved).await.unwrap();
                    execution
                        .create_chat_queue_entry(CHAT, "pending".into(), None)
                        .await
                        .unwrap();
                    execution.mark_run_terminal_committed(CHAT, "first");
                    execution
                        .on_agent_turn_terminal(CHAT, Some(&turn("first")), outcome)
                        .await
                        .unwrap();
                    execution.check_chat_idle(CHAT).await.unwrap();
                    assert_paused_literal_turn(&execution, &ports, CHAT).await;
                })
                .await
                .unwrap();
            }
        })
        .await;
}

async fn assert_paused_literal_turn(
    execution: &ChatExecutionCoordinator,
    ports: &Ports,
    chat: &str,
) {
    let control = execution.read_chat_execution_control(chat).await.unwrap();
    assert!(
        matches!(control.pause.unwrap().kind, QueuePauseKind::TurnFailed { turn_id, .. } if turn_id == "first")
    );
    assert!(matches!(&control.entries[..], [entry] if entry.content == "pending"));
    assert_eq!(
        ports
            .effects
            .borrow()
            .iter()
            .filter(|effect| effect[0] == "run")
            .count(),
        1
    );
    assert!(!execution.owns_execution(chat));
}

#[tokio::test]
async fn pauses_literal_work_when_direct_admission_fails_before_a_terminal_exists() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("literal-admission-failed");
            let reserved = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let during_launch = async {
                ports.launched.notified().await;
                execution
                    .create_chat_queue_entry(CHAT, "pending".into(), None)
                    .await
                    .unwrap();
                assert!(execution.owns_execution(CHAT));
                ports.released.notify_one();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(run(&execution, reserved), during_launch)
            })
            .await
            .unwrap();
            assert_eq!(result.unwrap_err().to_string(), "Unavailable executable");
            assert_paused_literal_turn(&execution, &ports, CHAT).await;
        })
        .await;
}

#[tokio::test]
async fn admits_server_control_input_on_literal_targets() {
    LocalSet::new().run_until(async {
        let (execution, ports) = fixture("literal-control");
        let token = CancellationToken::new();
        let offer = execution.offer_server_control_input(CHAT, &control_input(), ControlInputSignal {
            token: &token, reason: &|| "cancelled".into(),
        }, None).await.unwrap();
        assert!(matches!(offer, ServerControlOffer::Queued));
        tokio::time::timeout(Duration::from_secs(3), settle_launched(&execution, &ports)).await.unwrap().unwrap();
        execution.wait_for_execution_owners().await;
        assert!(matches!(&ports.effects.borrow()[..], [receipt, run]
            if receipt == &json!(["receipt", "control"]) && run[0] == "run" && run[1] == "control"));
    }).await;
}

#[tokio::test]
async fn hidden_control_run_uses_command_and_submission_identity_without_admitting_user_input() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("hidden");
            let token = CancellationToken::new();
            let reserved = RefCell::new(None);
            execution
                .deliver_control_input(
                    coordinator_chat_id(),
                    "hidden",
                    VIEW,
                    None,
                    ControlInputSignal {
                        token: &token,
                        reason: &|| "cancelled".into(),
                    },
                    Box::new(|turn| {
                        *reserved.borrow_mut() = Some(turn.to_owned());
                        Ok(())
                    }),
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), settle_launched(&execution, &ports))
                .await
                .unwrap()
                .unwrap();
            execution.wait_for_dispatches().await.unwrap();
            assert_eq!(*ports.last_turn.borrow(), reserved.into_inner());
            assert!(
                ports
                    .last_client_request
                    .borrow()
                    .as_ref()
                    .is_some_and(|id| !id.is_empty())
            );
            assert_eq!(
                ports.last_command_type.get(),
                Some(garcon_execution::turn_identity::TurnCommandType::AgentRun)
            );
            assert!(
                ports
                    .last_client_message
                    .borrow()
                    .as_ref()
                    .is_some_and(|message| !message.is_empty())
            );
            assert!(matches!(&ports.effects.borrow()[..], [run] if run[0] == "run"));
        })
        .await;
}

#[tokio::test]
async fn releases_direct_ownership_after_startup_compensation_removes_the_chat() {
    LocalSet::new()
        .run_until(async {
            for committed in [false, true] {
                let (execution, ports) = fixture("literal-start-compensation");
                let _idle =
                    execution.on_chat_idle(|_| panic!("a deleted chat must not publish idle"));
                let reserved = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                let during_launch = async {
                    ports.launched.notified().await;
                    if committed {
                        execution.mark_run_terminal_committed(CHAT, "first");
                    }
                    ports.released.notify_one();
                };
                let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(run(&execution, reserved), during_launch)
                })
                .await
                .unwrap();
                assert_eq!(result.unwrap_err().to_string(), "Session limit reached");
                assert!(!ports.exists.get());
                assert!(!execution.owns_execution(CHAT));
                tokio::time::timeout(
                    Duration::from_secs(3),
                    execution.wait_for_execution_owners(),
                )
                .await
                .unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn holds_direct_ownership_until_the_matching_run_ended_signal() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("matching-run-ended");
            let reserved = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            ports.released.notify_one();
            run(&execution, reserved).await.unwrap();
            assert!(execution.owns_execution(CHAT));
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("unrelated")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            assert!(execution.owns_execution(CHAT));
            execution.mark_run_terminal_committed(CHAT, "first");
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("first")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn direct_turn_settlement_uses_the_dispatched_identity() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("matching-run-ended");
            let reserved = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("before-dispatch"))
                .unwrap();
            ports.released.notify_one();
            run(&execution, reserved).await.unwrap();
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("before-dispatch")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            assert!(execution.owns_execution(CHAT));
            let dispatched = ports.last_turn.borrow().clone().unwrap();
            assert_eq!(dispatched, "first");
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn(&dispatched)),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn follow_on_drain_failure_neither_masks_a_direct_failure_nor_holds_ownership() {
    LocalSet::new()
        .run_until(async {
            for failed_direct_run in [true, false] {
                let (execution, ports) = fixture("direct-and-drain-failures");
                execution
                    .create_chat_queue_entry(CHAT, "queued".into(), None)
                    .await
                    .unwrap();
                let direct = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                execution.trigger_drain(CHAT).await.unwrap();
                assert!(ports.effects.borrow().is_empty());
                let failures = Rc::new(RefCell::new(Vec::new()));
                let _failure = execution.on_turn_failed({
                    let failures = failures.clone();
                    move |_, message, _| {
                        failures.borrow_mut().push(message.to_owned());
                        Ok(())
                    }
                });
                if failed_direct_run {
                    ports.released.notify_one();
                    let error = run(&execution, direct).await.unwrap_err();
                    assert_eq!(error.to_string(), "Synthetic provider failure");
                    assert_eq!(*failures.borrow(), ["Synthetic provider failure"]);
                } else {
                    execution.release_direct_turn(&direct).await.unwrap();
                    assert!(failures.borrow().is_empty());
                }
                assert_eq!(
                    ports.effects.borrow().last(),
                    Some(&json!(["queued-admission"]))
                );
                assert!(!execution.owns_execution(CHAT));
            }
        })
        .await;
}

#[tokio::test]
async fn direct_failure_publishes_idle_when_the_waiting_queue_cannot_dispatch() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("direct-and-drain-failures");
            ports.ready.set(false);
            execution
                .create_chat_queue_entry(CHAT, "waiting".into(), None)
                .await
                .unwrap();
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let idles = Rc::new(Cell::new(0));
            let _idle = execution.on_chat_idle({
                let idles = idles.clone();
                move |_| {
                    idles.set(idles.get() + 1);
                    Ok(())
                }
            });
            ports.released.notify_one();
            assert_eq!(
                run(&execution, reservation).await.unwrap_err().to_string(),
                "Synthetic provider failure"
            );
            assert_eq!(idles.get(), 1);
            assert!(!execution.owns_execution(CHAT));
        })
        .await;
}

#[tokio::test]
async fn retires_an_interrupted_run_and_starts_its_successor_before_the_old_reply() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["interrupt-successor", "late-interrupt-rejection"] {
                let (execution, ports) = fixture(scenario);
                let settled = Rc::new(RefCell::new(Vec::new()));
                let failures = Rc::new(RefCell::new(Vec::new()));
                let _settled = execution.on_turn_settled({
                    let settled = settled.clone();
                    move |_, turn| {
                        settled.borrow_mut().push(turn.turn_id.clone().unwrap());
                        Ok(())
                    }
                });
                let _failed = execution.on_turn_failed({
                    let failures = failures.clone();
                    move |_, message, _| {
                        failures.borrow_mut().push(message.to_owned());
                        Ok(())
                    }
                });
                let reserved = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                let admission = reserved.execution_admission.clone();
                let during_launch = async {
                    ports.launched.notified().await;
                    execution
                        .create_chat_queue_entry(CHAT, "queued successor".into(), None)
                        .await
                        .unwrap();
                    assert_eq!(
                        execution.interrupt_active_turn(CHAT).await.unwrap(),
                        ChatStopOutcome::InterruptRequested
                    );
                    ports.launched.notified().await;
                    assert!(admission.signal().is_cancelled());
                    assert_eq!(*settled.borrow(), ["first"]);
                    let id = ports.last_turn.borrow().clone().unwrap();
                    assert_ne!(id, "first");
                    assert!(execution.owns_execution(CHAT));
                    execution
                        .on_agent_turn_terminal(
                            CHAT,
                            Some(&turn(&id)),
                            AgentTurnSettlementOutcome::Finished,
                        )
                        .await
                        .unwrap();
                    ports.successor_released.notify_one();
                    execution.wait_for_execution_owners().await;
                    ports.released.notify_one();
                };
                let (first, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(run(&execution, reserved), during_launch)
                })
                .await
                .unwrap();
                if scenario == "late-interrupt-rejection" {
                    assert_eq!(first.unwrap_err().to_string(), "late provider failure");
                } else {
                    first.unwrap();
                }
                assert!(failures.borrow().is_empty());
                assert!(!execution.owns_execution(CHAT));
                let control = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(control.entries.is_empty());
                assert!(control.pause.is_none());
            }
        })
        .await;
}

#[tokio::test]
async fn blocks_hidden_control_delivery_while_chat_deletion_is_suppressing_execution() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("hidden-deletion");
            assert!(execution.abort_for_chat_deletion(CHAT).await.unwrap());
            let token = CancellationToken::new();
            let error = execution
                .deliver_control_input(
                    coordinator_chat_id(),
                    "Synthetic control",
                    VIEW,
                    None,
                    ControlInputSignal {
                        token: &token,
                        reason: &|| "cancelled".into(),
                    },
                    Box::new(|_| panic!("deletion must fence control admission")),
                )
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Server control input is currently blocked"
            );
            assert_eq!(
                garcon_interface::domain_error::as_domain_error(error.as_ref())
                    .unwrap()
                    .code,
                ErrorCode::SESSION_BUSY
            );
            assert!(
                ports
                    .effects
                    .borrow()
                    .iter()
                    .all(|effect| effect[0] != "run")
            );
            assert!(!execution.owns_execution(CHAT));
            execution.rollback_chat_deletion(CHAT).unwrap();
        })
        .await;
}

fn failed_turns(execution: &ChatExecutionCoordinator) -> (Rc<Cell<usize>>, Subscription) {
    let failures = Rc::new(Cell::new(0));
    let subscription = execution.on_turn_failed({
        let failures = failures.clone();
        move |_, _, _| {
            failures.set(failures.get() + 1);
            Ok(())
        }
    });
    (failures, subscription)
}

async fn queued(execution: &ChatExecutionCoordinator) -> Vec<String> {
    execution
        .read_chat_execution_control(CHAT)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.content)
        .collect()
}

fn runs(ports: &Ports) -> Vec<Value> {
    ports
        .effects
        .borrow()
        .iter()
        .filter(|effect| effect[0] == "run")
        .map(|effect| effect[1].clone())
        .collect()
}

fn stops(ports: &Ports) -> Vec<Value> {
    ports
        .effects
        .borrow()
        .iter()
        .filter(|effect| effect[0] == "stopped")
        .cloned()
        .collect()
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("operation hung")
}

#[tokio::test]
async fn drain_panic_releases_owner_without_replaying_dequeued_input() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("drain-panic");
            execution
                .create_chat_queue_entry(CHAT, "first".into(), None)
                .await
                .unwrap();
            let held = async {
                ports.launched.notified().await;
                assert!(execution.owns_execution(CHAT));
                execution
                    .create_chat_queue_entry(CHAT, "second".into(), None)
                    .await
                    .unwrap();
                execution.trigger_drain(CHAT).await.unwrap();
                let owners = execution.wait_for_execution_owners();
                tokio::pin!(owners);
                assert!(futures::poll!(&mut owners).is_pending());
                let _fault = test_fault::arm_once("test.provider.run");
                ports.released.notify_one();
                owners.await;
            };
            let (drained, ()) =
                within(async { tokio::join!(execution.trigger_drain(CHAT), held) }).await;
            assert_eq!(drained.unwrap_err().to_string(), "Internal server error");
            assert!(!execution.owns_execution(CHAT));
            assert!(!execution.is_chat_turn_reserved(CHAT));
            assert_eq!(ports.discarded_inputs.get(), 1);
            assert_eq!(queued(&execution).await, ["second"]);
            assert_eq!(runs(&ports), [json!("first")]);

            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drained.unwrap();
            settled.unwrap();
            within(execution.wait_for_execution_owners()).await;
            assert_eq!(runs(&ports), [json!("first"), json!("second")]);
            assert!(queued(&execution).await.is_empty());

            execution
                .create_chat_queue_entry(CHAT, "third".into(), None)
                .await
                .unwrap();
            let fault = test_fault::arm_once("execution.drain.settle");
            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drop(fault);
            assert_eq!(drained.unwrap_err().to_string(), "Internal server error");
            settled.unwrap();
            within(execution.wait_for_execution_owners()).await;
            assert!(
                !execution.owns_execution(CHAT),
                "the drain guard ends the drain when its exit panics"
            );
        })
        .await;
}

#[tokio::test]
async fn direct_panic_releases_matching_reservation_and_preserves_committed_terminal() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("direct-panic");
            let (failures, _failed) = failed_turns(&execution);
            {
                let _fault = test_fault::arm_once("execution.direct.reserve");
                let error = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap_err();
                assert_eq!(error.to_string(), "Internal server error");
            }
            assert!(!execution.owns_execution(CHAT));
            {
                let _fault = test_fault::arm_once("execution.direct.reserve.settle");
                let reserved = garcon_base::panic_containment::contain_sync("test.caller", || {
                    execution.reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                });
                assert!(reserved.is_err());
            }
            assert!(
                !execution.owns_execution(CHAT),
                "the reservation guard releases what the caller never received"
            );

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            {
                let _fault = test_fault::arm_once("execution.direct.finish");
                let error = execution.fail_direct_turn(&reservation).await.unwrap_err();
                assert_eq!(error.to_string(), "Internal server error");
            }
            assert!(
                !execution.owns_execution(CHAT),
                "a panicked settlement releases its reservation"
            );

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let fault = test_fault::arm_once("test.provider.run");
            let panicked = async {
                ports.launched.notified().await;
                ports.released.notify_one();
            };
            let (ran, ()) =
                within(async { tokio::join!(run(&execution, reservation), panicked) }).await;
            drop(fault);
            assert_eq!(ran.unwrap_err().to_string(), "Internal server error");
            assert!(!execution.owns_execution(CHAT));
            assert_eq!(
                failures.get(),
                1,
                "an uncommitted turn publishes its failure"
            );
            assert_eq!(ports.discarded_inputs.get(), 1);

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let committed = async {
                ports.launched.notified().await;
                execution.mark_run_terminal_committed(CHAT, "first");
                ports.released.notify_one();
            };
            let fault = test_fault::arm_once("test.provider.run");
            let (ran, ()) =
                within(async { tokio::join!(run(&execution, reservation), committed) }).await;
            drop(fault);
            assert_eq!(ran.unwrap_err().to_string(), "Internal server error");
            assert_eq!(
                failures.get(),
                1,
                "the committed terminal keeps its outcome"
            );
            assert!(
                execution.owns_execution(CHAT),
                "the committed terminal still settles its attempt"
            );
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("first")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            within(execution.wait_for_execution_owners()).await;
            assert!(!execution.owns_execution(CHAT));

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let (ran, settled) = within(async {
                tokio::join!(
                    run(&execution, reservation),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            ran.unwrap();
            settled.unwrap();
        })
        .await;
}

#[tokio::test]
async fn snapshot_panic_releases_only_its_holder_and_rearms_pending_drain() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("snapshot-panic");
            let commands: &dyn ChatExecutionCommands = execution.as_ref();
            let snapshot = commands.reserve_transcript_snapshot(CHAT).unwrap();
            drop(snapshot.clone());
            assert!(
                commands.owns_execution(CHAT),
                "another holder keeps the snapshot"
            );
            execution
                .create_chat_queue_entry(CHAT, "queued during snapshot".into(), None)
                .await
                .unwrap();
            execution.trigger_drain(CHAT).await.unwrap();
            assert!(
                runs(&ports).is_empty(),
                "the snapshot defers the drain request"
            );
            let owners = execution.wait_for_execution_owners();
            tokio::pin!(owners);
            assert!(futures::poll!(&mut owners).is_pending());
            let mutation = contain_future("test.snapshot.mutation", async move {
                let _held = snapshot;
                tokio::task::yield_now().await;
                panic!("synthetic mutation panic");
            });
            assert!(mutation.await.is_err());
            within(ports.launched.notified()).await;
            assert_eq!(runs(&ports), [json!("queued during snapshot")]);
            let id = ports.last_turn.borrow().clone().unwrap();
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn(&id)),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            ports.released.notify_one();
            within(owners).await;

            let obsolete = commands.reserve_transcript_snapshot(CHAT).unwrap();
            let retained = obsolete.clone();
            commands
                .release_transcript_snapshot(&obsolete)
                .await
                .unwrap();
            let current = commands.reserve_transcript_snapshot(CHAT).unwrap();
            drop((obsolete, retained));
            assert!(
                commands.owns_execution(CHAT),
                "an obsolete token cannot clear a newer snapshot"
            );
            commands
                .release_transcript_snapshot(&current)
                .await
                .unwrap();
            drop(current);
            assert!(!commands.owns_execution(CHAT));

            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let repair = execution
                .replace_turn_with_transcript_snapshot_reservation(CHAT, &identity("first"))
                .unwrap();
            let repeated = execution
                .replace_turn_with_transcript_snapshot_reservation(CHAT, &identity("first"))
                .unwrap();
            assert_eq!(repair, repeated);
            drop(repair);
            drop(repeated);
            assert!(
                execution.owns_execution(CHAT),
                "the live turn keeps ownership"
            );
            execution.release_direct_turn(&reservation).await.unwrap();
            assert!(
                !execution.owns_execution(CHAT),
                "a dropped pending repair does not become the owner"
            );
        })
        .await;
}

#[tokio::test]
async fn stop_pause_panic_clears_only_owned_suppression() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("stop-pause-panic");
            {
                let _fault = test_fault::arm_once("execution.stop.pause");
                let error = execution.stop_active_turn(CHAT).await.unwrap_err();
                assert_eq!(error.to_string(), "Internal server error");
            }
            assert!(stops(&ports).is_empty(), "a failed pause publishes no Stop");
            execution
                .create_chat_queue_entry(CHAT, "after failed stop".into(), None)
                .await
                .unwrap();
            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drained.unwrap();
            settled.unwrap();
            within(execution.wait_for_execution_owners()).await;
            assert_eq!(runs(&ports), [json!("after failed stop")]);
            execution.stop_active_turn(CHAT).await.unwrap();

            let (execution, ports) = fixture("stop-release-panic");
            {
                let _fault = test_fault::arm_once("execution.stop.release");
                let error = execution.stop_active_turn(CHAT).await.unwrap_err();
                assert_eq!(error.to_string(), "Internal server error");
            }
            let commands: &dyn ChatExecutionCommands = execution.as_ref();
            if let Some(pause) = execution
                .read_chat_execution_control(CHAT)
                .await
                .unwrap()
                .pause
            {
                commands.resume_chat_queue(CHAT, &pause.id).await.unwrap();
            }
            execution
                .create_chat_queue_entry(CHAT, "after released stop".into(), None)
                .await
                .unwrap();
            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drained.unwrap();
            settled.unwrap();
            assert_eq!(runs(&ports), [json!("after released stop")]);
        })
        .await;
}

#[tokio::test]
async fn stop_panics_settle_coalesced_waiters_and_allow_retry() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("coalesced");
            let queries: &dyn ChatExecutionQueries = execution.as_ref();
            let reservation = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                .unwrap();
            let fault = test_fault::arm_once("test.provider.abort");
            let release_abort = async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
            };
            let (first, second, ()) = within(async {
                tokio::join!(
                    execution.stop_active_turn(CHAT),
                    execution.stop_active_turn(CHAT),
                    release_abort
                )
            })
            .await;
            drop(fault);
            assert_eq!(first.unwrap().outcome, ChatStopOutcome::Failed);
            assert_eq!(second.unwrap().outcome, ChatStopOutcome::Failed);
            assert_eq!(
                stops(&ports),
                [json!(["stopped", "failed", "stop", "first"])]
            );
            assert!(!queries.is_chat_stop_in_flight(CHAT));
            assert!(
                execution.owns_execution(CHAT),
                "a failed Stop leaves the turn owned"
            );

            let fault = test_fault::arm_once("execution.stop.finish");
            let release_abort = async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
            };
            let (first, second, ()) = within(async {
                tokio::join!(
                    execution.stop_active_turn(CHAT),
                    execution.stop_active_turn(CHAT),
                    release_abort
                )
            })
            .await;
            drop(fault);
            assert_eq!(first.unwrap_err().to_string(), "Internal server error");
            assert_eq!(second.unwrap_err().to_string(), "Internal server error");
            assert_eq!(
                stops(&ports).len(),
                1,
                "no synthetic Stop publication follows a panic"
            );
            assert!(!queries.is_chat_stop_in_flight(CHAT));

            let fault = test_fault::arm_once("execution.stop.settle");
            let release_abort = async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
            };
            let (first, second, ()) = within(async {
                tokio::join!(
                    execution.stop_active_turn(CHAT),
                    execution.stop_active_turn(CHAT),
                    release_abort
                )
            })
            .await;
            drop(fault);
            assert_eq!(first.unwrap_err().to_string(), "Internal server error");
            assert_eq!(second.unwrap_err().to_string(), "Internal server error");
            assert!(
                !queries.is_chat_stop_in_flight(CHAT),
                "the task guard settles waiters when settlement itself panics"
            );

            let retry = async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
            };
            let (stopped, ()) =
                within(async { tokio::join!(execution.stop_active_turn(CHAT), retry) }).await;
            stopped.unwrap();
            assert_eq!(stops(&ports).len(), 3);
            execution.release_direct_turn(&reservation).await.unwrap();
            within(execution.wait_for_execution_owners()).await;
            execution.wait_for_dispatches().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_old_direct_attempt_panic_leaves_the_successor_reservation_untouched() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("successor-panic");
            for site in ["test.provider.run", "execution.direct.run.settle"] {
                let old = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                let fault = test_fault::arm_once(site);
                let successor = async {
                    ports.launched.notified().await;
                    let stopped = execution.stop_active_turn(CHAT).await.unwrap();
                    assert_eq!(stopped.outcome, ChatStopOutcome::InterruptRequested);
                    let successor = execution
                        .reserve_direct_turn(&coordinator_chat_id(), &identity("successor"))
                        .unwrap();
                    ports.released.notify_one();
                    successor
                };
                let (ran, successor) =
                    within(async { tokio::join!(run(&execution, old), successor) }).await;
                drop(fault);
                assert_eq!(ran.unwrap_err().to_string(), "Internal server error");
                execution
                    .assert_direct_turn_reservation_active(&successor)
                    .expect("the old attempt's cleanup must not touch its successor");
                assert!(execution.owns_execution(CHAT));
                execution.release_direct_turn(&successor).await.unwrap();
                within(execution.wait_for_execution_owners()).await;
            }
        })
        .await;
}

#[tokio::test]
async fn a_panicking_handoff_decision_releases_the_queue_control_lock() {
    LocalSet::new()
        .run_until(async {
            let (execution, _ports) = fixture("decision-panic");
            let decided = contain_future(
                "test.decision",
                execution.with_chat_execution_control(CHAT, |_| {
                    Box::pin(async {
                        tokio::task::yield_now().await;
                        decision_panic()
                    })
                }),
            )
            .await;
            assert!(decided.is_err());
            within(execution.with_chat_execution_control(CHAT, |_| Box::pin(async { Ok(()) })))
                .await
                .unwrap();
        })
        .await;
}

fn decision_panic() -> ExecutionOperationResult<()> {
    panic!("synthetic handoff decision panic")
}

#[tokio::test]
async fn a_drain_dropped_before_its_first_poll_still_ends_its_owner() {
    let setup = LocalSet::new();
    let (execution, ports) = setup
        .run_until(async {
            let (execution, ports) = fixture("unpolled-drain");
            execution
                .create_chat_queue_entry(CHAT, "unpolled".into(), None)
                .await
                .unwrap();
            (execution, ports)
        })
        .await;
    let unpolled = LocalSet::new();
    {
        let _entered = unpolled.enter();
        let commands: &dyn ChatExecutionCommands = execution.as_ref();
        commands.rollback_chat_deletion(CHAT).unwrap();
        assert!(
            execution.owns_execution(CHAT),
            "the drain claims its owner before the spawn"
        );
    }
    let invalidations = Rc::new(Cell::new(0));
    let _invalidations = execution.on_processing_invalidated({
        let invalidations = invalidations.clone();
        move |_, _| {
            invalidations.set(invalidations.get() + 1);
            Ok(())
        }
    });
    drop(unpolled);
    assert!(
        !execution.owns_execution(CHAT),
        "dropping the unpolled task ends the drain"
    );
    assert_eq!(
        invalidations.get(),
        1,
        "clients see the dropped drain end through one processing invalidation"
    );
    assert!(runs(&ports).is_empty());
    setup
        .run_until(async {
            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drained.unwrap();
            settled.unwrap();
            assert_eq!(runs(&ports), [json!("unpolled")]);
        })
        .await;
}

#[tokio::test]
async fn an_explicitly_released_snapshot_resumes_a_pending_drain_once() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("snapshot-error-path");
            let commands: &dyn ChatExecutionCommands = execution.as_ref();
            let snapshot = commands.reserve_transcript_snapshot(CHAT).unwrap();
            let held = snapshot.clone();
            execution
                .create_chat_queue_entry(CHAT, "after failed mutation".into(), None)
                .await
                .unwrap();
            execution.trigger_drain(CHAT).await.unwrap();
            let (released, settled) = within(async {
                tokio::join!(
                    commands.release_transcript_snapshot(&snapshot),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            released.unwrap();
            settled.unwrap();
            within(execution.wait_for_execution_owners()).await;
            drop((snapshot, held));
            execution
                .create_chat_queue_entry(CHAT, "not drained by a late drop".into(), None)
                .await
                .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(
                runs(&ports),
                [json!("after failed mutation")],
                "dropping a released token does not resume the drain again"
            );
        })
        .await;
}

#[tokio::test]
async fn a_deletion_abort_panic_rolls_back_its_suppression() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("deletion-abort-panic");
            let commands: &dyn ChatExecutionCommands = execution.as_ref();
            {
                let _fault = test_fault::arm_once("execution.deletion.abort.settle");
                let error = commands.abort_for_chat_deletion(CHAT).await.unwrap_err();
                assert_eq!(error.to_string(), "Internal server error");
            }
            execution
                .create_chat_queue_entry(CHAT, "after aborted deletion".into(), None)
                .await
                .unwrap();
            let (drained, settled) = within(async {
                tokio::join!(
                    execution.trigger_drain(CHAT),
                    settle_launched(&execution, &ports)
                )
            })
            .await;
            drained.unwrap();
            settled.unwrap();
            assert_eq!(runs(&ports), [json!("after aborted deletion")]);
        })
        .await;
}

fn deliver_hidden_control<'a>(
    execution: &'a ChatExecutionCoordinator,
    token: &'a CancellationToken,
) -> impl Future<Output = ExecutionOperationResult<()>> + 'a {
    execution.deliver_control_input(
        coordinator_chat_id(),
        "Synthetic control message",
        VIEW,
        None,
        ControlInputSignal {
            token,
            reason: &|| "cancelled".into(),
        },
        Box::new(|_| Ok(())),
    )
}

#[tokio::test]
async fn dropping_a_control_run_caller_before_scheduling_releases_its_reservation() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("pending-control-drop");
            let token = CancellationToken::new();
            ports.hold_project_check.set(true);
            {
                let delivery = deliver_hidden_control(&execution, &token);
                tokio::pin!(delivery);
                tokio::select! {
                    biased;
                    _ = &mut delivery => panic!("the project check is held"),
                    () = ports.checking_project.notified() => {}
                }
                assert!(
                    execution.owns_execution(CHAT),
                    "the hidden run holds its reservation"
                );
            }
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            assert!(
                !execution.owns_execution(CHAT),
                "dropping the caller releases the reservation"
            );
            let next = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("next"))
                .unwrap();
            execution.release_direct_turn(&next).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_control_run_preparation_releases_its_reservation() {
    LocalSet::new()
        .run_until(async {
            let (execution, _ports) = fixture("pending-control-panic");
            let token = CancellationToken::new();
            {
                let _fault = test_fault::arm_once("test.project.check");
                let delivered =
                    contain_future("test.caller", deliver_hidden_control(&execution, &token)).await;
                assert!(delivered.is_err());
            }
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            assert!(!execution.owns_execution(CHAT));
            let next = execution
                .reserve_direct_turn(&coordinator_chat_id(), &identity("next"))
                .unwrap();
            execution.release_direct_turn(&next).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_unpolled_control_run_release_still_releases_the_reservation() {
    let unpolled = LocalSet::new();
    let execution = unpolled
        .run_until(async {
            let (execution, _ports) = fixture("pending-control-unpolled");
            let token = CancellationToken::new();
            let _fault = test_fault::arm_once("test.project.check");
            let delivered =
                contain_future("test.caller", deliver_hidden_control(&execution, &token)).await;
            assert!(delivered.is_err());
            assert!(
                execution.owns_execution(CHAT),
                "the release task has not run yet"
            );
            execution
        })
        .await;
    drop(unpolled);
    assert!(
        !execution.owns_execution(CHAT),
        "the backstop releases the reservation when its task never runs"
    );
}

#[tokio::test]
async fn an_idle_listener_may_query_and_reserve_the_chat_it_was_told_about() {
    LocalSet::new()
        .run_until(async {
            let (execution, _ports) = fixture("reentrant-idle");
            let weak = Rc::downgrade(&execution);
            let started = Rc::new(RefCell::new(Vec::new()));
            let _started = execution.on_turn_started({
                let (weak, started) = (weak.clone(), started.clone());
                move |chat, run| {
                    let owns = weak.upgrade().unwrap().owns_execution(chat);
                    started
                        .borrow_mut()
                        .push((chat.to_owned(), run.to_owned(), owns));
                    Ok(())
                }
            });
            let first_calls = Rc::new(Cell::new(0));
            let sibling_calls = Rc::new(Cell::new(0));
            let added_calls = Rc::new(Cell::new(0));
            let reserved = Rc::new(RefCell::new(None));
            let added = Rc::new(RefCell::new(None));
            let first = Rc::new(RefCell::new(None));
            first.replace(Some(execution.on_chat_idle({
                let (first_calls, added_calls) = (first_calls.clone(), added_calls.clone());
                let (reserved, added, first) = (reserved.clone(), added.clone(), first.clone());
                move |chat| {
                    first_calls.set(first_calls.get() + 1);
                    let execution = weak.upgrade().unwrap();
                    assert!(!execution.owns_execution(chat));
                    let reservation = execution.reserve_direct_turn(
                        &crate::fixture_chat_id(chat),
                        &identity("reentrant"),
                    )?;
                    reserved.replace(Some(reservation));
                    added.replace(Some(execution.on_chat_idle({
                        let added_calls = added_calls.clone();
                        move |_| {
                            added_calls.set(added_calls.get() + 1);
                            Ok(())
                        }
                    })));
                    drop(first.borrow_mut().take());
                    Ok(())
                }
            })));
            let _sibling = execution.on_chat_idle({
                let sibling_calls = sibling_calls.clone();
                move |_| {
                    sibling_calls.set(sibling_calls.get() + 1);
                    Ok(())
                }
            });

            execution.check_chat_idle(CHAT).await.unwrap();

            assert!(execution.owns_execution(CHAT));
            assert_eq!(
                *started.borrow(),
                [(CHAT.to_owned(), "reentrant".to_owned(), true)]
            );
            assert_eq!(
                (first_calls.get(), sibling_calls.get(), added_calls.get()),
                (1, 1, 0)
            );

            let reservation = reserved.take().unwrap();
            execution.release_direct_turn(&reservation).await.unwrap();
            assert!(!execution.owns_execution(CHAT));
            execution.check_chat_idle(CHAT).await.unwrap();

            assert_eq!(
                (first_calls.get(), sibling_calls.get(), added_calls.get()),
                (1, 2, 1)
            );
        })
        .await;
}

#[tokio::test]
async fn reports_the_certainty_of_a_reserved_turn_that_fails_before_any_terminal() {
    LocalSet::new()
        .run_until(async {
            for (scenario, certainty, message) in [
                (
                    "literal-admission-failed",
                    DirectDispatchCertainty::Definite,
                    "Unavailable executable",
                ),
                (
                    "lost-launch-reply",
                    DirectDispatchCertainty::Unknown,
                    "Synthetic lost launch reply",
                ),
            ] {
                let (execution, ports) = fixture(scenario);
                let reported = Rc::new(RefCell::new(Vec::new()));
                let _failed = execution.on_direct_dispatch_failed({
                    let reported = reported.clone();
                    move |chat, turn, certainty, failure| {
                        reported.borrow_mut().push((
                            chat.to_owned(),
                            turn.turn_id.clone(),
                            certainty,
                            failure.message.clone(),
                        ));
                        Ok(())
                    }
                });
                let reserved = execution
                    .reserve_direct_turn(&coordinator_chat_id(), &identity("first"))
                    .unwrap();
                let release = async {
                    ports.launched.notified().await;
                    ports.released.notify_one();
                };
                let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(run(&execution, reserved), release)
                })
                .await
                .unwrap();
                assert!(result.is_err());
                assert_eq!(
                    *reported.borrow(),
                    [(
                        CHAT.to_owned(),
                        Some("first".to_owned()),
                        certainty,
                        Some(message.to_owned()),
                    )]
                );
            }
        })
        .await;
}
