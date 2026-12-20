use std::{cell::OnceCell, collections::BTreeMap, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::interactive_deadline::interactive_deadline;
use garcon_chats::{
    agent_command_composition::InterAgentMessageComposition,
    agent_schedule_controller::AgentScheduleError,
    chat_list_projector::ChatListProjector,
    chat_message_reader::TranscriptPageReader,
    inter_agent_message_controller::WorkflowFenceWait,
    store::ChatRegistry,
    workflow_ticket_operations::{
        self as workflow_tickets, TicketOperationError, WorkflowTicketCaller,
        WorkflowTicketIdentity,
    },
    workspace_reads::{ChatListAccess, ChatSearchDep, list_chats, read_chat, search_transcripts},
};
use garcon_contract::{
    chat_id::ChatId,
    chat_modes::PermissionMode,
    executors::effective_executor_id,
    script::script_fits_encoded,
    workflow_workspace::{
        MAX_WORKFLOW_WORKSPACE_RESULT_BYTES, WorkflowChatSummary, WorkflowPage,
        WorkflowScheduleOutcome, WorkflowStopOutcome, WorkflowTicketReadResult,
        WorkflowWorkspaceCall, WorkflowWorkspaceResult,
    },
    workflows::{WorkflowControllerCapability, WorkflowControllerScope, WorkflowData},
    workspace_reads::{ListChatsPage, ListChatsRequest},
};
use garcon_execution::{
    fork_commands::{CapturedNativeCheckpoint, ForkCommands},
    managed_operation::{ManagedDispatchError, ManagedStopOutcome},
    workflow_control::{
        WorkflowChatControls, WorkflowControlFence, WorkflowControlIdentity, WorkflowControlTarget,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::clock::to_iso_string;
use garcon_stores::tickets::{service::TicketService, setup::TicketRuntime};
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    identity::checkpoint_id,
    records::{
        CheckpointCapture, RunSnapshot, SettleOutcome, WorkspaceClaimOutcome,
        WorkspaceSettlementRequest,
    },
};
use tokio::sync::SemaphorePermit;
use tokio_util::sync::CancellationToken;

use crate::scheduled_prompts::ScheduledPrompts;

use super::{
    PassEnd, WorkflowDriver, bounded, diagnostic,
    observe::{failed, unknown},
};

#[async_trait(?Send)]
pub(crate) trait WorkspaceWorkflowOperations {
    async fn execute(
        &self,
        call: &WorkflowWorkspaceCall,
        context: WorkspaceCallContext<'_>,
    ) -> ExecutorResult<WorkspaceEvidence>;
}

pub(crate) struct WorkspaceCallContext<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) operation_id: &'a str,
    pub(crate) attempt: u32,
    pub(crate) approved_by: &'a str,
    pub(crate) approved_username: Option<&'a str>,
    pub(crate) ticket_store_id: Option<&'a str>,
    pub(crate) checkpoint_id: &'a str,
    pub(crate) at_ms: i64,
    pub(crate) signal: &'a CancellationToken,
    pub(crate) dispatch_allowed: Rc<dyn Fn() -> bool>,
    pub(crate) queued_send: Option<QueuedSendAuthority>,
}

impl WorkspaceCallContext<'_> {
    fn control_identity(&self) -> WorkflowControlIdentity {
        WorkflowControlIdentity {
            run_id: self.run_id.into(),
            operation_id: self.operation_id.into(),
            attempt: self.attempt,
            approved_by: self.approved_by.into(),
        }
    }

    fn control_fence(&self, is_current: Rc<dyn Fn() -> bool>) -> WorkflowControlFence {
        WorkflowControlFence {
            deadline: interactive_deadline(),
            signal: self.signal.clone(),
            is_current,
        }
    }
}

pub(crate) struct QueuedSendAuthority {
    pub(crate) is_current: Rc<dyn Fn() -> bool>,
    pub(crate) fence_wait: WorkflowFenceWait,
}

pub(crate) struct WorkspaceEvidence {
    pub(crate) result: WorkflowWorkspaceResult,
    pub(crate) capture: Option<(CheckpointCapture, CapturedNativeCheckpoint)>,
}

impl From<WorkflowWorkspaceResult> for WorkspaceEvidence {
    fn from(result: WorkflowWorkspaceResult) -> Self {
        Self {
            result,
            capture: None,
        }
    }
}

pub(crate) struct WorkspaceWorkflowAdapter {
    pub(crate) registry: Rc<ChatRegistry>,
    pub(crate) projector: Rc<ChatListProjector>,
    pub(crate) forks: Rc<ForkCommands>,
    pub(crate) pages: Rc<dyn TranscriptPageReader>,
    pub(crate) search: Rc<dyn ChatSearchDep>,
    pub(crate) messages: InterAgentMessageComposition,
    pub(crate) controls: Rc<WorkflowChatControls>,
    pub(crate) tickets: Rc<OnceCell<Rc<TicketRuntime>>>,
    pub(crate) scheduled: Rc<ScheduledPrompts>,
}

const WORKSPACE_READ_LIMIT: usize = MAX_WORKFLOW_WORKSPACE_RESULT_BYTES - 64;
const WORKSPACE_READ_ACCESS: ChatListAccess<'static> = ChatListAccess {
    executor_id: None,
    transcript_previews: false,
};

fn controller_call_authorized(snapshot: &RunSnapshot, call: &WorkflowWorkspaceCall) -> bool {
    use WorkflowControllerCapability as Capability;
    let Some(approved) =
        crate::workflows::preview::approved_controller_actions(snapshot.snapshot_version)
    else {
        return false;
    };
    let required = match call {
        WorkflowWorkspaceCall::ListChats { .. } => Capability::ListChats,
        WorkflowWorkspaceCall::CaptureCheckpoint { .. } => Capability::CaptureCheckpoint,
        WorkflowWorkspaceCall::SearchTranscripts { .. } => Capability::SearchTranscripts,
        WorkflowWorkspaceCall::ReadChat { .. } => Capability::ReadChat,
        WorkflowWorkspaceCall::SendMessage { .. } => Capability::SendMessage,
        WorkflowWorkspaceCall::ResumeAgent { .. } => Capability::ResumeAgent,
        WorkflowWorkspaceCall::StopAgent { .. } => Capability::StopAgent,
        WorkflowWorkspaceCall::TicketRead { .. } => Capability::TicketRead,
        WorkflowWorkspaceCall::TicketWrite { .. } => Capability::TicketWrite,
        WorkflowWorkspaceCall::SchedulePrompt { .. } => Capability::SchedulePrompt,
    };
    approved.scope == WorkflowControllerScope::Workspace
        && approved.capabilities.contains(&required)
}

impl WorkflowDriver {
    pub(super) async fn drive_workspace(
        &self,
        run_id: &str,
        version: u64,
        operation_id: &str,
        data: &WorkflowData,
        snapshot: &RunSnapshot,
    ) -> PassEnd {
        let cancel = Rc::new(self.cancel.child_token());
        {
            let calls = &mut self.state.borrow_mut().workspace_calls;
            calls.retain(|_, current| current.strong_count() != 0);
            calls.insert((run_id.into(), operation_id.into()), Rc::downgrade(&cancel));
        }
        let Some(_permit) = self.admit_workspace(run_id, &cancel).await else {
            return PassEnd::Done;
        };
        let call: WorkflowWorkspaceCall = match serde_json::from_value(serde_json::Value::Object(
            data.clone().into_iter().collect(),
        )) {
            Ok(call) => call,
            Err(_) => {
                return self
                    .block(
                        run_id,
                        version,
                        diagnostic(
                            "workflow-replay-mismatch",
                            "The recorded workspace call is malformed.",
                        ),
                    )
                    .await;
            }
        };
        if !controller_call_authorized(snapshot, &call) {
            return self.block(run_id, version, diagnostic(
                "workflow-controller-authorization",
                "The approved workflow preview does not authorize this controller operation.",
            )).await;
        }
        let end = self
            .execute_workspace(run_id, operation_id, &call, snapshot, &cancel)
            .await;
        if !matches!(
            call,
            WorkflowWorkspaceCall::ResumeAgent { .. } | WorkflowWorkspaceCall::SendMessage { .. }
        ) {
            cancel.cancel();
        }
        end
    }

    async fn admit_workspace(
        &self,
        run_id: &str,
        cancel: &CancellationToken,
    ) -> Option<SemaphorePermit<'_>> {
        while self.workspace_current(run_id, cancel).await {
            let permit = tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                permit = self.workspace_gate.acquire() => permit.ok()?,
            };
            if !self.is_fenced(run_id) && !self.sealed() && !cancel.is_cancelled() {
                return Some(permit);
            }
        }
        None
    }

    async fn execute_workspace(
        &self,
        run_id: &str,
        operation_id: &str,
        call: &WorkflowWorkspaceCall,
        snapshot: &RunSnapshot,
        cancel: &Rc<CancellationToken>,
    ) -> PassEnd {
        let claimed = self
            .deps
            .journal
            .claim_workspace(run_id.into(), operation_id.into(), call.action_id())
            .await;
        let attempt = match claimed {
            Ok(WorkspaceClaimOutcome::Claimed(attempt)) => attempt,
            Ok(WorkspaceClaimOutcome::BudgetLimited) => return PassEnd::Again,
            Err(error) if error.kind == WorkflowStoreErrorKind::Conflict => return PassEnd::Done,
            Err(error) => return self.store_failure(run_id, &error),
        };
        if !self.workspace_current(run_id, cancel).await {
            self.record_settlement(
                run_id,
                operation_id,
                attempt.number,
                failed("The workspace call was cancelled before dispatch."),
            )
            .await;
            return PassEnd::Done;
        }
        let reference = checkpoint_id(operation_id, attempt.number);
        let dispatch_allowed = Rc::new({
            let run_id = run_id.to_owned();
            let driver = self.this.clone();
            let cancel = cancel.clone();
            move || {
                !cancel.is_cancelled()
                    && driver
                        .upgrade()
                        .is_some_and(|driver| !driver.sealed() && !driver.is_fenced(&run_id))
            }
        });
        let evidence = self
            .deps
            .workspace
            .execute(
                call,
                WorkspaceCallContext {
                    run_id,
                    operation_id,
                    attempt: attempt.number,
                    approved_by: &snapshot.consent.confirmed_by,
                    approved_username: snapshot.consent.confirmed_username.as_deref(),
                    ticket_store_id: snapshot.ticket_store_id.as_deref(),
                    checkpoint_id: &reference,
                    at_ms: self.deps.clock.now_ms(),
                    signal: cancel,
                    dispatch_allowed,
                    queued_send: matches!(call, WorkflowWorkspaceCall::SendMessage { .. })
                        .then(|| self.queued_send_authority(run_id, cancel)),
                },
            )
            .await;
        match evidence {
            Ok(WorkspaceEvidence { result, capture })
                if call.writes() || self.workspace_current(run_id, cancel).await =>
            {
                let (checkpoint, lease) = capture.unzip();
                let outcome = self
                    .deps
                    .journal
                    .settle_workspace(WorkspaceSettlementRequest {
                        run_id: attempt.run_id,
                        operation_id: attempt.operation_id,
                        attempt: attempt.number,
                        result,
                        checkpoint,
                    })
                    .await;
                drop(lease);
                self.workspace_settlement_outcome(run_id, operation_id, attempt.number, outcome)
                    .await
            }
            Ok(_) => {
                self.record_settlement(
                    run_id,
                    operation_id,
                    attempt.number,
                    failed("The workspace read was discarded before it could be published."),
                )
                .await;
                PassEnd::Done
            }
            Err(error) => {
                if call.writes() {
                    let error = match error.downcast::<ManagedDispatchError>() {
                        Ok(error) => match *error {
                            ManagedDispatchError::Refused(error) => {
                                self.record_settlement(
                                    run_id,
                                    operation_id,
                                    attempt.number,
                                    failed(&error.to_string()),
                                )
                                .await;
                                return PassEnd::Done;
                            }
                            ManagedDispatchError::Uncertain(error)
                            | ManagedDispatchError::ForkCopyUncertain(error) => error,
                        },
                        Err(error) => error,
                    };
                    self.record_settlement(
                        run_id,
                        operation_id,
                        attempt.number,
                        unknown(&format!(
                            "The workspace write outcome is uncertain: {error}"
                        )),
                    )
                    .await;
                    return PassEnd::Done;
                }
                if cancel.is_cancelled() {
                    self.record_settlement(
                        run_id,
                        operation_id,
                        attempt.number,
                        failed("The workspace read was cancelled."),
                    )
                    .await;
                    return PassEnd::Done;
                }
                let message = bounded(&error.to_string());
                self.record_settlement(run_id, operation_id, attempt.number, failed(&message))
                    .await;
                PassEnd::Done
            }
        }
    }

    async fn workspace_settlement_outcome(
        &self,
        run_id: &str,
        operation_id: &str,
        attempt: u32,
        outcome: garcon_stores::workflows::errors::WorkflowResult<SettleOutcome>,
    ) -> PassEnd {
        match outcome {
            Ok(SettleOutcome::Recorded { .. }) => PassEnd::Again,
            Ok(_) => PassEnd::Done,
            Err(error) => {
                self.record_settlement(
                    run_id,
                    operation_id,
                    attempt,
                    unknown(&format!(
                        "The workspace result could not be recorded: {}",
                        error.message
                    )),
                )
                .await;
                PassEnd::Done
            }
        }
    }

    async fn workspace_current(&self, run_id: &str, cancel: &CancellationToken) -> bool {
        tokio::select! {
            biased;
            () = cancel.cancelled() => false,
            unfenced = self.wait_unfenced(run_id) => unfenced && !cancel.is_cancelled() && !self.sealed(),
        }
    }

    fn queued_send_authority(
        &self,
        run_id: &str,
        cancel: &Rc<CancellationToken>,
    ) -> QueuedSendAuthority {
        let is_current = Rc::new({
            let driver = self.this.clone();
            let cancel = cancel.clone();
            move || {
                !cancel.is_cancelled() && driver.upgrade().is_some_and(|driver| !driver.sealed())
            }
        });
        let fence_wait = Rc::new({
            let driver = self.this.clone();
            let run_id = run_id.to_owned();
            let cancel = cancel.clone();
            move || -> Option<LocalBoxFuture<'static, ()>> {
                let fence = driver
                    .upgrade()?
                    .state
                    .borrow()
                    .fences
                    .get(&run_id)
                    .cloned()?;
                let driver = driver.clone();
                let cancel = cancel.clone();
                Some(Box::pin(async move {
                    let released = fence.released.notified();
                    if fence.holders.get() == 0
                        || driver.upgrade().is_none_or(|driver| driver.sealed())
                    {
                        return;
                    }
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {},
                        () = released => {},
                    }
                }))
            }
        });
        QueuedSendAuthority {
            is_current,
            fence_wait,
        }
    }
}

#[async_trait(?Send)]
impl WorkspaceWorkflowOperations for WorkspaceWorkflowAdapter {
    async fn execute(
        &self,
        call: &WorkflowWorkspaceCall,
        context: WorkspaceCallContext<'_>,
    ) -> ExecutorResult<WorkspaceEvidence> {
        let signal = context.signal;
        match call {
            WorkflowWorkspaceCall::ListChats {
                filter,
                limit,
                offset,
            } => {
                let page = list_chats(
                    &self.registry,
                    &self.projector,
                    &ListChatsRequest {
                        filter: filter.clone(),
                        limit: *limit,
                        offset: u64::from(*offset),
                    },
                    WORKSPACE_READ_ACCESS,
                    WORKSPACE_READ_LIMIT,
                    signal,
                )
                .await?;
                let result = project_list(page)?;
                if !call.accepts(&result)
                    || !script_fits_encoded(&result, MAX_WORKFLOW_WORKSPACE_RESULT_BYTES)
                {
                    return Err(
                        DomainError::new_validation("Invalid workflow chat listing page").into(),
                    );
                }
                Ok(result.into())
            }
            WorkflowWorkspaceCall::CaptureCheckpoint { chat_id } => {
                let lease = tokio::select! {
                    biased;
                    () = signal.cancelled() => return Err(DomainError::new_validation("Workspace checkpoint capture was cancelled.").into()),
                    point = self.forks.capture_current_native_checkpoint(chat_id) => point?,
                };
                let point = &lease.point;
                let current = self
                    .registry
                    .get_chat(chat_id.as_str())
                    .filter(|current| current.agent_ownership_epoch == point.agent_ownership_epoch)
                    .ok_or_else(|| {
                        DomainError::new_validation("The checkpoint owner changed before capture.")
                    })?;
                if point.source.chat_id != *chat_id {
                    return Err(DomainError::new_validation(
                        "The captured checkpoint belongs to a different chat.",
                    )
                    .into());
                }
                let capture = CheckpointCapture {
                    executor_id: effective_executor_id(current.executor_id.as_deref()),
                    chat_id: chat_id.to_string(),
                    view_id: point.transcript_view_id.clone(),
                    ordinal: point.ordinal,
                    source_turn_id: point.source.turn_id.clone(),
                    anchor_ordinal: point.anchor_ordinal,
                    agent_ownership_epoch: point.agent_ownership_epoch.clone(),
                };
                Ok(WorkspaceEvidence {
                    result: WorkflowWorkspaceResult::CaptureCheckpoint {
                        chat_id: chat_id.clone(),
                        checkpoint_id: context.checkpoint_id.into(),
                    },
                    capture: Some((capture, lease)),
                })
            }
            WorkflowWorkspaceCall::ReadChat { request } => {
                let window = read_chat(
                    &self.registry,
                    self.pages.as_ref(),
                    request,
                    WORKSPACE_READ_ACCESS,
                    WORKSPACE_READ_LIMIT,
                    signal,
                )
                .await?;
                Ok(WorkflowWorkspaceResult::ReadChat { window }.into())
            }
            WorkflowWorkspaceCall::SearchTranscripts { request } => {
                let result = search_transcripts(
                    (&self.registry, &self.projector, self.search.as_ref()),
                    request,
                    WORKSPACE_READ_ACCESS,
                    WORKSPACE_READ_LIMIT,
                    signal,
                )
                .await?;
                Ok(WorkflowWorkspaceResult::SearchTranscripts {
                    page: Box::new(result.search),
                }
                .into())
            }
            WorkflowWorkspaceCall::SendMessage { recipients, body } => {
                let check =
                    self.non_bypass_targets(recipients, context.dispatch_allowed.clone())?;
                let queued = context
                    .queued_send
                    .as_ref()
                    .ok_or("Missing queued workflow message authority")?;
                let fence = context.control_fence(queued.is_current.clone());
                let mut guards = BTreeMap::new();
                for chat in recipients {
                    if let Ok(guard) = self
                        .controls
                        .capture_message_guard(chat.clone(), &fence)
                        .await
                    {
                        guards.insert(
                            chat.clone(),
                            guard.with_fence_wait(queued.fence_wait.clone()),
                        );
                    }
                }
                let receipts = self
                    .messages
                    .send_from_workflow(
                        context.run_id,
                        recipients.clone(),
                        body.clone(),
                        to_iso_string(context.at_ms)?,
                        signal,
                        check,
                        &guards,
                    )
                    .await?;
                Ok(WorkflowWorkspaceResult::SendMessage {
                    recipients: receipts.into_iter().map(Into::into).collect(),
                }
                .into())
            }
            WorkflowWorkspaceCall::ResumeAgent { chat_id, prompt } => {
                let (target, fence) = self.conversational_target(chat_id, &context).await?;
                let identity = context.control_identity();
                let (turn_id, uncertain) = match self
                    .controls
                    .resume(identity.clone(), target.clone(), prompt.clone(), fence)
                    .await
                {
                    Ok(receipt)
                        if receipt.workflow == identity
                            && receipt.accepted.chat_id == *chat_id
                            && receipt.accepted.success =>
                    {
                        (Some(receipt.accepted.turn_id), false)
                    }
                    Err(ManagedDispatchError::Uncertain(_)) => {
                        let known = self
                            .controls
                            .accepted_resume_turn(&identity, &target, prompt)
                            .await
                            .filter(|turn| turn.chat_id == *chat_id)
                            .map(|turn| turn.turn_id);
                        (known, true)
                    }
                    Ok(_) | Err(ManagedDispatchError::ForkCopyUncertain(_)) => (None, true),
                    Err(error) => return Err(error.into()),
                };
                Ok(WorkflowWorkspaceResult::ResumeAgent {
                    chat_id: chat_id.clone(),
                    turn_id,
                    uncertain,
                }
                .into())
            }
            WorkflowWorkspaceCall::StopAgent { chat_id, turn_id } => {
                let identity = context.control_identity();
                let fence = context.control_fence(context.dispatch_allowed.clone());
                let target = self
                    .controls
                    .capture_target(chat_id.clone(), &fence)
                    .await
                    .map_err(ManagedDispatchError::Refused)?;
                let turn_id = turn_id
                    .clone()
                    .or_else(|| self.controls.capture_stop_turn(&target));
                let outcome = if let Some(turn) = &turn_id {
                    match self
                        .controls
                        .stop(identity.clone(), target, turn.clone(), fence)
                        .await
                    {
                        Ok(receipt)
                            if receipt.workflow == identity
                                && receipt.chat_id == *chat_id
                                && receipt.turn_id == *turn =>
                        {
                            match receipt.outcome {
                                ManagedStopOutcome::NotCurrent => WorkflowStopOutcome::NotCurrent,
                                ManagedStopOutcome::AlreadyIdle => WorkflowStopOutcome::AlreadyIdle,
                                ManagedStopOutcome::InterruptRequested => {
                                    WorkflowStopOutcome::InterruptRequested
                                }
                                ManagedStopOutcome::Failed => WorkflowStopOutcome::Failed,
                            }
                        }
                        Ok(_)
                        | Err(
                            ManagedDispatchError::Uncertain(_)
                            | ManagedDispatchError::ForkCopyUncertain(_),
                        ) => WorkflowStopOutcome::Failed,
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    WorkflowStopOutcome::AlreadyIdle
                };
                Ok(WorkflowWorkspaceResult::StopAgent {
                    chat_id: chat_id.clone(),
                    turn_id,
                    outcome,
                }
                .into())
            }
            WorkflowWorkspaceCall::TicketRead { payload } => {
                let (service, caller) = self.ticket_access(&context)?;
                let result =
                    workflow_tickets::read(service, &caller, payload.clone(), signal, || {
                        check_workspace_authority(&context.dispatch_allowed)
                    })
                    .await
                    .map_err(ticket_error)?;
                let reply = WorkflowTicketReadResult::from_result(result)
                    .filter(|reply| reply.version().store_id == service.store_id())
                    .ok_or_else(|| {
                        DomainError::new_validation(
                            "The ticket read does not match the pinned store.",
                        )
                    })?;
                Ok(WorkflowWorkspaceResult::TicketRead { reply }.into())
            }
            WorkflowWorkspaceCall::TicketWrite { payload } => {
                let (service, caller) = self.ticket_access(&context)?;
                let receipt = workflow_tickets::write(
                    service,
                    &caller,
                    WorkflowTicketIdentity {
                        run_id: context.run_id,
                        operation_id: context.operation_id,
                        attempt: context.attempt,
                        expected_store_id: service.store_id(),
                    },
                    payload.clone(),
                    signal,
                    || check_workspace_authority(&context.dispatch_allowed),
                )
                .await
                .map_err(ticket_error)?;
                Ok(WorkflowWorkspaceResult::TicketWrite { receipt }.into())
            }
            WorkflowWorkspaceCall::SchedulePrompt { chat_id, schedule } => {
                let (target, fence) = self.conversational_target(chat_id, &context).await?;
                let identity = context.control_identity();
                let outcome = match self
                    .scheduled
                    .schedule_from_workflow(identity, target, schedule.clone(), fence)
                    .await
                {
                    Ok(receipt) => WorkflowScheduleOutcome::Scheduled { receipt },
                    Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. }) => {
                        WorkflowScheduleOutcome::Uncertain { schedule_id }
                    }
                    Err(AgentScheduleError::Failed(error)) => {
                        return Err(ManagedDispatchError::Refused(error).into());
                    }
                };
                Ok(WorkflowWorkspaceResult::SchedulePrompt {
                    chat_id: chat_id.clone(),
                    outcome,
                }
                .into())
            }
        }
    }
}

impl WorkspaceWorkflowAdapter {
    async fn conversational_target(
        &self,
        chat_id: &ChatId,
        context: &WorkspaceCallContext<'_>,
    ) -> Result<(WorkflowControlTarget, WorkflowControlFence), ManagedDispatchError> {
        let check = self.non_bypass_targets(
            std::slice::from_ref(chat_id),
            context.dispatch_allowed.clone(),
        )?;
        let fence = context.control_fence(check);
        let target = self
            .controls
            .capture_conversational_target(chat_id.clone(), &fence)
            .await
            .map_err(ManagedDispatchError::Refused)?;
        Ok((target, fence))
    }

    fn non_bypass_targets(
        &self,
        recipients: &[ChatId],
        current: Rc<dyn Fn() -> bool>,
    ) -> Result<Rc<dyn Fn() -> bool>, ManagedDispatchError> {
        let registry = self.registry.clone();
        let recipients = recipients.to_vec();
        let check = Rc::new(move || {
            current()
                && recipients.iter().all(|chat| {
                    registry.get_chat(chat.as_str()).is_none_or(|entry| {
                        !matches!(
                            entry.permission_mode,
                            PermissionMode::ManualBypass | PermissionMode::BypassPermissions
                        )
                    })
                })
        });
        if !check() {
            return Err(ManagedDispatchError::Refused(
                DomainError::new_validation("The operation is no longer admitted or would use an existing chat's bypass mode.").into()
            ));
        }
        Ok(check)
    }

    fn ticket_access(
        &self,
        context: &WorkspaceCallContext<'_>,
    ) -> Result<(&TicketService, WorkflowTicketCaller), ManagedDispatchError> {
        let unavailable = || {
            ManagedDispatchError::Refused(
                DomainError::new_validation(
                    "The ticket store of this workflow run is unavailable or changed.",
                )
                .into(),
            )
        };
        let service = self
            .tickets
            .get()
            .ok_or_else(unavailable)?
            .service()
            .map_err(|error| ManagedDispatchError::Refused(error.into()))?;
        if context.ticket_store_id != Some(service.store_id()) {
            return Err(unavailable());
        }
        let caller = WorkflowTicketCaller::from_confirmed_actor(
            context.approved_by,
            context.approved_username,
        )
        .map_err(ticket_error)?;
        Ok((service, caller))
    }
}

fn check_workspace_authority(check: &Rc<dyn Fn() -> bool>) -> ExecutorResult<()> {
    if !check() {
        return Err(DomainError::new_validation(
            "The workflow workspace operation is no longer admitted.",
        )
        .into());
    }
    Ok(())
}

fn ticket_error(error: TicketOperationError) -> ManagedDispatchError {
    match error {
        TicketOperationError::Refused { code, message } => {
            ManagedDispatchError::Refused(DomainError::new(code, message, 409, false).into())
        }
        TicketOperationError::Unknown { .. } => ManagedDispatchError::Uncertain(
            "The ticket store could not prove the exact mutation outcome.".into(),
        ),
    }
}

fn project_list(
    ListChatsPage { items, page }: ListChatsPage,
) -> ExecutorResult<WorkflowWorkspaceResult> {
    Ok(WorkflowWorkspaceResult::ListChats {
        items: items
            .into_iter()
            .map(|item| WorkflowChatSummary {
                chat_id: item.chat_id,
                executor_id: item.executor_id,
                title: item.title,
                agent_id: item.agent_id,
                processing_phase: item.processing_phase,
            })
            .collect(),
        page: WorkflowPage {
            offset: u32::try_from(page.offset)?,
            limit: page.limit,
            total: u32::try_from(page.total)?,
            has_more: page.has_more,
            next_offset: page.next_offset.map(u32::try_from).transpose()?,
        },
    })
}
