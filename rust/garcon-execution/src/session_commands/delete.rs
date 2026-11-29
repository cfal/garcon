use std::rc::Rc;

use garcon_base::log::{Logger, create_logger};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::{
    chat_command_contracts::DeleteChatCommandRequest, chat_id::ChatId, error_codes::ErrorCode,
};
use garcon_stores::settings::SettingsStore;
use serde::Serialize;

use crate::{command_validation_error::CommandValidationError, types::ExecutionOperationResult};

use super::SessionCommands;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteChatCommandResponse {
    pub success: bool,
    pub chat_id: ChatId,
}

impl SessionCommands {
    pub async fn delete_chat(
        self: &Rc<Self>,
        input: DeleteChatCommandRequest,
        ownership: Rc<AgentOwnershipJournal>,
        settings: Rc<SettingsStore>,
        cancel_handoff: &dyn Fn(&str),
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        let chat_id = input.chat_id;
        self.support.require_chat(&chat_id)?;
        cancel_handoff(&chat_id);
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(chat_id.clone(), move |_| async move {
                owner
                    .delete_chat_locked(chat_id, &ownership, &settings)
                    .await
            })
            .await
    }

    /// The caller holds the target chat's mutation lock.
    pub async fn delete_chat_locked(
        &self,
        chat_id: ChatId,
        ownership: &Rc<AgentOwnershipJournal>,
        settings: &SettingsStore,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.support.require_chat(&chat_id)?;
        let logger = create_logger("commands:sessions");
        self.ledger.begin_chat_deletion(&chat_id);

        let retired = self.queue.abort_for_chat_deletion(&chat_id).await;
        if !matches!(retired, Ok(true)) {
            self.ledger.cancel_chat_deletion(&chat_id).await?;
            if let Err(error) = retired {
                logger.warn(&format!("abort before deleting {chat_id} failed: {error}"));
            }
            return Err(CommandValidationError::new(
                ErrorCode::SESSION_BUSY,
                "The active agent session could not be retired for deletion",
                409,
                true,
            )
            .into());
        }

        // Retirement resolves the agent through the registry entry.
        if let Err(error) = ownership.delete(&chat_id).await {
            if self.support.chats.has_chat(&chat_id) {
                if let Err(error) = self.queue.rollback_chat_deletion(&chat_id) {
                    logger.warn(&format!(
                        "queue: deletion rollback drain failed for {chat_id}: {error}"
                    ));
                }
                self.ledger.cancel_chat_deletion(&chat_id).await?;
                return Err(error);
            }
            logger.warn(&format!(
                "deletion cleanup for {chat_id} will resume from the ownership journal: {error}"
            ));
        }
        let _ = tokio::join!(
            self.queue.delete_chat_queue_file(&chat_id),
            settings.remove_from_all_order_lists(&chat_id),
            settings.remove_session_name(&chat_id),
        );
        Ok(DeleteChatCommandResponse {
            success: true,
            chat_id,
        })
    }
}
