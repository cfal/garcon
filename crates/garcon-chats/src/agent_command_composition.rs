use std::{cell::OnceCell, rc::Rc};

pub use crate::inter_agent_message_composition::InterAgentMessageComposition;
use garcon_base::log::{Logger, create_logger};
use garcon_ledger::{
    contracts::TranscriptViewId,
    garcon_command_publication::GarconCommandDispatch,
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    sqlite_operations::LedgerResult,
    store::{LedgerKey, LedgerKeyError, LedgerPin, TranscriptLedgerStore, WritablePinError},
};
use tokio_util::task::TaskTracker;

use crate::{
    agent_command_replies::{AgentCommandNotice, AgentCommandNotices},
    chat_id_discovery_controller::{
        ChatIdDiscoveryController, ChatIdDiscoveryControllerOptions, ChatIdDiscoveryExecution,
        ChatIdDiscoveryRequest,
    },
    inter_agent_message_controller::InterAgentMessageControllerOptions,
};

pub struct AgentCommandLedgerNotices {
    pub store: Rc<TranscriptLedgerStore>,
    pub service: Rc<TranscriptLedgerService>,
}

impl AgentCommandNotices for AgentCommandLedgerNotices {
    fn capture_chat_key(&self, chat_id: &str) -> Result<Option<LedgerKey>, LedgerKeyError> {
        self.store.capture_chat_key(chat_id).map(Some)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a LedgerKey,
    ) -> futures::future::LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(self.store.probe_existing_writable_pinned(key))
    }

    fn existing_current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(self
            .store
            .existing_current_view(chat_id)?
            .map(|view| view.view_id))
    }

    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        self.service.append_notice(
            chat_id,
            view_id,
            TranscriptNoticeInput {
                title: Some(&notice.title),
                content: &notice.content,
                detail: Some(&notice.detail),
                at: notice.at.as_deref(),
            },
        )?;
        Ok(())
    }
}

#[derive(Default)]
pub struct AgentCommandComposition {
    pub inter_agent_messages: InterAgentMessageComposition,
    discovery: OnceCell<Rc<ChatIdDiscoveryController>>,
    tasks: TaskTracker,
}

impl AgentCommandComposition {
    pub fn initialize(
        &self,
        messages: InterAgentMessageControllerOptions,
        discovery_execution: Rc<dyn ChatIdDiscoveryExecution>,
        discovery_enabled: Rc<dyn Fn() -> bool>,
    ) -> LedgerResult<()> {
        let notices = messages.notices.clone();
        self.inter_agent_messages.initialize(messages)?;
        self.discovery
            .set(ChatIdDiscoveryController::new(
                ChatIdDiscoveryControllerOptions {
                    execution: discovery_execution,
                    notices,
                    is_enabled: discovery_enabled,
                    tasks: self.tasks.clone(),
                    on_error: Some(Rc::new(|error, chat_id| {
                        create_logger("agent-commands").warn(&format!(
                            "Chat ID auto-discovery delivery failed: chatId={chat_id} reason={error}"
                        ))
                    })),
                },
            ))
            .map_err(|_| "Chat ID discovery is already initialized".into())
    }

    pub fn dispatch(&self, input: GarconCommandDispatch<'_>) -> LedgerResult<()> {
        let GarconCommandDispatch::ChatIdRequest {
            chat_id,
            view_id,
            run_id,
            at,
            ..
        } = input;
        self.discovery
            .get()
            .ok_or("Chat ID discovery is not initialized")?
            .request(ChatIdDiscoveryRequest {
                chat_id: chat_id.to_owned(),
                view_id: view_id.clone(),
                run_id: run_id.map(str::to_owned),
                at: at.to_owned(),
            });
        Ok(())
    }

    pub fn note_user_input(&self, chat_id: &str, view_id: &TranscriptViewId) {
        if let Some(discovery) = self.discovery.get() {
            discovery.note_user_input(chat_id, view_id);
        }
    }

    pub fn discard_source(&self, chat_id: &str) {
        if let Some(discovery) = self.discovery.get() {
            discovery.discard(chat_id);
        }
    }

    pub fn shutdown(&self) {
        self.tasks.close();
        if let Some(discovery) = self.discovery.get() {
            discovery.shutdown();
        }
    }

    pub async fn drain(&self) {
        self.tasks.wait().await;
    }

    pub fn tasks(&self) -> TaskTracker {
        self.tasks.clone()
    }
}
