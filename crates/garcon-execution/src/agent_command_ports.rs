use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::errors::abort_error;
use garcon_chats::{
    agent_command_replies::{ServerControlDisposition, ServerControlInput},
    chat_id_discovery_controller::{ChatIdDiscoveryExecution, ChatIdDiscoveryRequest},
    inter_agent_message_controller::{CheckedMessageGuards, InterAgentMessageExecution},
};
use garcon_contract::{
    agent_turn_receipt::{
        AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnOutputCompleteness,
        AgentTurnOutputUnavailableReason, AgentTurnReceipt,
    },
    chat_id::ChatId,
    garcon_agent_result::{
        AgentChildCompleteness, AgentChildInterruptionReason, AgentChildOutput,
        AgentChildOutputReason, AgentChildReceiptFailureReason, AgentChildTerminalOutcome,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_ledger::sqlite_operations::LedgerResult;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_turn_receipt_projector::AgentTurnReceiptProjection,
    chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal,
    control_state::{ScriptControlCheck, StoredControlInput, StoredControlReceipt},
    execution_errors::execution_domain_error,
    types::ServerControlDisposition as Disposition,
    workflow_control::WorkflowControlCheck,
};

pub struct AgentCommandQueue(pub Rc<ChatExecutionCoordinator>);

fn control_input(input: ServerControlInput) -> StoredControlInput {
    StoredControlInput {
        content: input.content,
        transcript_view_id: input.transcript_view_id.as_str().into(),
        created_at: input.created_at,
        receipt: input.receipt.map(|receipt| StoredControlReceipt {
            title: receipt.title,
            content: receipt.content,
            detail: receipt.detail,
        }),
    }
}

fn control_signal(token: &CancellationToken) -> ControlInputSignal<'_> {
    ControlInputSignal {
        token,
        reason: &abort_error,
    }
}

fn disposition(value: Disposition) -> ServerControlDisposition {
    match value {
        Disposition::Delivered => ServerControlDisposition::Delivered,
        Disposition::Queued => ServerControlDisposition::Queued,
    }
}

#[async_trait(?Send)]
impl InterAgentMessageExecution for AgentCommandQueue {
    async fn offer_checked_message(
        &self,
        chat: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
        deadline: f64,
        guards: CheckedMessageGuards,
    ) -> LedgerResult<ServerControlDisposition> {
        let workflow = guards.workflow.map(|guard| {
            let chat = chat.to_owned();
            let view = input.transcript_view_id.clone();
            let fence_wait = guard.fence_wait();
            WorkflowControlCheck::new(move || {
                if guard.allows(&chat, &view) {
                    Ok(())
                } else {
                    Err(garcon_base::keyed_lock::LockAborted.into())
                }
            })
            .with_fence_wait(fence_wait)
        });
        let admission = ScriptControlCheck::new({
            let workflow = workflow.clone();
            move || (guards.admission)() && workflow.as_ref().is_none_or(|guard| guard.is_current())
        });
        self.0
            .offer_checked_message(
                chat,
                &control_input(input),
                &admission,
                workflow,
                control_signal(signal),
                deadline,
            )
            .await
            .map(disposition)
            .map_err(message_delivery_error)
    }
}

fn message_delivery_error(error: Box<dyn Error>) -> Box<dyn Error> {
    if error.is::<DomainError>() {
        return error;
    }
    let Some(domain) = execution_domain_error(error.as_ref()) else {
        return error;
    };
    Box::new(DomainError {
        code: domain.code,
        message: domain.message.clone(),
        status: domain.status,
        retryable: domain.retryable,
        kind: domain.kind.clone(),
        cause: Some(error),
    })
}

impl ChatIdDiscoveryExecution for AgentCommandQueue {
    fn deliver_control_input(
        &self,
        request: ChatIdDiscoveryRequest<ChatId>,
        content: String,
        signal: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> LedgerResult<LocalBoxFuture<'static, LedgerResult<()>>> {
        let coordinator = self.0.clone();
        Ok(Box::pin(async move {
            coordinator
                .deliver_control_input(
                    request.chat_id,
                    &content,
                    request.view_id.as_str(),
                    request.run_id.as_deref(),
                    control_signal(&signal),
                    Box::new(move |run_id| {
                        on_control_run(run_id.into());
                        Ok(())
                    }),
                )
                .await
        }))
    }
}

pub fn terminal_outcome(
    receipt: Option<AgentTurnReceiptProjection>,
    chat_id: String,
) -> AgentChildTerminalOutcome {
    use AgentChildReceiptFailureReason::{ReceiptExpired, ReceiptUnavailable};
    use AgentChildTerminalOutcome::*;
    use AgentTurnReceiptProjection::{Expired, Found};

    let no_response = AgentChildOutput::Unavailable {
        reason: AgentChildOutputReason::NoFinalResponse,
    };
    match receipt {
        Some(Expired) => ResultUnavailable {
            chat_id,
            reason: ReceiptExpired,
        },
        None
        | Some(Found {
            receipt: AgentTurnReceipt::Pending(_),
        }) => ResultUnavailable {
            chat_id,
            reason: ReceiptUnavailable,
        },
        Some(Found {
            receipt: AgentTurnReceipt::Completed(receipt),
        }) => Completed {
            chat_id,
            output: child_output(receipt.output),
        },
        Some(Found {
            receipt: AgentTurnReceipt::Failed(receipt),
        }) => Failed {
            chat_id,
            error_code: receipt.error_code,
            output: no_response,
        },
        Some(Found {
            receipt: AgentTurnReceipt::Interrupted(receipt),
        }) => Interrupted {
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
        AgentTurnOutput::Available(output) => AgentChildOutput::bounded(
            output.text,
            match output.completeness {
                AgentTurnOutputCompleteness::Complete => AgentChildCompleteness::Complete,
                AgentTurnOutputCompleteness::BestEffort => AgentChildCompleteness::BestEffort,
            },
        ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        agent_turn_receipt::{
            AgentTurnOutputAvailable, AgentTurnReceiptBase, CompletedAgentTurnReceipt,
        },
        garcon_agent_result::GARCON_AGENT_OUTPUT_MAX_BYTES,
        script_result::{ScriptChildKind, ScriptChildResult, parse_script_child_result_notice},
        transcript_notice_details::{ScriptNoticeStatus, TranscriptNoticeDetail},
    };
    use serde_json::{Value, json};

    const CHAT: &str = "1000000000000001";
    const VIEW: &str = "11111111-1111-4111-8111-111111111111";
    const TURN: &str = "22222222-2222-4222-8222-222222222222";

    fn completed_frame(text: String) -> Value {
        let at = "2025-01-01T00:00:00.000Z";
        let receipt = CompletedAgentTurnReceipt::new(
            AgentTurnReceiptBase {
                chat_id: CHAT.into(),
                turn_id: TURN.into(),
                client_request_id: "synthetic".into(),
                accepted_at: at.into(),
                updated_at: at.into(),
            },
            at.into(),
            AgentTurnOutput::Available(AgentTurnOutputAvailable::new(
                AgentTurnOutputCompleteness::BestEffort,
                text,
            )),
        );
        let receipt = AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Completed(receipt),
        };
        let result = ScriptChildResult {
            request_view_id: VIEW.into(),
            request_ordinal: 7,
            call_index: 2,
            kind: ScriptChildKind::StartChat,
            turn_id: TURN.into(),
            reference: Some("synthetic".into()),
            outcome: terminal_outcome(Some(receipt), CHAT.into()),
        };
        let frame = result.to_control_input().unwrap();
        let (_, notice) = parse_script_child_result_notice(&frame).unwrap();
        assert!(matches!(
            notice,
            TranscriptNoticeDetail::ScriptOutcome {
                request_view_id,
                request_ordinal: 7,
                status: ScriptNoticeStatus::Ok,
                ..
            } if request_view_id == VIEW
        ));
        let body = frame
            .strip_prefix("<garcon-child-result>")
            .unwrap()
            .strip_suffix("</garcon-child-result>")
            .unwrap();
        let raw: Value = garcon_js::json::from_str(body).unwrap();
        assert_eq!(raw["status"], "completed");
        assert_eq!(raw["chatId"], CHAT);
        assert_eq!(raw["turnId"], TURN);
        assert_eq!(raw["callIndex"], 2);
        assert_eq!(raw["ref"], "synthetic");
        raw
    }

    #[test]
    fn keeps_valid_child_text_at_the_byte_limit_even_after_frame_escaping() {
        for text in [
            "&".repeat(GARCON_AGENT_OUTPUT_MAX_BYTES),
            "é".repeat(GARCON_AGENT_OUTPUT_MAX_BYTES / 2),
            "a\t\r\nb".into(),
        ] {
            let raw = completed_frame(text.clone());
            assert_eq!(
                raw["output"],
                json!({"availability":"available","completeness":"best-effort","text":text})
            );
        }
    }

    #[test]
    fn preserves_completion_when_child_text_cannot_be_delivered() {
        for text in [
            "x".repeat(144 * 1024),
            format!("{}x", "é".repeat(GARCON_AGENT_OUTPUT_MAX_BYTES / 2)),
        ] {
            assert_eq!(
                completed_frame(text)["output"],
                json!({"availability":"unavailable","reason":"too-large"})
            );
        }
        for text in ["a\0b", "\u{b}", "\u{1f}"] {
            assert_eq!(
                completed_frame(text.into())["output"],
                json!({"availability":"unavailable","reason":"invalid-text"})
            );
        }
    }

    #[test]
    fn distinguishes_expired_and_missing_child_receipts() {
        for (receipt, reason) in [
            (
                Some(AgentTurnReceiptProjection::Expired),
                AgentChildReceiptFailureReason::ReceiptExpired,
            ),
            (None, AgentChildReceiptFailureReason::ReceiptUnavailable),
        ] {
            assert_eq!(
                terminal_outcome(receipt, CHAT.to_owned()),
                AgentChildTerminalOutcome::ResultUnavailable {
                    chat_id: CHAT.to_owned(),
                    reason
                }
            );
        }
    }
}
