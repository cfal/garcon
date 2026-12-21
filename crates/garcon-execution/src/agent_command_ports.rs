use garcon_interface::resources::ExecutorResult;
use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::errors::abort_error;
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnReceipt, ChildTurnTerminals},
    agent_command_replies::{AgentCommandControl, ServerControlDisposition, ServerControlInput},
    chat_id_discovery_controller::{ChatIdDiscoveryExecution, ChatIdDiscoveryRequest},
    inter_agent_message_controller::{
        CheckedMessageGuards, InterAgentControlOffer, InterAgentMessageExecution,
    },
};
use garcon_contract::chat_id::ChatId;
use garcon_interface::domain_error::DomainError;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::CommandLedger,
    control_input_delivery::ControlInputSignal,
    control_state::{ScriptControlCheck, StoredControlInput, StoredControlReceipt},
    execution_errors::execution_domain_error,
    types::{ServerControlDisposition as Disposition, ServerControlOffer},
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
impl AgentCommandControl for AgentCommandQueue {
    async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.0
            .deliver_server_control_input(chat_id, control_input(input), control_signal(signal))
            .await
            .map(disposition)
    }

    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.0
            .queue_server_control_input(chat_id, &control_input(input), control_signal(signal))
            .await
            .map(disposition)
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
    ) -> ExecutorResult<ServerControlDisposition> {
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

    async fn offer_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
        deadline: f64,
    ) -> ExecutorResult<InterAgentControlOffer> {
        let offer = self
            .0
            .offer_server_control_input(
                chat_id,
                &control_input(input),
                control_signal(signal),
                Some(deadline),
            )
            .await
            .map_err(message_delivery_error)?;
        Ok(message_offer(offer))
    }

    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        AgentCommandControl::queue_server_control_input(self, chat_id, input, signal)
            .await
            .map(|_| ())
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

fn message_offer(offer: ServerControlOffer) -> InterAgentControlOffer {
    match offer {
        ServerControlOffer::Delivered => InterAgentControlOffer::Delivered,
        ServerControlOffer::Queued => InterAgentControlOffer::Queued,
        ServerControlOffer::AfterTurn { attempt } => {
            InterAgentControlOffer::AfterTurn(Box::pin(async move {
                attempt.wait_until_settled().await;
                Ok(())
            }))
        }
    }
}

impl ChatIdDiscoveryExecution for AgentCommandQueue {
    fn deliver_control_input(
        &self,
        request: ChatIdDiscoveryRequest<ChatId>,
        content: String,
        signal: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> ExecutorResult<LocalBoxFuture<'static, ExecutorResult<()>>> {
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

impl ChildTurnTerminals for CommandLedger {
    fn wait_for_turn_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
        let pending = self.wait_for_turn_terminal(chat_id, turn_id, &signal, abort_error);
        Box::pin(async move {
            Ok(pending
                .await?
                .as_ref()
                .map(|record| match project_agent_turn_receipt(record) {
                    AgentTurnReceiptProjection::Found { receipt } => {
                        ChildTurnReceipt::Found(receipt)
                    }
                    AgentTurnReceiptProjection::Expired => ChildTurnReceipt::Expired,
                }))
        })
    }
}
