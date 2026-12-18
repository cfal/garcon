use std::{cell::OnceCell, collections::BTreeMap, rc::Rc};

use garcon_contract::{chat_id::ChatId, transcript_notice_details::InterAgentMessageResult};
use garcon_ledger::sqlite_operations::LedgerResult;
use tokio_util::sync::CancellationToken;

use crate::inter_agent_message_controller::{
    CheckedMessage, CheckedMessageOrigin, InterAgentMessageController,
    InterAgentMessageControllerOptions, WorkflowMessageCheck,
};

#[derive(Clone, Default)]
pub struct InterAgentMessageComposition {
    controller: Rc<OnceCell<Rc<InterAgentMessageController>>>,
}

impl InterAgentMessageComposition {
    #[expect(
        clippy::too_many_arguments,
        reason = "a workflow batch carries exact recipient guards and operation admission"
    )]
    pub async fn send_from_workflow(
        &self,
        run_id: &str,
        recipients: Vec<ChatId>,
        body: String,
        at: String,
        signal: &CancellationToken,
        check: Rc<dyn Fn() -> bool>,
        guards: &BTreeMap<ChatId, WorkflowMessageCheck>,
    ) -> LedgerResult<Vec<InterAgentMessageResult>> {
        self.send_checked(
            CheckedMessage {
                origin: CheckedMessageOrigin::Workflow { run_id, guards },
                recipients: &recipients,
                body: &body,
                at: &at,
            },
            signal,
            check,
        )
        .await
    }

    pub async fn send_checked(
        &self,
        request: CheckedMessage<'_>,
        signal: &CancellationToken,
        check: Rc<dyn Fn() -> bool>,
    ) -> LedgerResult<Vec<InterAgentMessageResult>> {
        self.controller
            .get()
            .ok_or("Inter-agent message controller is not initialized")?
            .send_checked(request, signal, check)
            .await
    }

    pub fn initialize(&self, options: InterAgentMessageControllerOptions) -> LedgerResult<()> {
        self.controller
            .set(InterAgentMessageController::new(options))
            .map_err(|_| "Inter-agent message controller is already initialized".into())
    }
}
