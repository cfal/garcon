use std::{collections::HashSet, rc::Rc};

use garcon_chats::{
    agent_command_composition::InterAgentMessageComposition,
    agent_command_usage::{ScriptUsage, ScriptUsageKind},
    inter_agent_message_controller::{CheckedMessage, CheckedMessageOrigin},
    script_invocations::{
        OwnChange, ReplacedOwners, ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest,
        ScriptInvocationOrigin, SuccessorOwner,
    },
};
use garcon_contract::{
    chat_id::ChatId,
    chat_modes::PermissionMode,
    executors::effective_executor_id,
    garcon_agent_result::{AgentChildAdmissionOutcome, AgentChildRejectionReason},
    garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
    script::{
        ScriptCall, ScriptCallResult, ScriptMessageReceipt, ScriptMessageStatus, ScriptSendMessage,
    },
    script_permissions::{
        DenialCause, ExecutorScope, ScriptApprovalPresentation, ScriptPermissionKey,
        ScriptPermissionValue, ScriptTurnProfile, script_policy_permission,
    },
    script_result::{
        ScriptEffect, ScriptEffectStatus, ScriptErrorPhase, ScriptMessageEffect,
        ScriptMessageEffectStatus, ScriptResultError,
    },
    start_selection::StartSelectionErrorCode,
    transcript_notice_details::InterAgentMessageResult,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::store::LedgerKey;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::script_permissions::broker::{
    ScriptApprovalBroker, ScriptApprovalMode, ScriptAuthorization, ScriptOperation, ScriptOrigin,
    ScriptPolicyError,
};

use super::Scope;
use workspace::schedules::Change as ScheduleChange;

#[derive(Clone)]
pub(super) struct Operations {
    pub preambles: Rc<garcon_stores::preambles::service::PreambleService>,
    pub workflows: std::cell::OnceCell<std::rc::Weak<crate::workflows::WorkflowRunService>>,
    pub feeds: Rc<garcon_chats::chat_transient_feed::ChatTransientFeedStore>,
    pub usage: Rc<ScriptUsage>,
    pub scope: Rc<Scope>,
    pub approvals: Rc<ScriptApprovalBroker>,
    pub messages: Rc<InterAgentMessageComposition>,
    pub starts: Rc<garcon_execution::start_commands::DelegatedStartCommands>,
    pub selection: Rc<garcon_execution::agent_start_selection_service::AgentStartSelectionService>,
    pub ids: Rc<garcon_chats::chat_id_allocator::ChatIdAllocator>,
    pub chat_lock: Rc<garcon_base::keyed_lock::KeyedLock>,
    pub directory: Rc<garcon_remote_client::directory::AgentDirectory>,
    pub children: Rc<super::children::ChildReplies>,
    pub runs: Rc<garcon_execution::handoff_commands::HandoffCommands>,
    pub sessions: Rc<garcon_execution::session_commands::SessionCommands>,
    pub handoffs: Rc<garcon_execution::agent_handoff_service::AgentHandoffService>,
    pub coordinator: Rc<garcon_execution::chat_execution_coordinator::ChatExecutionCoordinator>,
    pub agents: Rc<garcon_execution::agent_registry::AgentRegistry>,
    pub activity: Rc<garcon_chats::chat_processing_activity::ChatProcessingActivity>,
    pub chat_tags: Rc<garcon_chats::chat_tag_mutation_service::ChatTagMutationService>,
    pub forks: Rc<garcon_execution::fork_commands::ForkCommands>,
    pub chat_rows: Rc<garcon_chats::chat_row_service::ChatRowService>,
    pub export_service: Rc<garcon_chats::transcript_export::TranscriptExportService>,
    pub handoff_service: Rc<garcon_chats::handoff_artifact::HandoffArtifactService>,
    pub scheduled: Rc<crate::scheduled_prompts::ScheduledPrompts>,
    pub tickets: Rc<garcon_stores::tickets::setup::TicketRuntime>,
    pub search: Rc<dyn garcon_chats::workspace_reads::ChatSearchDep>,
    pub projector: Rc<garcon_chats::chat_list_projector::ChatListProjector>,
}

mod archive_child;
mod delegation;
mod messaging;
mod preamble_data;
mod snippets;
mod watches;
mod workflows;
mod workspace;

pub(super) struct CheckedSend {
    pub receipts: Vec<InterAgentMessageResult>,
    pub certainty: ScriptEffectStatus,
    pub disclosure: ScriptDisclosureGuard,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct MessageTarget {
    chat_id: ChatId,
    #[serde(skip)]
    ledger_key: LedgerKey,
    ownership_epoch: String,
    settings_revision: u64,
    executor_id: String,
    worker_instance_id: String,
    view_id: String,
    project: String,
    agent_id: String,
    route: garcon_contract::start_selection::ResolvedModelSelection,
    permission_mode: garcon_contract::chat_modes::PermissionMode,
    thinking_mode: garcon_contract::chat_modes::ThinkingMode,
}

#[derive(PartialEq, Eq, serde::Serialize)]
struct MessageSender {
    chat_id: ChatId,
    ownership_epoch: String,
    permission_mode: PermissionMode,
    comparison_mode: PermissionMode,
}

fn comparison_mode(agent: &str, mode: PermissionMode) -> PermissionMode {
    if garcon_contract::agents::direct_api_agent_protocol(agent).is_some() {
        PermissionMode::Default
    } else {
        mode
    }
}

impl MessageSender {
    fn capture(scope: &Scope, id: &ChatId) -> Option<Self> {
        let entry = scope.chats.get_chat(id)?;
        Some(Self {
            chat_id: id.clone(),
            ownership_epoch: entry.agent_ownership_epoch,
            permission_mode: entry.permission_mode,
            comparison_mode: comparison_mode(&entry.agent_id, entry.permission_mode),
        })
    }
}

impl MessageTarget {
    fn sender(&self) -> MessageSender {
        MessageSender {
            chat_id: self.chat_id.clone(),
            ownership_epoch: self.ownership_epoch.clone(),
            permission_mode: self.permission_mode,
            comparison_mode: comparison_mode(&self.agent_id, self.permission_mode),
        }
    }

    fn summary(&self) -> String {
        format!(
            "{} on {} ({}, {}, {})",
            self.chat_id,
            self.executor_id,
            self.project,
            self.route.model,
            self.permission_mode.as_str()
        )
    }

    fn approval_destination(&self, title: &str, count: usize) -> String {
        let title: String = title.escape_debug().take(80).collect();
        let line = format!(
            "{} \"{}\" — {} (counts as {}) — {} on {} ({}) — {}",
            self.chat_id,
            title,
            self.agent_id,
            comparison_mode(&self.agent_id, self.permission_mode).as_str(),
            self.route.model,
            self.executor_id,
            self.permission_mode.as_str(),
            self.project,
        );
        Self::recipient_preview(line, RECIPIENT_PREVIEW_BYTES / count)
    }

    fn recipient_preview(mut line: String, limit: usize) -> String {
        const MARKER: &str = "… [preview truncated]";
        if line.len() > limit {
            line.truncate(line.floor_char_boundary(limit - MARKER.len()));
            line.push_str(MARKER);
        }
        line
    }
}

impl Operations {
    fn check_request(&self, request: &ScriptHostRequest<'_>) -> Result<(), ScriptResultError> {
        let function = function_name(&request.call);
        if Instant::now() >= request.budget.deadline() {
            return Err(error(
                request.index,
                function,
                DEADLINE_EXCEEDED.0,
                DEADLINE_EXCEEDED.1,
            ));
        }
        if request.signal.is_cancelled()
            || !(request.prior_disclosure)()
            || !self.scope.is_current(&request.invocation.origin)
        {
            return Err(policy_error(
                request.index,
                function,
                ScriptPolicyError::Stale,
            ));
        }
        Ok(())
    }

    fn preflight(
        &self,
        request: &ScriptHostRequest<'_>,
        rules: &[ScriptPermissionKey],
    ) -> Result<ScriptOrigin, ScriptResultError> {
        self.check_request(request)?;
        let policy_failure = |cause: ScriptPolicyError| {
            let error = policy_error(request.index, function_name(&request.call), cause);
            record_denial(request, &error, cause);
            error
        };
        let source = to_policy_origin(&request.invocation.origin)
            .map_err(|_| policy_failure(ScriptPolicyError::Stale))?;
        preflight_policy(&self.approvals, &source, rules).map_err(policy_failure)?;
        Ok(source)
    }

    async fn ask(
        &self,
        request: &ScriptHostRequest<'_>,
        source: &ScriptOrigin,
        operation: &ScriptOperation,
    ) -> Result<ScriptAuthorization, ScriptResultError> {
        self.authorize_and_save_chat_data(request, source, operation, ScriptApprovalMode::Policy)
            .await
    }

    async fn authorize_and_save_chat_data(
        &self,
        request: &ScriptHostRequest<'_>,
        source: &ScriptOrigin,
        operation: &ScriptOperation,
        mode: ScriptApprovalMode,
    ) -> Result<ScriptAuthorization, ScriptResultError> {
        self.check_request(request)?;
        let function = function_name(&request.call);
        let mut policy = self
            .approvals
            .snapshot(source)
            .map_err(|error| policy_error(request.index, function, error))?;
        if !request.invocation.invocation_id.is_empty() {
            policy.tool_id = Some(garcon_contract::script_result::script_tool_id(
                &request.invocation.invocation_id,
            ));
        }
        let permit = authorize_with_prior_disclosure(
            request.prior_disclosure.as_ref(),
            self.approvals
                .authorize_with_mode(&policy, operation.clone(), mode, request.signal),
        )
        .await
        .map_err(|error| {
            let failure = policy_error(request.index, function, error);
            record_denial(request, &failure, error);
            failure
        })?;
        request.budget.exclude_approval_wait(permit.approval_wait());
        request.save_chat_data().await?;
        Ok(permit)
    }

    fn recheck_approval(
        &self,
        request: &ScriptHostRequest<'_>,
        permit: ScriptAuthorization,
        operation: &ScriptOperation,
    ) -> Result<ScriptDisclosureGuard, ScriptResultError> {
        let proof = self
            .approvals
            .recheck(permit, operation)
            .map_err(|cause| policy_error(request.index, function_name(&request.call), cause))?;
        let approvals = self.approvals.clone();
        Ok(Rc::new(move || {
            approvals.recheck_disclosure(&proof).is_ok()
        }))
    }

    fn executor_scope(&self, origin: &ScriptInvocationOrigin) -> Option<ExecutorScope> {
        let policy = self.scope.policy()?;
        let (rules, _) = crate::script_permissions::executor_policy(
            &self.scope.executors,
            &policy,
            &origin.scope.executor_id,
        )?;
        Some(rules.scope)
    }

    fn within_scope(&self, request: &ScriptHostRequest<'_>) -> bool {
        let origin = &request.invocation.origin;
        let Some(scope) = self.executor_scope(origin) else {
            return false;
        };
        Self::call_in_scope(
            &request.call,
            scope,
            &origin.scope.executor_id,
            || {
                self.scope
                    .chats
                    .get_chat(origin.ledger_key.chat_id())
                    .and_then(|entry| entry.parent_chat_id)
            },
            |chat| {
                self.scope
                    .chats
                    .get_chat(chat)
                    .map(|entry| effective_executor_id(entry.executor_id.as_deref()))
            },
        )
    }

    fn call_in_scope(
        call: &ScriptCall,
        scope: ExecutorScope,
        source: &str,
        parent: impl FnOnce() -> Option<ChatId>,
        executor: impl Fn(&ChatId) -> Option<String>,
    ) -> bool {
        let allowed =
            |chat: &ChatId| executor(chat).is_none_or(|target| scope.allows(source, &target));
        let executor_target = |target: &Option<String>| {
            target
                .as_deref()
                .is_none_or(|target| scope.allows(source, target))
        };
        match call {
            ScriptCall::StartChat(input) | ScriptCall::StartChildChat(input) => {
                executor_target(&input.executor_id)
            }
            ScriptCall::StartChildWorkflow(input) => executor_target(&input.executor_id),
            ScriptCall::ListAgents(input) => executor_target(&input.executor_id),
            ScriptCall::ListModels(input) => executor_target(&input.executor_id),
            ScriptCall::SendMessage(input) => input.recipients.iter().all(allowed),
            ScriptCall::WatchTurns(input) | ScriptCall::WatchChildTurns(input) => {
                input.turns.iter().all(|turn| allowed(&turn.chat_id))
            }
            ScriptCall::ReplyParent(_) => parent().as_ref().is_none_or(allowed),
            ScriptCall::GetTurn(input) | ScriptCall::GetChildTurn(input) => allowed(&input.chat_id),
            ScriptCall::ArchiveChildChat(input) => allowed(&input.chat_id),
            ScriptCall::ResumeChat(input) | ScriptCall::ResumeChildChat(input) => {
                allowed(&input.chat_id)
            }
            ScriptCall::StopChat(input) | ScriptCall::StopChildChat(input) => {
                allowed(&input.chat_id)
            }
            ScriptCall::DeleteChildChat(input) => allowed(&input.chat_id),
            ScriptCall::ReadChat(input) => allowed(&input.chat_id),
            ScriptCall::ForkChat(input) => allowed(&input.chat_id),
            ScriptCall::AnswerPermission(input) => allowed(&input.chat_id),
            ScriptCall::AnswerQuestion(input) => allowed(&input.chat_id),
            ScriptCall::AddChatRow(input) => allowed(&input.chat_id),
            ScriptCall::ChatStatus(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::RenameChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::ArchiveChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::UnarchiveChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::PinChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::UnpinChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::SetChatTags(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::ExportChat(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::ExportHandoff(input) => input.chat_id.as_ref().is_none_or(allowed),
            ScriptCall::ChatId
            | ScriptCall::SetPreambleData { .. }
            | ScriptCall::DeletePreambleData { .. }
            | ScriptCall::AddRow(_)
            | ScriptCall::ListChats(_)
            | ScriptCall::GetSavedWorkflow(_)
            | ScriptCall::CreateSavedWorkflow(_)
            | ScriptCall::UpdateSavedWorkflow(_)
            | ScriptCall::DeleteSavedWorkflow(_)
            | ScriptCall::ListSavedWorkflows { .. }
            | ScriptCall::ListChildWorkflows { .. }
            | ScriptCall::GetChildWorkflow { .. }
            | ScriptCall::AnswerChildWorkflow { .. }
            | ScriptCall::RetryChildWorkflow { .. }
            | ScriptCall::StopChildWorkflow { .. }
            | ScriptCall::ListChildChats { .. }
            | ScriptCall::SearchTranscripts(_)
            | ScriptCall::GetSnippet { .. }
            | ScriptCall::CheckScript { .. }
            | ScriptCall::CreateTextSnippet { .. }
            | ScriptCall::CreateScriptSnippet { .. }
            | ScriptCall::UpdateSnippet { .. }
            | ScriptCall::ListPreambles(_)
            | ScriptCall::TicketRead { .. }
            | ScriptCall::TicketWrite { .. }
            | ScriptCall::ListSchedules(_)
            | ScriptCall::GetSchedule(_)
            | ScriptCall::ScheduleHistory(_)
            | ScriptCall::CreateSchedule(_)
            | ScriptCall::UpdateSchedule(_)
            | ScriptCall::EnableSchedule(_)
            | ScriptCall::DisableSchedule(_)
            | ScriptCall::DeleteSchedule(_) => true,
        }
    }

    fn scope_denial(request: &ScriptHostRequest<'_>) -> ScriptResultError {
        let cause = ScriptPolicyError::PermissionDenied(Some(DenialCause::ExecutorLimit));
        let error = policy_error(request.index, function_name(&request.call), cause);
        record_denial(request, &error, cause);
        error
    }

    pub(crate) async fn call(&self, request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        self.call_with_admission(request, &mut None).await
    }

    pub(super) async fn call_with_admission(
        &self,
        request: ScriptHostRequest<'_>,
        admission: &mut Option<AgentChildAdmissionOutcome>,
    ) -> ScriptHostOutcome {
        let result = match messaging::caller_mode_error(&self.scope, &request) {
            Some(error) => Err(error),
            None => match &request.call {
                _ if !self.within_scope(&request) => Err(Self::scope_denial(&request)),
                ScriptCall::SetPreambleData { id, key, value } => {
                    self.change_preamble_data(&request, id, key, Some(value))
                        .await
                }
                ScriptCall::DeletePreambleData { id, key } => {
                    self.change_preamble_data(&request, id, key, None).await
                }
                ScriptCall::WatchTurns(input) | ScriptCall::WatchChildTurns(input) => {
                    self.watch_turns(&request, input).await
                }
                ScriptCall::GetTurn(input) | ScriptCall::GetChildTurn(input) => {
                    self.get_turn(&request, input).await
                }
                ScriptCall::ArchiveChildChat(input) => {
                    self.archive_child_chat(&request, input).await
                }
                ScriptCall::ReplyParent(_)
                | ScriptCall::ResumeChat(_)
                | ScriptCall::ResumeChildChat(_) => self.deliver_message(&request, admission).await,
                ScriptCall::SendMessage(message) => self.send_message(&request, message).await,
                ScriptCall::StartChat(start) | ScriptCall::StartChildChat(start) => {
                    self.start_chat(&request, start, admission).await
                }
                ScriptCall::StartChildWorkflow(_)
                | ScriptCall::GetSavedWorkflow(_)
                | ScriptCall::CreateSavedWorkflow(_)
                | ScriptCall::UpdateSavedWorkflow(_)
                | ScriptCall::DeleteSavedWorkflow(_)
                | ScriptCall::ListSavedWorkflows { .. }
                | ScriptCall::ListChildWorkflows { .. }
                | ScriptCall::GetChildWorkflow { .. }
                | ScriptCall::AnswerChildWorkflow { .. }
                | ScriptCall::RetryChildWorkflow { .. }
                | ScriptCall::StopChildWorkflow { .. } => self.workflow(&request).await,
                ScriptCall::ListChats(list) => self.list_chats(&request, list, None).await,
                ScriptCall::ListChildChats { limit, offset } => {
                    self.list_chats(
                        &request,
                        &garcon_contract::workspace_reads::ListChatsRequest {
                            filter: None,
                            limit: *limit,
                            offset: *offset,
                        },
                        Some(request.invocation.origin.ledger_key.chat_id()),
                    )
                    .await
                }
                ScriptCall::SearchTranscripts(search) => {
                    self.search_transcripts(&request, search).await
                }
                ScriptCall::ReadChat(read) => self.read_chat(&request, read).await,
                ScriptCall::AddRow(input) => self.add_row(&request, input).await,
                ScriptCall::AddChatRow(input) => self.add_chat_row(&request, input).await,
                ScriptCall::ChatStatus(input) => self.chat_status(&request, input).await,
                ScriptCall::ListAgents(input) => self.list_agents(&request, input).await,
                ScriptCall::ListModels(input) => self.list_models(&request, input).await,
                ScriptCall::GetSnippet { .. }
                | ScriptCall::CheckScript { .. }
                | ScriptCall::CreateTextSnippet { .. }
                | ScriptCall::CreateScriptSnippet { .. }
                | ScriptCall::UpdateSnippet { .. } => self.snippet(&request).await,
                ScriptCall::ListPreambles(input) => self.list_preambles(&request, input).await,
                ScriptCall::RenameChat(input) => self.rename_chat(&request, input).await,
                ScriptCall::ArchiveChat(input) => self.archive_chat(&request, input).await,
                ScriptCall::UnarchiveChat(input) => self.unarchive_chat(&request, input).await,
                ScriptCall::PinChat(input) => self.pin_chat(&request, input).await,
                ScriptCall::UnpinChat(input) => self.unpin_chat(&request, input).await,
                ScriptCall::SetChatTags(input) => self.set_chat_tags(&request, input).await,
                ScriptCall::ListSchedules(input) => self.list_schedules(&request, input).await,
                ScriptCall::GetSchedule(input) => self.get_schedule(&request, input).await,
                ScriptCall::ScheduleHistory(input) => self.schedule_history(&request, input).await,
                ScriptCall::CreateSchedule(input) => {
                    self.change_schedule(&request, ScheduleChange::Create(input))
                        .await
                }
                ScriptCall::UpdateSchedule(input) => {
                    self.change_schedule(&request, ScheduleChange::Update(input))
                        .await
                }
                ScriptCall::EnableSchedule(input) => {
                    self.change_schedule(&request, ScheduleChange::Enable(input))
                        .await
                }
                ScriptCall::DisableSchedule(input) => {
                    self.change_schedule(&request, ScheduleChange::Disable(input))
                        .await
                }
                ScriptCall::DeleteSchedule(input) => {
                    self.change_schedule(&request, ScheduleChange::Delete(input))
                        .await
                }
                ScriptCall::ExportChat(input) => self.export_chat(&request, input).await,
                ScriptCall::ExportHandoff(input) => self.export_handoff(&request, input).await,
                ScriptCall::ForkChat(input) => self.fork_chat(&request, input).await,
                ScriptCall::AnswerPermission(input) => {
                    self.answer_request(&request, &input.chat_id, &input.request_id)
                        .await
                }
                ScriptCall::AnswerQuestion(input) => {
                    self.answer_request(&request, &input.chat_id, &input.request_id)
                        .await
                }
                ScriptCall::TicketRead { payload } => self.read_ticket(&request, payload).await,
                ScriptCall::TicketWrite {
                    idempotency_key,
                    payload,
                } => {
                    self.write_ticket(&request, idempotency_key.as_deref(), payload)
                        .await
                }
                ScriptCall::StopChat(target) | ScriptCall::StopChildChat(target) => {
                    self.child_control(&request, &target.chat_id, delegation::ChildControl::Stop)
                        .await
                }
                ScriptCall::DeleteChildChat(target) => {
                    self.child_control(&request, &target.chat_id, delegation::ChildControl::Delete)
                        .await
                }
                _ => return ScriptHostOutcome::disabled(),
            },
        };
        let mut outcome = result.unwrap_or_else(|error| ScriptHostOutcome {
            answer: Err(error),
            effect: None,
            disclosure: None,
            after_result: None,
        });
        if let Err(error) = &mut outcome.answer {
            error.function = Some(function_name(&request.call).into());
            map_read_deadline_error(error, request.budget.deadline());
        }
        self.usage.operation(
            ScriptUsageKind::from_legacy(request.invocation.origin.legacy),
            &request.call,
            outcome
                .effect
                .as_ref()
                .map(ScriptEffect::status)
                .or_else(|| {
                    outcome
                        .answer
                        .is_ok()
                        .then_some(ScriptEffectStatus::Accepted)
                }),
            outcome
                .answer
                .as_ref()
                .err()
                .is_some_and(ScriptUsage::is_denial),
        );
        outcome
    }

    async fn send_message(
        &self,
        request: &ScriptHostRequest<'_>,
        message: &ScriptSendMessage,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let CheckedSend {
            receipts,
            certainty: status,
            disclosure: disclosed,
        } = self.send_checked(request, message).await?;
        let effects: Vec<ScriptMessageEffect> = receipts.into_iter().map(Into::into).collect();
        let successful: Vec<_> = effects
            .iter()
            .filter_map(|effect| {
                let status = match effect.status {
                    ScriptMessageEffectStatus::Delivered => ScriptMessageStatus::Delivered,
                    ScriptMessageEffectStatus::Queued => ScriptMessageStatus::Queued,
                    _ => return None,
                };
                Some(ScriptMessageReceipt {
                    chat_id: effect.chat_id.clone(),
                    status,
                })
            })
            .collect();
        let answer = if status == ScriptEffectStatus::Accepted {
            Ok(ScriptCallResult::SendMessage {
                recipients: successful,
            })
        } else {
            let (code, message) = if status == ScriptEffectStatus::Unknown {
                (
                    "DELIVERY_UNKNOWN",
                    "A recipient may have received the message.",
                )
            } else {
                (
                    "DELIVERY_REFUSED",
                    "One or more recipients did not receive the message.",
                )
            };
            Err(error(request.index, "send_message", code, message))
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(ScriptEffect::SendMessage {
                call_index: request.index,
                status,
                recipients: effects,
            }),
            disclosure: Some(disclosed),
            after_result: None,
        })
    }

    pub(super) async fn send_checked(
        &self,
        request: &ScriptHostRequest<'_>,
        message: &ScriptSendMessage,
    ) -> Result<CheckedSend, ScriptResultError> {
        let origin = &request.invocation.origin;
        let source = to_policy_origin(origin).map_err(|_| refused(request.index))?;
        if message.body.trim().is_empty()
            || message.body.len() > GARCON_MESSAGE_BODY_MAX_BYTES
            || !(1..=MAX_GARCON_MESSAGE_RECIPIENTS).contains(&message.recipients.len())
            || (!origin.legacy && message.recipients.iter().any(|id| id == &source.chat_id))
            || message.recipients.iter().collect::<HashSet<_>>().len() != message.recipients.len()
        {
            return Err(error(
                request.index,
                "send_message",
                "INVALID_ARGUMENT",
                "A message needs a body and distinct recipients other than this chat.",
            ));
        }
        if !self.within_scope(request) {
            return Err(Self::scope_denial(request));
        }
        self.preflight(request, &[ScriptPermissionKey::SendMessage])?;
        let targets = message
            .recipients
            .iter()
            .map(|id| {
                capture_target(&self.scope, id).filter(|target| {
                    supports_delivery(&self.scope, &self.directory, target, origin)
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| refused(request.index))?;
        let from = (!origin.legacy)
            .then(|| {
                MessageSender::capture(&self.scope, &source.chat_id)
                    .ok_or_else(|| refused(request.index))
            })
            .transpose()?;
        let sender_name = if message.hide_sender {
            None
        } else {
            self.scope.settings.chat_name(&source.chat_id)
        };
        let mut operation = message_operation(
            request.invocation.ordinal,
            request.index,
            &source.chat_id,
            sender_name.as_deref(),
            message,
            &targets,
        )
        .map_err(|_| refused(request.index))?;
        let mode = if let Some(sender) = &from {
            self.delivery_approval(request, sender, &targets, &mut operation, &message.body)?
        } else {
            ScriptApprovalMode::Policy
        };
        let sender_current = move |scope: &Scope, targets: &[MessageTarget]| {
            from.as_ref().is_none_or(|sender| {
                MessageSender::capture(scope, &sender.chat_id)
                    .is_some_and(|current| current.permits_send(sender, mode, targets))
            })
        };
        let permit = self
            .authorize_and_save_chat_data(request, &source, &operation, mode)
            .await?;
        if !(request.prior_disclosure)()
            || !sender_current(&self.scope, &targets)
            || !self.scope.is_current(origin)
            || !targets
                .iter()
                .all(|target| capture_target(&self.scope, &target.chat_id).as_ref() == Some(target))
        {
            return Err(refused(request.index));
        }
        let disclosed = self.recheck_approval(request, permit, &operation)?;
        let effect_deadline = request.budget.deadline();
        let check = Rc::new({
            let disclosed = disclosed.clone();
            let scope = self.scope.clone();
            let directory = self.directory.clone();
            let origin = origin.clone();
            let prior = request.prior_disclosure.clone();
            move || {
                Instant::now() < effect_deadline
                    && prior()
                    && disclosed()
                    && scope.is_current(&origin)
                    && sender_current(&scope, &targets)
                    && targets.iter().all(|target| {
                        capture_target(&scope, &target.chat_id).as_ref() == Some(target)
                            && supports_delivery(&scope, &directory, target, &origin)
                    })
            }
        });
        let receipts = self
            .messages
            .send_checked(
                CheckedMessage {
                    origin: CheckedMessageOrigin::Chat {
                        chat_id: &source.chat_id,
                        hide_sender: message.hide_sender,
                    },
                    recipients: &message.recipients,
                    body: &message.body,
                    at: &request.invocation.at,
                },
                request.signal,
                check,
            )
            .await
            .map_err(|_| refused(request.index))?;
        Ok(CheckedSend {
            certainty: message_certainty(&receipts),
            receipts,
            disclosure: disclosed,
        })
    }
}

async fn authorize_with_prior_disclosure(
    prior: &dyn Fn() -> bool,
    authorize: impl Future<Output = Result<ScriptAuthorization, ScriptPolicyError>>,
) -> Result<ScriptAuthorization, ScriptPolicyError> {
    if !prior() {
        return Err(ScriptPolicyError::Stale);
    }
    let result = authorize.await;
    if !prior() {
        return Err(ScriptPolicyError::Stale);
    }
    result
}

fn preflight_policy(
    approvals: &ScriptApprovalBroker,
    source: &ScriptOrigin,
    rules: &[ScriptPermissionKey],
) -> Result<(), ScriptPolicyError> {
    let policy = approvals.snapshot(source)?;
    if source.profile == ScriptTurnProfile::EmitOnly {
        return Err(ScriptPolicyError::PermissionDenied(Some(
            DenialCause::TurnProfile,
        )));
    }
    script_policy_permission(&policy.effective, rules)
        .map(drop)
        .map_err(|cause| ScriptPolicyError::PermissionDenied(Some(cause)))
}

fn message_certainty(receipts: &[InterAgentMessageResult]) -> ScriptEffectStatus {
    use garcon_contract::transcript_notice_details::InterAgentMessageFailureReason;
    let successful = receipts
        .iter()
        .filter(|receipt| {
            matches!(
                receipt,
                InterAgentMessageResult::Delivered { .. } | InterAgentMessageResult::Queued { .. }
            )
        })
        .count();
    if receipts.iter().any(|receipt| {
        matches!(
            receipt,
            InterAgentMessageResult::Failed {
                reason: InterAgentMessageFailureReason::DeliveryUnknown,
                ..
            }
        )
    }) {
        ScriptEffectStatus::Unknown
    } else if successful == receipts.len() {
        ScriptEffectStatus::Accepted
    } else if successful == 0 {
        ScriptEffectStatus::Rejected
    } else {
        ScriptEffectStatus::Partial
    }
}

fn capture_target(scope: &Scope, chat: &ChatId) -> Option<MessageTarget> {
    let entry = scope.chats.get_chat(chat)?;
    let authority = scope.chats.script_policy(chat)?;
    if scope.ownership.has_pending(chat) {
        return None;
    }
    let executor_id = effective_executor_id(entry.executor_id.as_deref());
    Some(MessageTarget {
        chat_id: chat.clone(),
        ledger_key: scope.store.capture_chat_key(chat).ok()?,
        ownership_epoch: entry.agent_ownership_epoch,
        settings_revision: authority.revision,
        worker_instance_id: scope.executors.instance_id(&executor_id).ok()?,
        view_id: scope
            .store
            .existing_current_view(chat)
            .ok()
            .flatten()?
            .view_id
            .to_string(),
        executor_id,
        project: entry.project_path,
        agent_id: entry.agent_id,
        route: garcon_contract::start_selection::ResolvedModelSelection {
            model: entry.model,
            api_provider_id: entry
                .api_provider_id
                .map(NonEmptyTrimmedString::into_string),
            model_endpoint_id: entry
                .model_endpoint_id
                .map(NonEmptyTrimmedString::into_string),
            model_protocol: entry.model_protocol,
        },
        permission_mode: entry.permission_mode,
        thinking_mode: entry.thinking_mode,
    })
}

fn supports_delivery(
    scope: &Scope,
    directory: &garcon_remote_client::directory::AgentDirectory,
    target: &MessageTarget,
    origin: &ScriptInvocationOrigin,
) -> bool {
    directory
        .require(&target.agent_id, Some(&target.executor_id))
        .is_ok_and(|integration| {
            if integration.descriptor.id != target.agent_id {
                return false;
            }
            if !integration
                .literal_execution
                .as_ref()
                .is_some_and(|literal| literal.runs_commands(&target.route.model))
            {
                return true;
            }
            origin.legacy
                && (origin.profile == ScriptTurnProfile::Interactive
                    || scope
                        .chats
                        .get_chat(origin.ledger_key.chat_id())
                        .is_some_and(|chat| {
                            chat.permission_mode
                                == garcon_contract::chat_modes::PermissionMode::BypassPermissions
                        }))
                && garcon_execution::agent_start_selection_service::legacy_command_target(
                    &integration,
                    &target.route,
                    target.permission_mode,
                )
        })
}

fn to_policy_origin(origin: &ScriptInvocationOrigin) -> ExecutorResult<ScriptOrigin> {
    Ok(ScriptOrigin {
        chat_id: ChatId::parse_str(origin.ledger_key.chat_id())?,
        transcript_view_id: origin.view_id.to_string(),
        agent_ownership_epoch: origin.ownership_epoch.clone(),
        executor_id: origin.scope.executor_id.clone(),
        turn_id: origin.run_id.clone(),
        profile: origin.profile,
        legacy: origin.legacy,
    })
}

fn dispatch_deadline_ms(deadline: Instant) -> f64 {
    garcon_base::performance_clock::performance_now_ms()
        + deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            * 1000.0
}

fn digest(value: &impl serde::Serialize) -> ExecutorResult<[u8; 32]> {
    Ok(Sha256::digest(garcon_js::json::to_vec(value)?).into())
}

const RECIPIENT_PREVIEW_BYTES: usize = 8 * 1024;

fn message_operation(
    ordinal: u64,
    index: u32,
    sender: &ChatId,
    sender_name: Option<&str>,
    message: &ScriptSendMessage,
    targets: &[MessageTarget],
) -> ExecutorResult<ScriptOperation> {
    let exact_digest = digest(&(sender, sender_name, message, targets))?;
    Ok(ScriptOperation {
        request_ordinal: ordinal,
        call_index: index,
        rules: vec![ScriptPermissionKey::SendMessage],
        exact_digest,
        session_scope_digest: Some(digest(&("send_message", exact_digest))?),
        presentation: ScriptApprovalPresentation {
            snippet: None,
            workflow: None,
            summary: "Send a message to the listed chats".into(),
            details: targets
                .iter()
                .map(|target| {
                    MessageTarget::recipient_preview(
                        target.summary(),
                        RECIPIENT_PREVIEW_BYTES / targets.len(),
                    )
                })
                .chain(std::iter::once(if message.hide_sender {
                    "Hide the sending chat".into()
                } else {
                    format!("Show the sending chat: {sender}")
                }))
                .chain(std::iter::once(workspace::approval_preview(
                    message.body.clone(),
                )))
                .collect(),
        },
    })
}

fn function_name(call: &ScriptCall) -> &'static str {
    call.function().qualified_name()
}

fn refused(index: u32) -> ScriptResultError {
    error(
        index,
        "send_message",
        "DELIVERY_REFUSED",
        "The recipient or its authority changed before delivery.",
    )
}

fn policy_error(index: u32, function: &str, policy: ScriptPolicyError) -> ScriptResultError {
    let code = match policy {
        ScriptPolicyError::UserDenied => "USER_DENIED",
        _ => "PERMISSION_DENIED",
    };
    error(index, function, code, &policy.to_string())
}

fn record_denial(
    request: &ScriptHostRequest<'_>,
    error: &ScriptResultError,
    policy: ScriptPolicyError,
) {
    if let Some(cause) = policy.denial_cause() {
        *request.denial.borrow_mut() = Some((error.clone(), cause));
    }
}

fn selection_error(
    index: u32,
    function: &str,
    code: &str,
    failure: StartSelectionErrorCode,
    fallback: &'static str,
) -> ScriptResultError {
    use StartSelectionErrorCode as Failure;
    let message = match failure {
        Failure::UnknownAgent => {
            "The requested agent is not available on the selected executor. Choose an available agent_id from list_agents(executor_id=…)."
        }
        Failure::UnknownModel => {
            "The requested model is not available for the selected agent and route. Call list_models(agent_id, executor_id=…) and choose an available model."
        }
        Failure::UnknownProvider | Failure::ProviderNotSupported => {
            "The requested provider is not available for the selected agent and executor. Call list_models(agent_id, executor_id=…) and choose an available provider_id."
        }
        Failure::UnknownEndpoint | Failure::IncompatibleEndpoint => {
            "The requested endpoint is unavailable or incompatible with the selected model. Call list_models(agent_id, executor_id=…) and choose a compatible endpoint_id."
        }
        Failure::UnsupportedReasoningEffort => {
            "The requested reasoning_effort is not supported by the selected agent or model. Choose a supported effort from list_agents(executor_id=…)."
        }
        Failure::UnsupportedPermissionMode => {
            "The requested permission_mode is not supported by the selected agent or is broader than the caller permits. Choose a supported mode no broader than the caller's."
        }
        Failure::AmbiguousProvider => {
            "The provider selection is ambiguous. Specify provider_id and endpoint_id."
        }
        Failure::AmbiguousModel => {
            "The model selection is ambiguous. Specify provider_id or endpoint_id."
        }
        Failure::InvalidCatalog | Failure::PermissionOverrideRequired => fallback,
    };
    error(index, function, code, message)
}

const DEADLINE_EXCEEDED: (&str, &str) = (
    "DEADLINE_EXCEEDED",
    "The script operation exceeded its deadline.",
);

pub(super) fn map_read_deadline_error(error: &mut ScriptResultError, deadline: Instant) {
    if error.code == "WORKSPACE_READ_REFUSED" && Instant::now() >= deadline {
        error.code = DEADLINE_EXCEEDED.0.into();
        error.message = DEADLINE_EXCEEDED.1.into();
    }
}

pub(super) fn error(index: u32, function: &str, code: &str, message: &str) -> ScriptResultError {
    ScriptResultError {
        phase: ScriptErrorPhase::Host,
        code: code.into(),
        message: message.into(),
        line: None,
        call_index: Some(index),
        function: Some(function.into()),
    }
}

#[cfg(test)]
mod tests;
