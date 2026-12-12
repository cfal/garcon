use garcon_contract::{
    chat_id::ChatId,
    chat_id_discovery::{
        CHAT_ID_DISCOVERY_NOTICE_TITLE, chat_id_disclosure_content,
        chat_id_disclosure_notice_content,
    },
    error_codes::ErrorCode,
    garcon_agent_request::GarconAgentRequestOptions,
    garcon_agent_result::{
        AgentChildAdmissionOutcome, AgentChildOutcome, AgentChildOutcomeNoticeDetail,
        AgentChildRejectionReason, ChildResultBase,
    },
    garcon_command_results::{
        AgentCommandCorrelation, AgentCommandOutcomeNoticeDetail, AgentScheduleFailureReason,
        AgentScheduleOutcome, AgentScheduleOutcomeNoticeDetail, agent_command_outcome_content,
        agent_command_outcome_title, garcon_command_result_content,
    },
    garcon_commands::INTER_AGENT_MESSAGE_NOTICE_TITLE,
    garcon_ticket_command::GarconTicketCommand,
    garcon_ticket_result::{
        garcon_ticket_result_content, parse_ticket_command_outcome, parse_ticket_error_code,
        ticket_command_outcome,
    },
    script::{
        ScriptCall, ScriptCallResult, ScriptResumeAgent, ScriptSchedule, ScriptSendMessage,
        ScriptStartAgent, ScriptStopAgent,
    },
    script_result::{ScriptChildKind, ScriptChildResult, ScriptEffect, ScriptEffectStatus},
    ticket_command_notice::ticket_command_notice_text,
    transcript_notice_details::{
        InterAgentMessageFailureReason, InterAgentMessageResult, TranscriptNoticeDetail,
    },
};
use garcon_ledger::garcon_command_publication::AgentCommandSource;

use super::*;

impl Ports {
    pub(super) async fn deliver_legacy(
        &self,
        invocation: &ScriptInvocation,
        command: GarconEdgeCommand,
        budget: &ScriptBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let (call, kind, legacy_child) = match command {
            GarconEdgeCommand::GetChatId => {
                let allowed = self
                    .scope
                    .allows(&invocation.origin, ScriptPermissionKey::ChatId);
                self.operations.usage.operation(
                    ScriptUsageKind::Legacy,
                    &ScriptCall::ChatId,
                    allowed.then_some(ScriptEffectStatus::Accepted),
                    !allowed,
                );
                if allowed {
                    let id = ChatId::parse_str(invocation.origin.ledger_key.chat_id())?;
                    self.legacy_reply(
                        invocation,
                        signal,
                        None,
                        (
                            CHAT_ID_DISCOVERY_NOTICE_TITLE,
                            chat_id_disclosure_notice_content(&id),
                            TranscriptNoticeDetail::ChatIdDisclosure,
                            chat_id_disclosure_content(&id),
                        ),
                    )
                    .await?;
                }
                return Ok(());
            }
            GarconEdgeCommand::SendMessage {
                recipients,
                hide_sender,
                body,
            } => {
                let message = ScriptSendMessage {
                    recipients,
                    hide_sender,
                    body,
                };
                let request = ScriptHostRequest {
                    invocation,
                    call: ScriptCall::SendMessage(message.clone()),
                    index: 0,
                    budget,
                    signal,
                    legacy_child: None,
                };
                let (results, disclosure) =
                    match self.operations.send_checked(&request, &message).await {
                        Ok(sent) => {
                            self.operations.usage.operation(
                                ScriptUsageKind::Legacy,
                                &request.call,
                                Some(sent.certainty),
                                false,
                            );
                            (sent.receipts, Some(sent.disclosure))
                        }
                        Err(error) => {
                            self.operations.usage.operation(
                                ScriptUsageKind::Legacy,
                                &request.call,
                                None,
                                ScriptUsage::is_denial(&error),
                            );
                            (
                                message
                                    .recipients
                                    .iter()
                                    .cloned()
                                    .map(|chat_id| InterAgentMessageResult::Failed {
                                        chat_id,
                                        reason: InterAgentMessageFailureReason::Disabled,
                                    })
                                    .collect(),
                                None,
                            )
                        }
                    };
                self.legacy_reply(
                    invocation,
                    signal,
                    disclosure,
                    (
                        INTER_AGENT_MESSAGE_NOTICE_TITLE,
                        message.body,
                        TranscriptNoticeDetail::InterAgentMessageOutcome { results },
                        String::new(),
                    ),
                )
                .await?;
                return Ok(());
            }
            GarconEdgeCommand::StartAgent(command) => (
                ScriptCall::StartAgent(Box::new(ScriptStartAgent {
                    prompt: command.prompt,
                    title: command.title,
                    fork: command.fork,
                    agent_id: command.agent_id,
                    executor_id: command.executor_id,
                    provider_id: command.provider_id,
                    model: command.model,
                    reasoning_effort: command.reasoning_effort,
                    permission_mode: None,
                    script_permissions: None,
                    notify: !command.request.asynchronous,
                    reference: Some(command.request.reference.clone()),
                })),
                Some(ScriptChildKind::StartAgent),
                Some(command.request),
            ),
            GarconEdgeCommand::ResumeAgent(command) => (
                ScriptCall::ResumeAgent(ScriptResumeAgent {
                    chat_id: command.chat_id,
                    prompt: command.prompt,
                    notify: !command.request.asynchronous,
                    reference: Some(command.request.reference.clone()),
                }),
                Some(ScriptChildKind::ResumeAgent),
                Some(command.request),
            ),
            GarconEdgeCommand::StopAgent(command) => (
                ScriptCall::StopAgent(ScriptStopAgent {
                    chat_id: command.chat_id,
                    remove: command.remove,
                }),
                None,
                None,
            ),
            GarconEdgeCommand::Schedule(command) => (
                ScriptCall::Schedule(ScriptSchedule {
                    first_run: command.first_run,
                    interval_minutes: command.interval_minutes,
                    end_at: command.end_at_utc,
                    busy: command.busy_behavior,
                    body: command.body,
                }),
                None,
                None,
            ),
            GarconEdgeCommand::Ticket(command) => {
                return self
                    .legacy_ticket(invocation, *command, budget, signal)
                    .await;
            }
        };
        let schedule = matches!(&call, ScriptCall::Schedule(_));
        let request = ScriptHostRequest {
            invocation,
            call,
            index: 0,
            budget,
            signal,
            legacy_child: legacy_child.as_ref(),
        };
        let mut result = self.operations.call(request).await;
        let correlation = AgentCommandCorrelation {
            request_view_id: invocation.origin.view_id.to_string(),
            request_ordinal: invocation.ordinal,
        };
        let detail = if let Some((kind, legacy)) = kind.zip(legacy_child) {
            let outcome = match result.answer {
                Ok(
                    ScriptCallResult::StartAgent(receipt) | ScriptCallResult::ResumeAgent(receipt),
                ) => AgentChildAdmissionOutcome::Accepted {
                    chat_id: receipt.chat_id.to_string(),
                },
                _ if result
                    .effect
                    .as_ref()
                    .is_some_and(|effect| effect.status() == ScriptEffectStatus::Unknown) =>
                {
                    let chat_id = match result.effect.as_ref() {
                        Some(ScriptEffect::StartAgent { chat_id, .. }) => {
                            chat_id.as_ref().map(ToString::to_string)
                        }
                        Some(ScriptEffect::ResumeAgent { chat_id, .. }) => {
                            Some(chat_id.to_string())
                        }
                        _ => None,
                    };
                    AgentChildAdmissionOutcome::OutcomeUnknown { chat_id }
                }
                _ => AgentChildAdmissionOutcome::Rejected {
                    reason: if result.effect.is_some() {
                        AgentChildRejectionReason::ActionFailed
                    } else {
                        AgentChildRejectionReason::Disabled
                    },
                    chat_id: None,
                },
            };
            Some(child_detail(
                kind,
                ChildResultBase {
                    request: legacy,
                    correlation,
                    outcome: AgentChildOutcome::Admission(outcome),
                },
            ))
        } else if let Ok(ScriptCallResult::Schedule(schedule)) = result.answer {
            Some(AgentCommandOutcomeNoticeDetail::Schedule(
                AgentScheduleOutcomeNoticeDetail::new(
                    correlation,
                    AgentScheduleOutcome::Created {
                        schedule_id: schedule.schedule_id,
                        next_run_at: schedule.next_run_at,
                        interval_minutes: schedule.interval_minutes,
                        end_at_utc: schedule.end_at,
                        busy_behavior: schedule.busy,
                    },
                ),
            ))
        } else if schedule {
            let outcome = match result.effect {
                Some(ScriptEffect::Schedule {
                    status: ScriptEffectStatus::Unknown,
                    schedule_id,
                    ..
                }) => AgentScheduleOutcome::OutcomeUnknown { schedule_id },
                effect => AgentScheduleOutcome::Failed {
                    reason: if effect.is_none() {
                        AgentScheduleFailureReason::Disabled
                    } else {
                        AgentScheduleFailureReason::ActionFailed
                    },
                },
            };
            Some(AgentCommandOutcomeNoticeDetail::Schedule(
                AgentScheduleOutcomeNoticeDetail::new(correlation, outcome),
            ))
        } else {
            None
        };
        if let Some(detail) = detail {
            self.legacy_reply(
                invocation,
                signal,
                result.disclosure.take(),
                formatted(detail)?,
            )
            .await?;
        }
        if let Some(notify) = result.after_result {
            notify();
        }
        Ok(())
    }

    async fn legacy_ticket(
        &self,
        invocation: &ScriptInvocation,
        command: GarconTicketCommand,
        budget: &ScriptBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let call = match &command {
            GarconTicketCommand::Read(read) => ScriptCall::TicketRead {
                reference: read.reference.clone(),
                payload: read.payload.clone(),
            },
            GarconTicketCommand::Mutation(write) => ScriptCall::TicketWrite {
                reference: Some(write.reference.clone()),
                payload: write.payload.clone(),
            },
        };
        let result = self
            .operations
            .call(ScriptHostRequest {
                invocation,
                call,
                index: 0,
                budget,
                signal,
                legacy_child: None,
            })
            .await;
        let outcome = result
            .answer
            .as_ref()
            .map_err(|error| {
                let code = match error.code.as_str() {
                    "PERMISSION_DENIED" | "USER_DENIED" | "APPROVAL_EXPIRED" => {
                        ErrorCode::TICKET_FORBIDDEN
                    }
                    other => parse_ticket_error_code(&serde_json::Value::String(other.to_owned()))
                        .map_or(ErrorCode::TICKET_INTERNAL_ERROR, ErrorCode::from),
                };
                (code, error.message.as_str())
            })
            .map(Clone::clone);
        let source = AgentCommandSource {
            chat_id: invocation.origin.ledger_key.chat_id(),
            view_id: &invocation.origin.view_id,
            request_ordinal: invocation.ordinal,
            run_id: Some(&invocation.origin.run_id),
            at: &invocation.at,
        };
        let projected = garcon_execution::ticket_commands::project_script_ticket_outcome(
            &source.into(),
            &command,
            outcome,
        )?;
        let projected = serde_json::to_value(projected)?;
        let content = garcon_ticket_result_content(&projected);
        let detail = parse_ticket_command_outcome(ticket_command_outcome(&projected).as_value())
            .ok_or("Invalid legacy ticket outcome")?;
        self.legacy_reply(
            invocation,
            signal,
            result.disclosure,
            (
                "Ticket command",
                ticket_command_notice_text(&detail),
                TranscriptNoticeDetail::TicketCommandOutcome(detail),
                content,
            ),
        )
        .await
    }

    async fn legacy_reply(
        &self,
        invocation: &ScriptInvocation,
        signal: &CancellationToken,
        proof: Option<ScriptDisclosureGuard>,
        (title, summary, detail, content): LegacyReply,
    ) -> ExecutorResult<()> {
        let origin = &invocation.origin;
        let chat = origin.ledger_key.chat_id();
        let expects_reply = !content.is_empty();
        let suppress = |reason| {
            if expects_reply {
                self.operations
                    .usage
                    .suppressed(ScriptUsageKind::Legacy, reason);
            }
        };
        let Some(pin) = self
            .scope
            .store
            .probe_existing_pinned(&origin.ledger_key)
            .await
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?
        else {
            suppress(ScriptFollowUpSuppression::Stale);
            return Ok(());
        };
        if signal.is_cancelled()
            || !self.scope.is_current(origin)
            || proof.as_ref().is_some_and(|proof| !proof())
        {
            suppress(ScriptFollowUpSuppression::Stale);
            return Ok(());
        }
        self.ledger
            .append_notice(
                chat,
                &origin.view_id,
                TranscriptNoticeInput {
                    title: Some(title),
                    content: &summary,
                    detail: Some(&detail),
                    at: Some(&invocation.at),
                },
            )
            .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        drop(pin);
        if expects_reply {
            if !origin.reply_chain.reserve_follow_up() {
                suppress(ScriptFollowUpSuppression::Limit);
                return Ok(());
            }
            let guard = ScriptControlGuard::for_reply(
                origin.profile,
                origin.managed,
                origin.reply_chain.clone(),
                {
                    let scope = self.scope.clone();
                    let origin = origin.clone();
                    move || scope.is_current(&origin) && proof.as_ref().is_none_or(|proof| proof())
                },
            );
            self.coordinator
                .deliver_script_control_input(
                    chat,
                    &origin.run_id,
                    ServerControlInput {
                        content,
                        transcript_view_id: origin.view_id.to_string(),
                        created_at: invocation.at.clone(),
                        receipt: None,
                    },
                    guard,
                    ControlInputSignal {
                        token: signal,
                        reason: &|| LockAborted.into(),
                    },
                )
                .await
                .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?;
        }
        Ok(())
    }
}

type LegacyReply = (&'static str, String, TranscriptNoticeDetail, String);

fn formatted(detail: AgentCommandOutcomeNoticeDetail) -> ExecutorResult<LegacyReply> {
    Ok((
        agent_command_outcome_title(&detail),
        agent_command_outcome_content(&detail)?,
        TranscriptNoticeDetail::AgentCommandOutcome(detail.clone()),
        garcon_command_result_content(&serde_json::to_value(detail)?)?,
    ))
}

fn child_detail(kind: ScriptChildKind, base: ChildResultBase) -> AgentCommandOutcomeNoticeDetail {
    AgentCommandOutcomeNoticeDetail::Child(match kind {
        ScriptChildKind::StartAgent => AgentChildOutcomeNoticeDetail::AgentStartOutcome(base),
        ScriptChildKind::ResumeAgent => AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base),
    })
}

pub(super) fn child_terminal(
    result: &ScriptChildResult,
    request: GarconAgentRequestOptions,
) -> Option<LegacyReply> {
    formatted(child_detail(
        result.kind,
        ChildResultBase {
            request,
            correlation: AgentCommandCorrelation {
                request_view_id: result.request_view_id.clone(),
                request_ordinal: result.request_ordinal,
            },
            outcome: AgentChildOutcome::Terminal(result.outcome.clone()),
        },
    ))
    .ok()
}
