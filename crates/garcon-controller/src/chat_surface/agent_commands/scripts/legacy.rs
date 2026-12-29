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
        AgentChildRejectionReason, AgentChildTerminalOutcome, ChildResultBase,
        bound_agent_child_result, parse_agent_child_outcome,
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
        ScriptCall, ScriptCallResult, ScriptChildTarget, ScriptCreateSchedule, ScriptResumeChat,
        ScriptSchedule, ScriptSendMessage, ScriptStartChat,
    },
    script_result::{ScriptEffect, ScriptEffectStatus},
    ticket_command_notice::ticket_command_notice_text,
    transcript_notice_details::{
        InterAgentMessageFailureReason, InterAgentMessageResult, TranscriptNoticeDetail,
    },
};
use garcon_ledger::garcon_command_publication::AgentCommandSource;

use super::*;

#[derive(Clone, Copy)]
pub(in crate::chat_surface::agent_commands::scripts) enum LegacyChild {
    Start,
    Resume,
}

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
                let allowed = self.scope.allows(&invocation.origin);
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
                        None,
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
                let denial = RefCell::new(None);
                let request = ScriptHostRequest {
                    preamble: None,
                    pending_chat_data: None,
                    invocation,
                    call: ScriptCall::SendMessage(message.clone()),
                    index: 0,
                    budget,
                    signal,
                    prior_disclosure: Rc::new(|| true),
                    replaced: Rc::default(),
                    legacy_child: None,
                    legacy_ticket_identity: None,
                    denial: &denial,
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
                                        reason: if ScriptUsage::is_denial(&error) {
                                            InterAgentMessageFailureReason::Disabled
                                        } else {
                                            InterAgentMessageFailureReason::TargetUnavailable
                                        },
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
                    None,
                )
                .await?;
                return Ok(());
            }
            GarconEdgeCommand::StartAgent(command) => (
                ScriptCall::StartChildChat(Box::new(ScriptStartChat {
                    project_path: None,
                    style: Default::default(),
                    preambles: Some(vec![]),
                    tags: vec![],
                    endpoint_id: None,
                    prompt: command.prompt,
                    title: command.title,
                    copy_history: command.fork,
                    agent_id: command.agent_id,
                    executor_id: command.executor_id,
                    provider_id: command.provider_id,
                    model: command.model,
                    reasoning_effort: command.reasoning_effort,
                    permission_mode: None,
                    script_permissions: None,
                    reference: Some(command.request.reference.clone()),
                })),
                Some(LegacyChild::Start),
                Some(command.request),
            ),
            GarconEdgeCommand::ResumeAgent(command) => (
                ScriptCall::ResumeChildChat(ScriptResumeChat {
                    settings: Default::default(),
                    style: Default::default(),
                    allow_steer: false,
                    chat_id: command.chat_id,
                    prompt: command.prompt,
                }),
                Some(LegacyChild::Resume),
                Some(command.request),
            ),
            GarconEdgeCommand::StopAgent(command) => (
                {
                    let target = ScriptChildTarget {
                        chat_id: command.chat_id,
                    };
                    if command.remove {
                        ScriptCall::DeleteChildChat(target)
                    } else {
                        ScriptCall::StopChildChat(target)
                    }
                },
                None,
                None,
            ),
            GarconEdgeCommand::Schedule(command) => (
                ScriptCall::CreateSchedule(ScriptCreateSchedule {
                    expected_revision: None,
                    definition: ScriptSchedule {
                        first_run: command.first_run,
                        interval_minutes: command.interval_minutes,
                        end_at: command.end_at_utc,
                        busy: command.busy_behavior,
                        body: command.body,
                    },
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
        let denial = RefCell::new(None);
        let request = ScriptHostRequest {
            preamble: None,
            pending_chat_data: None,
            invocation,
            call,
            index: 0,
            budget,
            signal,
            prior_disclosure: Rc::new(|| true),
            replaced: Rc::default(),
            legacy_child: legacy_child.as_ref(),
            legacy_ticket_identity: None,
            denial: &denial,
        };
        let correlation = AgentCommandCorrelation {
            request_view_id: invocation.origin.view_id.to_string(),
            request_ordinal: invocation.ordinal,
        };
        if let ScriptCall::CreateSchedule(input) = &request.call {
            let (outcome, disclosure) = match self
                .operations
                .legacy_schedule(&request, &input.definition)
                .await
            {
                Ok((outcome, status, proof)) => {
                    self.operations.usage.operation(
                        ScriptUsageKind::Legacy,
                        &request.call,
                        Some(status),
                        false,
                    );
                    (outcome, proof)
                }
                Err(error) => {
                    self.operations.usage.operation(
                        ScriptUsageKind::Legacy,
                        &request.call,
                        None,
                        ScriptUsage::is_denial(&error),
                    );
                    (
                        AgentScheduleOutcome::Failed {
                            reason: AgentScheduleFailureReason::Disabled,
                        },
                        None,
                    )
                }
            };
            let detail = AgentCommandOutcomeNoticeDetail::Schedule(
                AgentScheduleOutcomeNoticeDetail::new(correlation, outcome),
            );
            return self
                .legacy_reply(invocation, signal, disclosure, formatted(detail)?, None)
                .await;
        }
        let mut admission = None;
        let result = self
            .operations
            .call_with_admission(request, &mut admission)
            .await;
        let Some((kind, legacy)) = kind.zip(legacy_child) else {
            return Ok(());
        };
        let outcome = child_admission(admission, &result);
        let detail = child_detail(
            kind,
            ChildResultBase {
                request: legacy,
                correlation,
                outcome: AgentChildOutcome::Admission(outcome),
            },
        );
        self.legacy_reply(
            invocation,
            signal,
            result.disclosure,
            formatted(detail)?,
            result.after_result,
        )
        .await
    }

    async fn legacy_ticket(
        &self,
        invocation: &ScriptInvocation,
        command: GarconTicketCommand,
        budget: &ScriptBudget,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        let (call, legacy_ticket_identity) = legacy_ticket_call(
            &command,
            invocation.origin.view_id.as_str(),
            invocation.ordinal,
        )?;
        let denial = RefCell::new(None);
        let result = self
            .operations
            .call(ScriptHostRequest {
                preamble: None,
                pending_chat_data: None,
                invocation,
                call,
                index: 0,
                budget,
                signal,
                prior_disclosure: Rc::new(|| true),
                replaced: Rc::default(),
                legacy_child: None,
                legacy_ticket_identity,
                denial: &denial,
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
            .cloned();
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
        self.legacy_reply(
            invocation,
            signal,
            result.disclosure,
            ticket_reply(&projected)?,
            None,
        )
        .await
    }

    async fn legacy_reply(
        &self,
        invocation: &ScriptInvocation,
        signal: &CancellationToken,
        proof: Option<ScriptDisclosureGuard>,
        (title, summary, detail, content): LegacyReply<impl Into<Option<&'static str>>>,
        after_result: Option<Box<dyn FnOnce()>>,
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
        let published = self
            .scope
            .publish(
                origin,
                signal,
                || proof.as_ref().is_none_or(|proof| proof()),
                || {
                    self.ledger.append_notice(
                        chat,
                        &origin.view_id,
                        TranscriptNoticeInput {
                            title: title.into(),
                            content: &summary,
                            detail: Some(&detail),
                            at: Some(&invocation.at),
                        },
                    )?;
                    Ok(())
                },
            )
            .await;
        let delivery = async {
            if !expects_reply {
                return Ok(());
            }
            let proof = proof.clone();
            self.deliver_follow_up(
                invocation,
                signal,
                ScriptUsageKind::Legacy,
                content,
                move || proof.as_ref().is_none_or(|proof| proof()),
            )
            .await
        };
        finish_legacy_reply(
            published,
            suppress,
            delivery,
            || {
                !signal.is_cancelled()
                    && self.scope.is_current(origin)
                    && proof.as_ref().is_none_or(|proof| proof())
            },
            after_result,
        )
        .await
    }
}

async fn finish_legacy_reply(
    published: ExecutorResult<Option<()>>,
    suppress: impl Fn(ScriptFollowUpSuppression),
    delivery: impl Future<Output = ExecutorResult<()>>,
    current: impl FnOnce() -> bool,
    after_result: Option<Box<dyn FnOnce()>>,
) -> ExecutorResult<()> {
    if published
        .inspect_err(|_| suppress(ScriptFollowUpSuppression::Unavailable))?
        .is_none()
    {
        suppress(ScriptFollowUpSuppression::Stale);
        return Ok(());
    }
    let delivered = delivery.await;
    if let Some(notify) = after_result
        && current()
    {
        notify();
    }
    delivered
}

type LegacyReply<T = &'static str> = (T, String, TranscriptNoticeDetail, String);

fn formatted(detail: AgentCommandOutcomeNoticeDetail) -> ExecutorResult<LegacyReply> {
    Ok((
        agent_command_outcome_title(&detail),
        agent_command_outcome_content(&detail)?,
        TranscriptNoticeDetail::AgentCommandOutcome(detail.clone()),
        garcon_command_result_content(&serde_json::to_value(detail)?)?,
    ))
}

fn child_detail(kind: LegacyChild, base: ChildResultBase) -> AgentCommandOutcomeNoticeDetail {
    AgentCommandOutcomeNoticeDetail::Child(match kind {
        LegacyChild::Start => AgentChildOutcomeNoticeDetail::AgentStartOutcome(base),
        LegacyChild::Resume => AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base),
    })
}

pub(super) fn child_terminal(
    kind: LegacyChild,
    request_view_id: &str,
    request_ordinal: u64,
    outcome: &AgentChildTerminalOutcome,
    request: GarconAgentRequestOptions,
) -> Option<LegacyReply> {
    let detail = child_detail(
        kind,
        ChildResultBase {
            request,
            correlation: AgentCommandCorrelation {
                request_view_id: request_view_id.to_owned(),
                request_ordinal,
            },
            outcome: AgentChildOutcome::Terminal(outcome.clone()),
        },
    );
    let bounded = bound_agent_child_result(&serde_json::to_value(detail).ok()?);
    formatted(AgentCommandOutcomeNoticeDetail::Child(
        parse_agent_child_outcome(&bounded)?,
    ))
    .ok()
}

fn legacy_ticket_call(
    command: &GarconTicketCommand,
    view: &str,
    ordinal: u64,
) -> ExecutorResult<(ScriptCall, Option<serde_json::Value>)> {
    let call = match command {
        GarconTicketCommand::Read(read) => ScriptCall::TicketRead {
            payload: read.payload.clone(),
        },
        GarconTicketCommand::Mutation(write) => ScriptCall::TicketWrite {
            idempotency_key: Some(write.reference.clone()),
            payload: write.payload.clone(),
        },
    };
    let identity = match command {
        GarconTicketCommand::Read(_) => Some(
            garcon_execution::ticket_commands::ticket_result_identity(view, ordinal, command)?,
        ),
        GarconTicketCommand::Mutation(_) => None,
    };
    Ok((call, identity))
}

fn ticket_reply(
    projected: &serde_json::Value,
) -> ExecutorResult<LegacyReply<Option<&'static str>>> {
    let content = garcon_ticket_result_content(projected);
    let detail = parse_ticket_command_outcome(ticket_command_outcome(projected).as_value())
        .ok_or("Invalid legacy ticket outcome")?;
    Ok((
        None,
        ticket_command_notice_text(&detail),
        TranscriptNoticeDetail::TicketCommandOutcome(detail),
        content,
    ))
}

fn child_admission(
    admission: Option<AgentChildAdmissionOutcome>,
    result: &ScriptHostOutcome,
) -> AgentChildAdmissionOutcome {
    admission.unwrap_or_else(|| match &result.answer {
        Ok(
            ScriptCallResult::StartChildChat(receipt) | ScriptCallResult::ResumeChildChat(receipt),
        ) => AgentChildAdmissionOutcome::Accepted {
            chat_id: receipt.chat_id.to_string(),
        },
        _ if result
            .effect
            .as_ref()
            .is_some_and(|effect| effect.status() == ScriptEffectStatus::Unknown) =>
        {
            let chat_id = match result.effect.as_ref() {
                Some(ScriptEffect::StartChildChat { chat_id, .. }) => {
                    chat_id.as_ref().map(ToString::to_string)
                }
                Some(ScriptEffect::ResumeChildChat { chat_id, .. }) => Some(chat_id.to_string()),
                _ => None,
            };
            AgentChildAdmissionOutcome::OutcomeUnknown { chat_id }
        }
        _ => AgentChildAdmissionOutcome::Rejected {
            reason: if result.answer.as_ref().is_err_and(ScriptUsage::is_denial) {
                AgentChildRejectionReason::Disabled
            } else {
                AgentChildRejectionReason::ActionFailed
            },
            chat_id: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn published_admission_starts_completion_after_one_uncertain_delivery() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let notified = events.clone();
        let result = finish_legacy_reply(
            Ok(Some(())),
            |_| panic!("published notice was suppressed"),
            async {
                events.borrow_mut().push("attempt");
                tokio::task::yield_now().await;
                events.borrow_mut().push("uncertain");
                Err("unknown steering outcome".into())
            },
            || true,
            Some(Box::new(move || notified.borrow_mut().push("completion"))),
        )
        .await;
        assert_eq!(result.unwrap_err().to_string(), "unknown steering outcome");
        assert_eq!(*events.borrow(), ["attempt", "uncertain", "completion"]);
    }

    #[tokio::test]
    async fn unpublished_admission_never_delivers_or_starts_completion() {
        for publication in [Ok(None), Err("append failed".into())] {
            let failed = publication.is_err();
            let result = finish_legacy_reply(
                publication,
                |reason| {
                    assert!(matches!(
                        (failed, reason),
                        (true, ScriptFollowUpSuppression::Unavailable)
                            | (false, ScriptFollowUpSuppression::Stale)
                    ))
                },
                async { panic!("unpublished acknowledgment") },
                || unreachable!(),
                Some(Box::new(|| panic!("unpublished completion"))),
            )
            .await;
            assert_eq!(result.is_err(), failed);
        }
    }

    #[tokio::test]
    async fn revocation_during_acknowledgment_prevents_completion() {
        let current = std::cell::Cell::new(true);
        finish_legacy_reply(
            Ok(Some(())),
            |_| unreachable!(),
            async {
                current.set(false);
                Ok(())
            },
            || current.get(),
            Some(Box::new(|| panic!("revoked completion"))),
        )
        .await
        .unwrap();
    }

    #[test]
    fn completed_child_receipts_bound_output_in_notice_and_control_input() {
        use garcon_contract::garcon_agent_result::{
            AgentChildCompleteness, AgentChildOutput, AgentChildOutputReason,
            AgentChildTerminalOutcome, GARCON_AGENT_OUTPUT_MAX_BYTES, parse_garcon_agent_result,
        };

        let limit = GARCON_AGENT_OUTPUT_MAX_BYTES;
        for (kind, text, oversized) in [
            (LegacyChild::Start, "x".repeat(limit), false),
            (LegacyChild::Start, "x".repeat(limit + 1), true),
            (LegacyChild::Resume, "界".repeat(limit / 3 + 1), true),
            (LegacyChild::Resume, "&".repeat(limit), true),
        ] {
            let request = GarconAgentRequestOptions {
                reference: "startup".into(),
                asynchronous: false,
            };
            let output = AgentChildOutput::Available {
                completeness: AgentChildCompleteness::Complete,
                text,
            };
            let completed = |output| AgentChildTerminalOutcome::Completed {
                chat_id: "1796000000000501".into(),
                output,
            };
            let (_, _, notice, content) = child_terminal(
                kind,
                "00000000-0000-4000-8000-000000000001",
                30,
                &completed(output.clone()),
                request.clone(),
            )
            .unwrap();
            let expected = ChildResultBase {
                request,
                correlation: AgentCommandCorrelation {
                    request_view_id: "00000000-0000-4000-8000-000000000001".into(),
                    request_ordinal: 30,
                },
                outcome: AgentChildOutcome::Terminal(completed(if oversized {
                    AgentChildOutput::Unavailable {
                        reason: AgentChildOutputReason::TooLarge,
                    }
                } else {
                    output
                })),
            };
            let expected = match kind {
                LegacyChild::Start => AgentChildOutcomeNoticeDetail::AgentStartOutcome(expected),
                LegacyChild::Resume => AgentChildOutcomeNoticeDetail::AgentResumeOutcome(expected),
            };
            let TranscriptNoticeDetail::AgentCommandOutcome(
                AgentCommandOutcomeNoticeDetail::Child(actual),
            ) = notice
            else {
                panic!("missing child outcome");
            };
            assert_eq!(actual, expected);
            assert_eq!(parse_garcon_agent_result(&content), Some(expected));
        }
    }

    #[test]
    fn legacy_ticket_page_budget_includes_the_xml_reference() {
        let command = garcon_contract::garcon_ticket_command::parse_garcon_ticket_command(
            r#"<garcon-ticket-list ref="page-1" />"#,
        )
        .unwrap();
        let (call, identity) =
            legacy_ticket_call(&command, "00000000-0000-4000-8000-000000000001", 7).unwrap();
        assert!(matches!(call, ScriptCall::TicketRead { .. }));
        assert_eq!(identity.unwrap()["ref"], "page-1");
    }

    #[test]
    fn ticket_outcomes_have_no_title_and_retain_the_result() {
        let result = serde_json::json!({
            "requestViewId":"00000000-0000-4000-8000-000000000001",
            "requestOrdinal":1,"command":"list","status":"ok","data":[]
        });
        let (title, _, detail, reply) = ticket_reply(&result).unwrap();
        assert_eq!(title, None);
        assert!(matches!(
            detail,
            TranscriptNoticeDetail::TicketCommandOutcome(_)
        ));
        assert_eq!(reply, garcon_ticket_result_content(&result));
    }

    #[test]
    fn selection_rejections_are_distinct_from_permission_denials() {
        use AgentChildRejectionReason::{AmbiguousProvider, Disabled, UnknownModel};
        let rejected = |reason| AgentChildAdmissionOutcome::Rejected {
            reason,
            chat_id: None,
        };
        let mut result = ScriptHostOutcome {
            answer: Err(operations::error(
                0,
                "start_child_chat",
                "START_REFUSED",
                "Unavailable",
            )),
            effect: None,
            disclosure: None,
            after_result: None,
        };
        for reason in [UnknownModel, AmbiguousProvider] {
            assert_eq!(
                child_admission(Some(rejected(reason)), &result),
                rejected(reason)
            );
        }
        result.answer = Err(operations::error(
            0,
            "start_child_chat",
            "USER_DENIED",
            "Denied",
        ));
        assert_eq!(child_admission(None, &result), rejected(Disabled));
    }
}
