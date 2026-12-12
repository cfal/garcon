use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::domain_error::DomainError;
use garcon_chats::{
    agent_command_composition::InterAgentMessageComposition,
    chat_list_projector::ChatListProjector,
    chat_message_reader::TranscriptPageReader,
    store::ChatRegistry,
    workspace_reads::{ChatListAccess, ChatSearchDep, list_chats, read_chat, search_transcripts},
};
use garcon_contract::{
    executors::effective_executor_id,
    script::script_fits_encoded,
    workflow_workspace::{
        MAX_WORKFLOW_WORKSPACE_RESULT_BYTES, WorkflowChatSummary, WorkflowPage,
        WorkflowWorkspaceCall, WorkflowWorkspaceResult,
    },
    workflows::WorkflowData,
    workspace_reads::{ListChatsPage, ListChatsRequest},
};
use garcon_execution::fork_commands::{CapturedNativeCheckpoint, ForkCommands};
use garcon_interface::resources::ExecutorResult;
use garcon_js::clock::to_iso_string;
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    identity::checkpoint_id,
    records::{CheckpointCapture, SettleOutcome, WorkspaceSettlementRequest},
};
use tokio_util::sync::CancellationToken;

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
    pub(crate) checkpoint_id: &'a str,
    pub(crate) at_ms: i64,
    pub(crate) signal: &'a CancellationToken,
    pub(crate) dispatch_allowed: Rc<dyn Fn() -> bool>,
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
}

const WORKSPACE_READ_LIMIT: usize = MAX_WORKFLOW_WORKSPACE_RESULT_BYTES - 64;
const WORKSPACE_READ_ACCESS: ChatListAccess<'static> = ChatListAccess {
    executor_id: None,
    transcript_previews: false,
};

impl WorkflowDriver {
    pub(super) async fn drive_workspace(
        &self,
        run_id: &str,
        version: u64,
        operation_id: &str,
        data: &WorkflowData,
    ) -> PassEnd {
        let permit = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return PassEnd::Done,
            permit = self.workspace_gate.acquire() => permit,
        };
        let Ok(_permit) = permit else {
            return PassEnd::Done;
        };
        if !self.wait_unfenced(run_id).await || self.sealed.get() {
            return PassEnd::Done;
        }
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
        let cancel = self.cancel.child_token();
        self.workspace_calls
            .borrow_mut()
            .insert(run_id.into(), cancel.clone());
        let end = self
            .execute_workspace(run_id, operation_id, &call, &cancel)
            .await;
        self.workspace_calls.borrow_mut().remove(run_id);
        cancel.cancel();
        end
    }

    async fn execute_workspace(
        &self,
        run_id: &str,
        operation_id: &str,
        call: &WorkflowWorkspaceCall,
        cancel: &CancellationToken,
    ) -> PassEnd {
        let attempt = match self
            .deps
            .journal
            .claim_workspace(run_id.into(), operation_id.into())
            .await
        {
            Ok(attempt) => attempt,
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
                        .is_some_and(|driver| !driver.sealed.get() && !driver.is_fenced(&run_id))
            }
        });
        let evidence = self
            .deps
            .workspace
            .execute(
                call,
                WorkspaceCallContext {
                    run_id,
                    checkpoint_id: &reference,
                    at_ms: self.deps.clock.now_ms(),
                    signal: cancel,
                    dispatch_allowed,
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
            unfenced = self.wait_unfenced(run_id) => unfenced && !cancel.is_cancelled() && !self.sealed.get(),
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
        let WorkspaceCallContext {
            run_id,
            checkpoint_id,
            at_ms,
            signal,
            dispatch_allowed,
        } = context;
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
                        checkpoint_id: checkpoint_id.into(),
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
                let receipts = self
                    .messages
                    .send_from_workflow(
                        run_id,
                        recipients.clone(),
                        body.clone(),
                        to_iso_string(at_ms)?,
                        signal,
                        dispatch_allowed,
                    )
                    .await?;
                Ok(WorkflowWorkspaceResult::SendMessage {
                    recipients: receipts.into_iter().map(Into::into).collect(),
                }
                .into())
            }
        }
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
