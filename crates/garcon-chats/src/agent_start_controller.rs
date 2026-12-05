//! Ports `legacy/server/controller/chats/agent-start-controller.ts`.

use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::interactive_deadline::interactive_deadline;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::effective_executor_id,
    garcon_agent_result::{
        AgentChildAdmissionOutcome, AgentChildOutcome, AgentChildOutcomeNoticeDetail,
        AgentChildRejectionReason, AgentPreambleRejectionReason, ChildResultBase,
    },
    garcon_command_results::{AgentCommandCorrelation, AgentCommandOutcomeNoticeDetail},
    garcon_start_agent::GarconStartAgentCommand,
    model_catalog::ModelCatalogResponse,
    settings::RemoteExecutionDefaults,
    start_selection::{ResolvedStartSelection, StartSelectionError, StartSelectionErrorCode},
};
use garcon_ledger::{contracts::TranscriptViewId, sqlite_operations::LedgerResult};
use tokio_util::sync::CancellationToken;

use crate::{
    agent_child_turn_replies::{AgentChildTurnReplies, ChildAdmission, ChildTurnTerminals},
    agent_command_replies::{AgentCommandContext, AgentCommandSource, ReplySource},
    chat_id_allocator::ChatIdAllocator,
    registry_contracts::ChatRegistryEntry,
    store::ChatRegistry,
};

const MAX_CATALOG_DISCOVERIES: usize = 3;

#[async_trait(?Send)]
pub trait AgentStartSelection {
    async fn catalog(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> LedgerResult<ModelCatalogResponse>;
    fn resolve(
        &self,
        catalog: &ModelCatalogResponse,
        command: &GarconStartAgentCommand,
        defaults: &RemoteExecutionDefaults,
        parent: &ChatRegistryEntry,
    ) -> Result<ResolvedStartSelection, StartSelectionError>;
}

pub struct AgentStartRequest<'a> {
    pub selection: ResolvedStartSelection,
    pub agent_id: &'a str,
    pub executor_id: &'a str,
    pub chat_id: &'a str,
    pub parent_chat_id: &'a str,
    pub source_view_id: &'a TranscriptViewId,
    pub client_request_id: String,
    pub client_message_id: String,
    pub command: &'a str,
    pub project_path: &'a str,
    pub title: Option<&'a str>,
    pub transcript_snapshot: Option<AgentStartSnapshot<'a>>,
}

pub struct AgentStartSnapshot<'a> {
    pub source_chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub ordinal: u64,
}

pub struct AcceptedAgentStart {
    pub turn_id: String,
    pub start: Box<dyn FnOnce()>,
}

pub enum AgentStartRejection {
    ProjectUnavailable,
    Selection(StartSelectionErrorCode),
    DomainOrValidation(ErrorCode),
    Other,
}

pub enum AgentStartFailureKind {
    Compensated(AgentStartRejection),
    Preamble(AgentPreambleRejectionReason),
    AggregateOrRenamed,
    Rejected(AgentStartRejection),
}

pub struct AgentStartFailure {
    pub kind: AgentStartFailureKind,
    pub cause: Box<dyn Error>,
}

#[async_trait(?Send)]
pub trait AgentStartCommands {
    /// The parent and allocated child mutation locks are held by the caller.
    async fn submit_agent_command_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure>;
}

pub struct AgentStartControllerOptions {
    pub context: AgentCommandContext,
    pub registry: Rc<ChatRegistry>,
    pub selection: Rc<dyn AgentStartSelection>,
    pub execution_defaults: Rc<dyn Fn() -> RemoteExecutionDefaults>,
    pub commands: Rc<dyn AgentStartCommands>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub turns: Rc<dyn ChildTurnTerminals>,
    pub new_id: Rc<dyn Fn() -> String>,
}

pub struct AgentStartController {
    options: Rc<AgentStartControllerOptions>,
    replies: AgentChildTurnReplies,
}

impl AgentStartController {
    pub fn new(options: AgentStartControllerOptions) -> Self {
        let replies = AgentChildTurnReplies::new(options.context.clone(), options.turns.clone());
        Self {
            options: Rc::new(options),
            replies,
        }
    }

    pub fn request(&self, source: AgentCommandSource, command: GarconStartAgentCommand) {
        let options = self.options.clone();
        let replies = self.replies.replies().clone();
        let address = ReplySource::Request(source.clone());
        self.replies
            .launch_child(source.clone(), move |signal| async move {
                if !replies.current(&address, &signal)? {
                    return Ok(None);
                }
                let source_key = format!("chat:{}", source.chat_id);
                let allocated = match options
                    .chat_ids
                    .allocate(|id| options.registry.has_chat(id))
                {
                    Ok(id) => id,
                    Err(error) => {
                        return options
                            .context
                            .replies
                            .chat_mutation_lock
                            .run_exclusive(
                                &source_key,
                                || async {
                                    let Some(_pin) = replies.pin_current(&address, &signal).await?
                                    else {
                                        return Ok(None);
                                    };
                                    let reason = if (options.context.is_enabled)() {
                                        AgentChildRejectionReason::ActionFailed
                                    } else {
                                        AgentChildRejectionReason::Disabled
                                    };
                                    let detail = start_detail(&source, &command, rejected(reason));
                                    replies.report(
                                        &address,
                                        "allocation",
                                        &error,
                                        Some(&AgentCommandOutcomeNoticeDetail::Child(
                                            detail.clone(),
                                        )),
                                    );
                                    let recorded = replies
                                        .record(
                                            &source,
                                            AgentCommandOutcomeNoticeDetail::Child(detail.clone()),
                                        )
                                        .is_some();
                                    Ok(Some(ChildAdmission {
                                        detail,
                                        turn_id: None,
                                        recorded,
                                        start: None,
                                    }))
                                },
                                None,
                            )
                            .await?;
                    }
                };
                let child_key = format!("chat:{allocated}");
                for discovery_attempt in 1..=MAX_CATALOG_DISCOVERIES {
                    if !replies.current(&address, &signal)? {
                        return Ok(None);
                    }
                    let Some(parent) = options.registry.get_chat(&source.chat_id) else {
                        return Ok(None);
                    };
                    let (agent_id, executor_id) = target(&command, &parent);
                    let catalog = options.selection.catalog(agent_id, &executor_id).await;
                    let deadline = interactive_deadline();
                    let result = options
                        .context
                        .replies
                        .chat_mutation_lock
                        .run_exclusive_many(&[&source_key, &child_key], || async {
                            if !replies.current(&address, &signal)? {
                                return Ok(Discovery::Done(None));
                            }
                            let Some(parent) = options.registry.get_chat(&source.chat_id) else {
                                return Ok(Discovery::Done(None));
                            };
                            let mut accepted = None;
                            let outcome = if !(options.context.is_enabled)() {
                                rejected(AgentChildRejectionReason::Disabled)
                            } else if (agent_id, executor_id.clone()) != target(&command, &parent) {
                                if discovery_attempt < MAX_CATALOG_DISCOVERIES {
                                    return Ok(Discovery::Retry);
                                }
                                rejected(AgentChildRejectionReason::ActionFailed)
                            } else {
                                match catalog {
                                    Err(error) => {
                                        replies.report(&address, "selection", error.as_ref(), None);
                                        rejected(AgentChildRejectionReason::ActionFailed)
                                    }
                                    Ok(catalog) => {
                                        let selection = options.selection.resolve(
                                            &catalog,
                                            &command,
                                            &(options.execution_defaults)(),
                                            &parent,
                                        );
                                        match selection {
                                            Ok(selection) => match options
                                                .commands
                                                .submit_agent_command_start_locked(
                                                    AgentStartRequest {
                                                        selection,
                                                        agent_id,
                                                        executor_id: &executor_id,
                                                        chat_id: allocated.as_str(),
                                                        parent_chat_id: &source.chat_id,
                                                        source_view_id: &source.view_id,
                                                        client_request_id: (options.new_id)(),
                                                        client_message_id: (options.new_id)(),
                                                        command: &command.prompt,
                                                        project_path: &parent.project_path,
                                                        title: command.title.as_deref(),
                                                        transcript_snapshot: command
                                                            .fork
                                                            .then_some(AgentStartSnapshot {
                                                                source_chat_id: &source.chat_id,
                                                                view_id: &source.view_id,
                                                                ordinal: source.request_ordinal,
                                                            }),
                                                    },
                                                    &signal,
                                                    deadline,
                                                )
                                                .await
                                            {
                                                Ok(start) => {
                                                    accepted = Some(start);
                                                    AgentChildAdmissionOutcome::Accepted {
                                                        chat_id: allocated.to_string(),
                                                    }
                                                }
                                                Err(error) => {
                                                    let outcome = admission_failure_outcome(
                                                        &error.kind,
                                                        allocated.as_str(),
                                                        options
                                                            .registry
                                                            .has_chat(allocated.as_str()),
                                                    );
                                                    report_admission(
                                                        &replies,
                                                        &address,
                                                        &source,
                                                        &command,
                                                        &outcome,
                                                        error.cause.as_ref(),
                                                    );
                                                    outcome
                                                }
                                            },
                                            Err(error) => {
                                                let outcome =
                                                    rejected(selection_failure_reason(error.code));
                                                report_admission(
                                                    &replies, &address, &source, &command,
                                                    &outcome, &error,
                                                );
                                                outcome
                                            }
                                        }
                                    }
                                }
                            };
                            let detail = start_detail(&source, &command, outcome);
                            let notice = AgentCommandOutcomeNoticeDetail::Child(detail.clone());
                            let recorded = match replies.pin_current(&address, &signal).await {
                                Ok(Some(_pin)) => replies.record(&source, notice).is_some(),
                                Ok(None) if accepted.is_some() => false,
                                Ok(None) => return Ok(Discovery::Done(None)),
                                Err(error) if accepted.is_some() => {
                                    replies.report(
                                        &address,
                                        "acknowledgment",
                                        error.as_ref(),
                                        Some(&notice),
                                    );
                                    false
                                }
                                Err(error) => return Err(error),
                            };
                            let (turn_id, start) = match accepted {
                                Some(accepted) => (Some(accepted.turn_id), Some(accepted.start)),
                                None => (None, None),
                            };
                            Ok(Discovery::Done(Some(ChildAdmission {
                                detail,
                                turn_id,
                                recorded,
                                start,
                            })))
                        })
                        .await?;
                    if let Discovery::Done(admission) = result {
                        return Ok(admission);
                    }
                }
                Ok(None)
            });
    }

    pub fn discard_source(&self, chat_id: &str) {
        self.replies.replies().discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.replies.replies().shutdown();
    }
}

enum Discovery {
    Retry,
    Done(Option<ChildAdmission>),
}

fn target<'a>(
    command: &'a GarconStartAgentCommand,
    parent: &'a ChatRegistryEntry,
) -> (&'a str, String) {
    (
        command.agent_id.as_deref().unwrap_or(&parent.agent_id),
        effective_executor_id(
            command
                .executor_id
                .as_deref()
                .or(parent.executor_id.as_deref()),
        ),
    )
}

fn start_detail(
    source: &AgentCommandSource,
    command: &GarconStartAgentCommand,
    outcome: AgentChildAdmissionOutcome,
) -> AgentChildOutcomeNoticeDetail {
    AgentChildOutcomeNoticeDetail::AgentStartOutcome(ChildResultBase {
        request: command.request.clone(),
        correlation: AgentCommandCorrelation {
            request_view_id: source.view_id.as_str().to_owned(),
            request_ordinal: source.request_ordinal,
        },
        outcome: AgentChildOutcome::Admission(outcome),
    })
}

fn report_admission(
    replies: &crate::agent_command_replies::AgentCommandReplies,
    address: &ReplySource,
    source: &AgentCommandSource,
    command: &GarconStartAgentCommand,
    outcome: &AgentChildAdmissionOutcome,
    error: &(dyn Error + 'static),
) {
    replies.report(
        address,
        "admission",
        error,
        Some(&AgentCommandOutcomeNoticeDetail::Child(start_detail(
            source,
            command,
            outcome.clone(),
        ))),
    );
}

fn rejected(reason: AgentChildRejectionReason) -> AgentChildAdmissionOutcome {
    AgentChildAdmissionOutcome::Rejected {
        reason,
        chat_id: None,
    }
}

fn admission_failure_outcome(
    kind: &AgentStartFailureKind,
    chat_id: &str,
    child_exists: bool,
) -> AgentChildAdmissionOutcome {
    match kind {
        AgentStartFailureKind::Compensated(reason) => rejected(start_failure_reason(reason)),
        AgentStartFailureKind::Preamble(reason) if child_exists => {
            AgentChildAdmissionOutcome::PreambleRejected {
                chat_id: chat_id.to_owned(),
                reason: *reason,
            }
        }
        _ if child_exists || matches!(kind, AgentStartFailureKind::AggregateOrRenamed) => {
            AgentChildAdmissionOutcome::OutcomeUnknown {
                chat_id: Some(chat_id.to_owned()),
            }
        }
        AgentStartFailureKind::Rejected(reason) => rejected(start_failure_reason(reason)),
        _ => rejected(AgentChildRejectionReason::ActionFailed),
    }
}

fn selection_failure_reason(code: StartSelectionErrorCode) -> AgentChildRejectionReason {
    use AgentChildRejectionReason as Reason;
    match code {
        StartSelectionErrorCode::UnknownAgent => Reason::UnsupportedAgent,
        StartSelectionErrorCode::UnknownProvider
        | StartSelectionErrorCode::ProviderNotSupported => Reason::UnknownProvider,
        StartSelectionErrorCode::AmbiguousProvider => Reason::AmbiguousProvider,
        StartSelectionErrorCode::AmbiguousModel => Reason::AmbiguousModel,
        StartSelectionErrorCode::UnknownModel => Reason::UnknownModel,
        StartSelectionErrorCode::UnsupportedPermissionMode => Reason::UnsupportedPermissionMode,
        StartSelectionErrorCode::UnsupportedReasoningEffort => Reason::UnsupportedReasoningEffort,
        _ => Reason::ActionFailed,
    }
}

fn start_failure_reason(reason: &AgentStartRejection) -> AgentChildRejectionReason {
    use AgentChildRejectionReason as Reason;
    match reason {
        AgentStartRejection::ProjectUnavailable => Reason::ProjectUnavailable,
        AgentStartRejection::Selection(code) => selection_failure_reason(*code),
        AgentStartRejection::DomainOrValidation(code) => match code.as_str() {
            "UNSUPPORTED_AGENT" => Reason::UnsupportedAgent,
            "PROJECT_UNAVAILABLE" | "PROJECT_PATH_NOT_FOUND" | "PROJECT_PATH_OUTSIDE_BASE" => {
                Reason::ProjectUnavailable
            }
            "SESSION_NOT_FOUND" => Reason::SourceUnavailable,
            _ => Reason::ActionFailed,
        },
        AgentStartRejection::Other => Reason::ActionFailed,
    }
}
