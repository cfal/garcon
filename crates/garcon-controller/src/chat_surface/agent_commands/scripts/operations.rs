use std::rc::Rc;

use garcon_chats::{
    agent_command_composition::InterAgentMessageComposition,
    inter_agent_message_controller::{CheckedMessage, CheckedMessageOrigin},
    script_invocations::{
        ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest, ScriptInvocationOrigin,
    },
};
use garcon_contract::{
    chat_id::ChatId,
    executors::effective_executor_id,
    script::{
        ScriptCall, ScriptCallResult, ScriptMessageReceipt, ScriptMessageStatus, ScriptSendMessage,
    },
    script_permissions::{ScriptApprovalPresentation, ScriptPermissionKey},
    script_result::{
        ScriptEffect, ScriptEffectStatus, ScriptErrorPhase, ScriptMessageEffect,
        ScriptMessageEffectStatus, ScriptResultError,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::store::LedgerKey;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::script_permissions::broker::{
    ScriptApprovalBroker, ScriptOperation, ScriptOrigin, ScriptPolicyError,
};

use super::Scope;

pub(super) struct Operations {
    pub scope: Rc<Scope>,
    pub approvals: Rc<ScriptApprovalBroker>,
    pub messages: Rc<InterAgentMessageComposition>,
    pub starts: Rc<garcon_execution::start_commands::DelegatedStartCommands>,
    pub selection: Rc<garcon_execution::agent_start_selection_service::AgentStartSelectionService>,
    pub ids: Rc<garcon_chats::chat_id_allocator::ChatIdAllocator>,
    pub chat_lock: Rc<garcon_base::keyed_lock::KeyedLock>,
    pub directory: Rc<garcon_remote_client::directory::AgentDirectory>,
    pub children: Rc<super::children::ChildReplies>,
    pub sessions: Rc<garcon_execution::session_commands::SessionCommands>,
    pub coordinator: Rc<garcon_execution::chat_execution_coordinator::ChatExecutionCoordinator>,
}

mod delegation;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct MessageTarget {
    chat_id: ChatId,
    #[serde(skip)]
    ledger_key: LedgerKey,
    ownership_epoch: String,
    executor_id: String,
    worker_instance_id: String,
    view_id: String,
    project: String,
    agent_id: String,
    route: garcon_contract::start_selection::ResolvedModelSelection,
    permission_mode: garcon_contract::chat_modes::PermissionMode,
}

impl Operations {
    pub async fn call(&self, request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        let result = match &request.call {
            ScriptCall::SendMessage(message) => self.send_message(&request, message).await,
            ScriptCall::StartAgent(start) => self.start_agent(&request, start).await,
            ScriptCall::ResumeAgent(resume) => {
                self.child_control(
                    &request,
                    &resume.chat_id,
                    delegation::ChildControl::Resume(resume),
                )
                .await
            }
            ScriptCall::StopAgent(stop) => {
                self.child_control(
                    &request,
                    &stop.chat_id,
                    delegation::ChildControl::Stop(stop),
                )
                .await
            }
            _ => return ScriptHostOutcome::disabled(),
        };
        result.unwrap_or_else(|error| ScriptHostOutcome {
            answer: Err(error),
            effect: None,
            disclosure: None,
            after_result: None,
        })
    }

    async fn send_message(
        &self,
        request: &ScriptHostRequest<'_>,
        message: &ScriptSendMessage,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let origin = &request.invocation.origin;
        let source = to_policy_origin(origin).map_err(|_| refused(request.index))?;
        let targets = message
            .recipients
            .iter()
            .map(|id| capture_target(&self.scope, id))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| refused(request.index))?;
        if targets.is_empty()
            || targets
                .iter()
                .any(|target| target.chat_id == source.chat_id)
        {
            return Err(refused(request.index));
        }
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules: vec![ScriptPermissionKey::SendMessage],
            exact_digest: digest(&(message, &targets)).map_err(|_| refused(request.index))?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: "Send a message to the listed chats".into(),
                details: targets
                    .iter()
                    .map(|target| format!("{} on {}", target.chat_id, target.executor_id))
                    .chain(std::iter::once(message.body.clone()))
                    .collect(),
            },
        };
        let policy = self
            .approvals
            .snapshot(&source)
            .map_err(|error| policy_error(request.index, error))?;
        let approval_started = Instant::now();
        let permit = self
            .approvals
            .authorize(
                &policy,
                operation.clone(),
                request.approval_deadline,
                request.signal,
            )
            .await
            .map_err(|error| policy_error(request.index, error))?;
        if !self.scope.is_current(origin)
            || !targets
                .iter()
                .all(|target| capture_target(&self.scope, &target.chat_id).as_ref() == Some(target))
        {
            return Err(refused(request.index));
        }
        let disclosure = Rc::new(
            self.approvals
                .recheck(permit, &operation)
                .map_err(|error| policy_error(request.index, error))?,
        );
        let disclosed: ScriptDisclosureGuard = Rc::new({
            let approvals = self.approvals.clone();
            move || approvals.recheck_disclosure(&disclosure).is_ok()
        });
        let effect_deadline = request.deadline + approval_started.elapsed();
        let check = Rc::new({
            let disclosed = disclosed.clone();
            let scope = self.scope.clone();
            let origin = origin.clone();
            move || {
                Instant::now() < effect_deadline
                    && disclosed()
                    && scope.is_current(&origin)
                    && targets.iter().all(|target| {
                        capture_target(&scope, &target.chat_id).as_ref() == Some(target)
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
        let status = if effects
            .iter()
            .any(|effect| effect.status == ScriptMessageEffectStatus::Unknown)
        {
            ScriptEffectStatus::Unknown
        } else if successful.len() == effects.len() {
            ScriptEffectStatus::Accepted
        } else if successful.is_empty() {
            ScriptEffectStatus::Rejected
        } else {
            ScriptEffectStatus::Partial
        };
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
            Err(error(request.index, code, message))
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
}

fn capture_target(scope: &Scope, chat: &ChatId) -> Option<MessageTarget> {
    let entry = scope.chats.get_chat(chat)?;
    if scope.ownership.has_pending(chat) {
        return None;
    }
    let executor_id = effective_executor_id(entry.executor_id.as_deref());
    Some(MessageTarget {
        chat_id: chat.clone(),
        ledger_key: scope.store.capture_chat_key(chat).ok()?,
        ownership_epoch: entry.agent_ownership_epoch,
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
            api_provider_id: entry.api_provider_id,
            model_endpoint_id: entry.model_endpoint_id,
            model_protocol: entry.model_protocol,
        },
        permission_mode: entry.permission_mode,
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
    })
}

fn digest(value: &impl serde::Serialize) -> ExecutorResult<[u8; 32]> {
    Ok(Sha256::digest(garcon_js::json::to_vec(value)?).into())
}

fn refused(index: u32) -> ScriptResultError {
    error(
        index,
        "DELIVERY_REFUSED",
        "The recipient or its authority changed before delivery.",
    )
}

fn policy_error(index: u32, policy: ScriptPolicyError) -> ScriptResultError {
    let code = match policy {
        ScriptPolicyError::UserDenied => "USER_DENIED",
        ScriptPolicyError::ApprovalExpired => "APPROVAL_EXPIRED",
        _ => "PERMISSION_DENIED",
    };
    error(index, code, &policy.to_string())
}

fn error(index: u32, code: &str, message: &str) -> ScriptResultError {
    ScriptResultError {
        phase: ScriptErrorPhase::Host,
        code: code.into(),
        message: message.into(),
        line: None,
        call_index: Some(index),
        function: Some("send_message".into()),
    }
}
