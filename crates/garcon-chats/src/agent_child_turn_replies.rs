//! Ports `legacy/server/controller/chats/agent-child-turn-replies.ts`.

use std::{future::Future, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::event_loop::microtask_hop;
use garcon_contract::{
    agent_turn_receipt::{
        AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnOutputCompleteness,
        AgentTurnOutputUnavailableReason, AgentTurnReceipt,
    },
    garcon_agent_result::{
        AgentChildAdmissionOutcome, AgentChildCompleteness, AgentChildInterruptionReason,
        AgentChildOutcome, AgentChildOutcomeNoticeDetail, AgentChildOutput, AgentChildOutputReason,
        AgentChildReceiptFailureReason, AgentChildTerminalOutcome, bound_agent_child_result,
        parse_agent_child_outcome,
    },
    garcon_command_results::AgentCommandOutcomeNoticeDetail,
};
use garcon_ledger::sqlite_operations::LedgerResult;
use tokio_util::sync::CancellationToken;

use crate::agent_command_replies::{
    AgentCommandContext, AgentCommandReplies, AgentCommandSource, ReplyAttempt, ReplySource,
};

pub struct ChildAdmission {
    pub detail: AgentChildOutcomeNoticeDetail,
    pub turn_id: Option<String>,
    pub recorded: bool,
    pub start: Option<Box<dyn FnOnce()>>,
}

pub enum ChildTurnReceipt {
    Found(AgentTurnReceipt),
    Expired,
}

pub trait ChildTurnTerminals {
    /// Installs the receipt waiter synchronously, before the caller dispatches the child.
    fn wait_for_turn_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: CancellationToken,
    ) -> LocalBoxFuture<'static, LedgerResult<Option<ChildTurnReceipt>>>;
}

#[derive(Clone)]
pub struct AgentChildTurnReplies {
    replies: AgentCommandReplies,
    context: AgentCommandContext,
    turns: Rc<dyn ChildTurnTerminals>,
}

impl AgentChildTurnReplies {
    pub fn new(context: AgentCommandContext, turns: Rc<dyn ChildTurnTerminals>) -> Self {
        Self {
            replies: AgentCommandReplies::new(context.replies.clone()),
            context,
            turns,
        }
    }

    pub fn replies(&self) -> &AgentCommandReplies {
        &self.replies
    }

    pub fn launch_child<F, Fut>(&self, source: AgentCommandSource, admit: F)
    where
        F: FnOnce(ReplyAttempt) -> Fut + 'static,
        Fut: Future<Output = LedgerResult<Option<ChildAdmission>>> + 'static,
    {
        let child = self.clone();
        let address = ReplySource::Request(source.clone());
        self.replies
            .launch(address.clone(), move |signal| async move {
                let Some(admission) = admit(signal.clone()).await? else {
                    return Ok(());
                };
                let completion = child.observe_completion(address.clone(), &admission, &signal);
                if let Some(start) = admission.start {
                    start();
                }
                if signal.is_cancelled() {
                    return Ok(());
                }
                if admission.recorded && child.replies.can_deliver(&address, &signal)? {
                    child
                        .replies
                        .deliver(
                            &source,
                            &AgentCommandOutcomeNoticeDetail::Child(admission.detail),
                            &signal,
                        )
                        .await;
                }
                let Some(completion) = completion else {
                    return Ok(());
                };
                let Some(terminal) = completion.await else {
                    return Ok(());
                };
                if signal.is_cancelled() {
                    return Ok(());
                }
                let recorded = child
                    .context
                    .replies
                    .chat_mutation_lock
                    .run_exclusive(
                        &format!("chat:{}", source.chat_id),
                        || async {
                            let recorded = if let Some(_pin) =
                                child.replies.pin_current(&address, &signal).await?
                            {
                                child.replies.record(
                                    &source,
                                    AgentCommandOutcomeNoticeDetail::Child(terminal),
                                )
                            } else {
                                None
                            };
                            // The original lock awaits its async callback before release.
                            microtask_hop().await;
                            Ok::<_, Box<dyn std::error::Error>>(recorded)
                        },
                        None,
                    )
                    .await??;
                // Delivery starts after the original parent mutation promise resolves.
                microtask_hop().await;
                if let Some(recorded) = recorded
                    && child.replies.can_deliver(&address, &signal)?
                {
                    child.replies.deliver(&source, &recorded, &signal).await;
                }
                Ok(())
            });
    }

    fn observe_completion(
        &self,
        source: ReplySource,
        admission: &ChildAdmission,
        signal: &CancellationToken,
    ) -> Option<LocalBoxFuture<'static, Option<AgentChildOutcomeNoticeDetail>>> {
        if signal.is_cancelled() {
            return None;
        }
        let turn_id = admission.turn_id.as_deref()?;
        let base = match &admission.detail {
            AgentChildOutcomeNoticeDetail::AgentStartOutcome(base)
            | AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base) => base,
        };
        if base.request.asynchronous {
            return None;
        }
        let AgentChildOutcome::Admission(AgentChildAdmissionOutcome::Accepted { chat_id }) =
            &base.outcome
        else {
            return None;
        };
        // Register now, but let the parent reply task consume the receipt.
        // A separate projection task delays recording by another wake.
        let pending = self
            .turns
            .wait_for_turn_terminal(chat_id, turn_id, signal.clone());
        let (replies, signal, mut detail, chat_id) = (
            self.replies.clone(),
            signal.clone(),
            admission.detail.clone(),
            chat_id.clone(),
        );
        Some(Box::pin(async move {
            let terminal: LedgerResult<AgentChildOutcomeNoticeDetail> = async {
                let outcome = terminal_outcome(pending.await?, chat_id);
                let base = match &mut detail {
                    AgentChildOutcomeNoticeDetail::AgentStartOutcome(base)
                    | AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base) => base,
                };
                base.outcome = AgentChildOutcome::Terminal(outcome);
                let bounded = bound_agent_child_result(&serde_json::to_value(&detail)?);
                parse_agent_child_outcome(&bounded).ok_or_else(|| "Invalid child result".into())
            }
            .await;
            match terminal {
                Ok(detail) => Some(detail),
                Err(error) => {
                    if !signal.is_cancelled() {
                        replies.report(
                            &source,
                            "receipt",
                            error.as_ref(),
                            Some(&AgentCommandOutcomeNoticeDetail::Child(detail)),
                        );
                    }
                    None
                }
            }
        }))
    }
}

fn terminal_outcome(
    receipt: Option<ChildTurnReceipt>,
    chat_id: String,
) -> AgentChildTerminalOutcome {
    use AgentChildReceiptFailureReason::{ReceiptExpired, ReceiptUnavailable};
    use AgentChildTerminalOutcome::*;
    let receipt = match receipt {
        Some(ChildTurnReceipt::Found(receipt)) => receipt,
        other => {
            return ResultUnavailable {
                chat_id,
                reason: if other.is_some() {
                    ReceiptExpired
                } else {
                    ReceiptUnavailable
                },
            };
        }
    };
    let no_response = AgentChildOutput::Unavailable {
        reason: AgentChildOutputReason::NoFinalResponse,
    };
    match receipt {
        AgentTurnReceipt::Pending(_) => ResultUnavailable {
            chat_id,
            reason: ReceiptUnavailable,
        },
        AgentTurnReceipt::Completed(receipt) => Completed {
            chat_id,
            output: child_output(receipt.output),
        },
        AgentTurnReceipt::Failed(receipt) => Failed {
            chat_id,
            error_code: receipt.error_code,
            output: no_response,
        },
        AgentTurnReceipt::Interrupted(receipt) => Interrupted {
            chat_id,
            output: no_response,
            reason: match receipt.reason {
                AgentTurnInterruptionReason::UserStop => AgentChildInterruptionReason::UserStop,
                AgentTurnInterruptionReason::ChatDeleted => {
                    AgentChildInterruptionReason::ChatDeleted
                }
            },
        },
    }
}

fn child_output(output: AgentTurnOutput) -> AgentChildOutput {
    match output {
        AgentTurnOutput::Available(output) => AgentChildOutput::Available {
            text: output.text,
            completeness: match output.completeness {
                AgentTurnOutputCompleteness::Complete => AgentChildCompleteness::Complete,
                AgentTurnOutputCompleteness::BestEffort => AgentChildCompleteness::BestEffort,
            },
        },
        AgentTurnOutput::Unavailable(output) => AgentChildOutput::Unavailable {
            reason: match output.reason {
                AgentTurnOutputUnavailableReason::NoFinalResponse => {
                    AgentChildOutputReason::NoFinalResponse
                }
                AgentTurnOutputUnavailableReason::TooLarge => AgentChildOutputReason::TooLarge,
                AgentTurnOutputUnavailableReason::RetentionPressure => {
                    AgentChildOutputReason::RetentionPressure
                }
            },
        },
    }
}
