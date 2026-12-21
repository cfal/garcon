use garcon_interface::resources::ExecutorResult;
use std::{cell::OnceCell, rc::Rc};

use garcon_base::log::{Logger, create_logger};
use garcon_contract::transcript_notice_details::InterAgentMessageResult;
use garcon_interface::diagnostics::diagnostic_error_code;
use tokio_util::sync::CancellationToken;

use crate::diagnostics::chat_error_input;
use crate::inter_agent_message_controller::{
    CheckedMessage, InterAgentMessageController, InterAgentMessageControllerOptions,
    InterAgentMessageRequest,
};

#[derive(Clone, Default)]
pub struct InterAgentMessageComposition {
    controller: Rc<OnceCell<Rc<InterAgentMessageController>>>,
}

impl InterAgentMessageComposition {
    pub async fn send_checked(
        &self,
        request: CheckedMessage<'_>,
        signal: &CancellationToken,
        check: Rc<dyn Fn() -> bool>,
    ) -> ExecutorResult<Vec<InterAgentMessageResult>> {
        self.controller
            .get()
            .ok_or("Inter-agent message controller is not initialized")?
            .send_checked(request, signal, check)
            .await
    }
    pub fn request(&self, input: InterAgentMessageRequest) -> ExecutorResult<()> {
        self.controller
            .get()
            .ok_or("Inter-agent message controller is not initialized")?
            .request(input);
        Ok(())
    }

    pub fn discard_source(&self, chat_id: &str) {
        if let Some(controller) = self.controller.get() {
            controller.discard_source(chat_id);
        }
    }

    pub(crate) fn shutdown(&self) {
        if let Some(controller) = self.controller.get() {
            controller.shutdown();
        }
    }

    pub fn initialize(
        &self,
        mut options: InterAgentMessageControllerOptions,
    ) -> ExecutorResult<()> {
        options.on_disposition = Some(Rc::new(|source, result| {
            let result = serde_json::to_value(result).unwrap_or_default();
            create_logger("inter-agent-messages").debug(&format!(
                "Inter-agent message recipient disposition: sourceChatId={source} result={result}"
            ));
        }));
        options.on_error = Some(Rc::new(|error, context| {
            let source = context.source_chat_id;
            let target = context
                .target_chat_id
                .map(|chat_id| format!(" targetChatId={chat_id}"))
                .unwrap_or_default();
            let phase = context.phase;
            let code = diagnostic_error_code(chat_error_input(error));
            create_logger("inter-agent-messages").warn(&format!("Inter-agent message routing failed: sourceChatId={source}{target} phase={phase} errorCode={code}"));
        }));
        self.controller
            .set(InterAgentMessageController::new(options))
            .map_err(|_| "Inter-agent message controller is already initialized".into())
    }
}
