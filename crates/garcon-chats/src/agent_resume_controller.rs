//! Ports `legacy/server/controller/chats/agent-resume-controller.ts`.

use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::interactive_deadline::interactive_deadline;
use garcon_contract::{
    error_codes::ErrorCode,
    garcon_agent_result::{
        AgentChildAdmissionOutcome, AgentChildOutcome, AgentChildOutcomeNoticeDetail,
        AgentChildRejectionReason, AgentPreambleRejectionReason, ChildResultBase,
    },
    garcon_command_results::{AgentCommandCorrelation, AgentCommandOutcomeNoticeDetail},
    garcon_resume_agent::GarconResumeAgentCommand,
};
use garcon_ledger::contracts::TranscriptViewId;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_child_turn_replies::{AgentChildTurnReplies, ChildAdmission, ChildTurnTerminals},
    agent_command_replies::{AgentCommandContext, AgentCommandSource, ReplySource},
    agent_delegation::is_direct_delegated_child,
    store::ChatRegistry,
};

pub struct AgentResumeRequest<'a> {
    pub source_chat_id: &'a str,
    pub source_view_id: &'a TranscriptViewId,
    pub chat_id: &'a str,
    pub command: &'a str,
    pub client_request_id: String,
    pub client_message_id: String,
}

pub enum AgentResumeFailureKind {
    Preparation,
    Preamble(AgentPreambleRejectionReason),
    DomainOrValidation(ErrorCode),
    Unknown,
}

pub struct AgentResumeFailure {
    pub kind: AgentResumeFailureKind,
    pub cause: Box<dyn Error>,
}

#[async_trait(?Send)]
pub trait AgentResumeCommands {
    /// The source and target chat mutation locks are held by the caller.
    async fn submit_agent_command_resume_locked(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
    ) -> Result<String, AgentResumeFailure>;
}

pub struct AgentResumeController {
    context: AgentCommandContext,
    replies: AgentChildTurnReplies,
    registry: Rc<ChatRegistry>,
    commands: Rc<dyn AgentResumeCommands>,
    new_id: Rc<dyn Fn() -> String>,
}

impl AgentResumeController {
    pub fn new(
        context: AgentCommandContext,
        registry: Rc<ChatRegistry>,
        commands: Rc<dyn AgentResumeCommands>,
        turns: Rc<dyn ChildTurnTerminals>,
        new_id: Rc<dyn Fn() -> String>,
    ) -> Self {
        Self {
            replies: AgentChildTurnReplies::new(context.clone(), turns),
            context,
            registry,
            commands,
            new_id,
        }
    }

    pub fn request(&self, source: AgentCommandSource, command: GarconResumeAgentCommand) {
        let address = ReplySource::Request(source.clone());
        let (replies, context, registry, commands, new_id) = (
            self.replies.replies().clone(),
            self.context.clone(),
            self.registry.clone(),
            self.commands.clone(),
            self.new_id.clone(),
        );
        self.replies
            .launch_child(source.clone(), move |signal| async move {
                if signal.is_cancelled() {
                    return Ok(None);
                }
                let target = command.chat_id.as_str();
                let delegated = || {
                    let chat = registry.get_chat(target);
                    is_direct_delegated_child(
                        &source.chat_id,
                        target,
                        chat.as_ref()
                            .and_then(|chat| chat.parent_chat_id.as_ref())
                            .map(|id| id.as_str()),
                    )
                };
                let locks_target = delegated();
                let source_key = format!("chat:{}", source.chat_id);
                let target_key = format!("chat:{target}");
                let mut keys = vec![source_key.as_str()];
                if locks_target {
                    keys.push(&target_key);
                }
                let deadline = interactive_deadline();
                context
                    .replies
                    .chat_mutation_lock
                    .run_exclusive_many(&keys, || async {
                        if !replies.current(&address, &signal)? {
                            return Ok(None);
                        }
                        let (outcome, turn_id) = if !(context.is_enabled)() {
                            (rejected(AgentChildRejectionReason::Disabled, None), None)
                        } else if !locks_target || !delegated() {
                            (
                                rejected(AgentChildRejectionReason::NotDelegated, None),
                                None,
                            )
                        } else {
                            match commands
                                .submit_agent_command_resume_locked(
                                    AgentResumeRequest {
                                        source_chat_id: &source.chat_id,
                                        source_view_id: &source.view_id,
                                        chat_id: target,
                                        command: &command.prompt,
                                        client_request_id: new_id(),
                                        client_message_id: new_id(),
                                    },
                                    &signal,
                                    deadline,
                                )
                                .await
                            {
                                Ok(turn_id) => (
                                    AgentChildAdmissionOutcome::Accepted {
                                        chat_id: target.to_owned(),
                                    },
                                    Some(turn_id),
                                ),
                                Err(error) => {
                                    let chat_id = delegated().then(|| target.to_owned());
                                    let outcome = match (&error.kind, &chat_id) {
                                        (
                                            AgentResumeFailureKind::Preamble(reason),
                                            Some(chat_id),
                                        ) => AgentChildAdmissionOutcome::PreambleRejected {
                                            chat_id: chat_id.clone(),
                                            reason: *reason,
                                        },
                                        _ => match resume_rejection_reason(&error.kind) {
                                            Some(reason) => rejected(reason, chat_id),
                                            None => AgentChildAdmissionOutcome::OutcomeUnknown {
                                                chat_id,
                                            },
                                        },
                                    };
                                    replies.report(
                                        &address,
                                        "admission",
                                        error.cause.as_ref(),
                                        None,
                                    );
                                    (outcome, None)
                                }
                            }
                        };
                        let Some(_pin) = replies.pin_current(&address, &signal).await? else {
                            return Ok(None);
                        };
                        let detail =
                            AgentChildOutcomeNoticeDetail::AgentResumeOutcome(ChildResultBase {
                                request: command.request,
                                correlation: AgentCommandCorrelation {
                                    request_view_id: source.view_id.as_str().to_owned(),
                                    request_ordinal: source.request_ordinal,
                                },
                                outcome: AgentChildOutcome::Admission(outcome),
                            });
                        let recorded = replies
                            .record(
                                &source,
                                AgentCommandOutcomeNoticeDetail::Child(detail.clone()),
                            )
                            .is_some();
                        Ok(Some(ChildAdmission {
                            detail,
                            turn_id,
                            recorded,
                            start: None,
                        }))
                    })
                    .await
            });
    }

    pub fn discard_source(&self, chat_id: &str) {
        self.replies.replies().discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.replies.replies().shutdown();
    }
}

fn rejected(
    reason: AgentChildRejectionReason,
    chat_id: Option<String>,
) -> AgentChildAdmissionOutcome {
    AgentChildAdmissionOutcome::Rejected { reason, chat_id }
}

fn resume_rejection_reason(kind: &AgentResumeFailureKind) -> Option<AgentChildRejectionReason> {
    use AgentChildRejectionReason::*;
    let code = match kind {
        AgentResumeFailureKind::Preparation => return Some(TargetUnavailable),
        AgentResumeFailureKind::DomainOrValidation(code) => code.as_str(),
        _ => return None,
    };
    match code {
        "AGENT_RESUME_NOT_DELEGATED" => Some(NotDelegated),
        "SESSION_BUSY" => Some(Busy),
        "SESSION_NOT_FOUND" | "CHAT_DELETED" => Some(TargetUnavailable),
        "STALE_TRANSCRIPT_VIEW" => Some(SourceUnavailable),
        "PROJECT_UNAVAILABLE" | "PROJECT_PATH_NOT_FOUND" | "PROJECT_PATH_OUTSIDE_BASE" => {
            Some(ProjectUnavailable)
        }
        "UNSUPPORTED_AGENT" => Some(UnsupportedAgent),
        "INCOMPLETE_EXECUTION_CONFIG" | "VALIDATION_FAILED" => Some(InvalidConfiguration),
        _ => None,
    }
}
