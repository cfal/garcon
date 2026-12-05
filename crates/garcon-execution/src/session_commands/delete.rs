use std::rc::Rc;

use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::{contain_future, contain_sync, defer, spawn_started_contained, test_fault},
};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::{
    chat_command_contracts::DeleteChatCommandRequest, chat_id::ChatId, error_codes::ErrorCode,
};
use garcon_stores::settings::LocalSettingsStore;
use serde::Serialize;

use crate::{
    command_validation_error::CommandValidationError,
    types::{ExecutionOperationResult, contained_result},
};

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
        settings: Rc<LocalSettingsStore>,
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
        settings: &LocalSettingsStore,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.support.require_chat(&chat_id)?;
        let logger = create_logger("commands:sessions");
        self.ledger.begin_chat_deletion(&chat_id);
        // Until deletion commits or a rejection path finishes its own rollback, a panic or a
        // dropped task rolls back a surviving chat.
        let rollback = defer(|| self.abandon_deletion(&chat_id));

        let retired = self.queue.abort_for_chat_deletion(&chat_id).await;
        if !matches!(retired, Ok(true)) {
            let cancelled = self.ledger.cancel_chat_deletion(&chat_id).await;
            rollback.disarm();
            cancelled?;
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

        test_fault::maybe_panic("execution.deletion.retired");
        // Retirement resolves the agent through the registry entry. A panic takes the
        // rejected-deletion path: roll back a surviving chat, else leave it to the journal.
        let deleted = contain_future("execution.deletion.journal", async {
            test_fault::maybe_panic("execution.deletion.journal");
            ownership.delete(&chat_id).await
        })
        .await;
        test_fault::maybe_panic("execution.deletion.settle");
        if let Err(error) = contained_result(&logger, "chat deletion failed", deleted) {
            if self.support.chats.has_chat(&chat_id) {
                if let Err(error) = self.queue.rollback_chat_deletion(&chat_id) {
                    logger.warn(&format!(
                        "queue: deletion rollback drain failed for {chat_id}: {error}"
                    ));
                }
                let cancelled = self.ledger.cancel_chat_deletion(&chat_id).await;
                rollback.disarm();
                cancelled?;
                return Err(error);
            }
            rollback.disarm();
            logger.warn(&format!(
                "deletion cleanup for {chat_id} will resume from the ownership journal: {error}"
            ));
        }
        rollback.disarm();
        drop(rollback);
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

    fn abandon_deletion(&self, chat_id: &str) {
        let _ = contain_sync("execution.deletion.rollback", || {
            // A removed chat belongs to ownership-journal recovery.
            if !self.support.chats.has_chat(chat_id) {
                return;
            }
            let logger = create_logger("commands:sessions");
            // cancel_chat_deletion drops the fence before its first await, so starting it
            // inline lifts the fence before the queue resumes and before a retried deletion can
            // set its own. The LocalSet owns the terminal publication it then awaits; if the
            // LocalSet is dropped first, the process is exiting, the fence is in-memory
            // command-ledger state, and the durable ownership journal is never touched here.
            let ledger = self.ledger.clone();
            let chat = chat_id.to_owned();
            let fence_logger = logger.clone();
            spawn_started_contained(
                "execution.deletion.fence",
                Rc::new(logger.clone()),
                async move {
                    if let Err(error) = ledger.cancel_chat_deletion(&chat).await {
                        fence_logger.warn(&format!(
                            "deletion fence release failed for {chat}: {error}"
                        ));
                    }
                },
            );
            if let Err(error) = self.queue.rollback_chat_deletion(chat_id) {
                logger.warn(&format!(
                    "queue: deletion rollback drain failed for {chat_id}: {error}"
                ));
            }
        });
    }
}
