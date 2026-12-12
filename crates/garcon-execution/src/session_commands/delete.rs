use std::rc::Rc;

use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::{contain_future, contain_sync, defer, spawn_started_contained, test_fault},
};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::{
    chat_command_contracts::DeleteChatCommandRequest, chat_id::ChatId, error_codes::ErrorCode,
};
use garcon_stores::settings::SettingsStore;
use serde::Serialize;

use crate::{
    command_validation_error::CommandValidationError,
    control_state::ScriptControlGuard,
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
        settings: Rc<SettingsStore>,
        cancel_handoff: &dyn Fn(&str),
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        let chat_id = input.chat_id;
        self.support.require_chat(&chat_id)?;
        (self.deletion_guard)(&chat_id)?;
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

    pub async fn delete_chat_locked(
        &self,
        chat_id: ChatId,
        ownership: &Rc<AgentOwnershipJournal>,
        settings: &SettingsStore,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.delete_chat_locked_checked(chat_id, ownership, settings, None)
            .await
    }

    pub async fn delete_script_child_locked(
        &self,
        chat_id: ChatId,
        ownership: &Rc<AgentOwnershipJournal>,
        settings: &SettingsStore,
        guard: ScriptControlGuard,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.delete_chat_locked_checked(chat_id, ownership, settings, Some(guard))
            .await
    }

    async fn delete_chat_locked_checked(
        &self,
        chat_id: ChatId,
        ownership: &Rc<AgentOwnershipJournal>,
        settings: &SettingsStore,
        guard: Option<ScriptControlGuard>,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.support.require_chat(&chat_id)?;
        (self.deletion_guard)(&chat_id)?;
        if let Some(guard) = &guard {
            guard.check()?;
        }
        let logger = create_logger("commands:sessions");
        self.ledger.begin_chat_deletion(&chat_id);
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
        let deleted = contain_future("execution.deletion.journal", async {
            test_fault::maybe_panic("execution.deletion.journal");
            ownership
                .delete_checked(&chat_id, move || {
                    if let Some(guard) = &guard {
                        guard.check()?;
                    }
                    Ok(())
                })
                .await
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
            if !self.support.chats.has_chat(chat_id) {
                return;
            }
            let logger = create_logger("commands:sessions");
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
