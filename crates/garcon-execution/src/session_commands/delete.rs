use std::rc::Rc;

use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::{contain_future, contain_sync, defer, spawn_started_contained, test_fault},
};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::{
    chat_command_contracts::DeleteChatCommandRequest, chat_id::ChatId, error_codes::ErrorCode,
};
use garcon_stores::{error::StoreResult, settings::SettingsStore};
use serde::Serialize;

use crate::{
    command_validation_error::CommandValidationError,
    control_state::ScriptControlCheck,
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
        guard: ScriptControlCheck,
    ) -> ExecutionOperationResult<DeleteChatCommandResponse> {
        self.delete_chat_locked_checked(chat_id, ownership, settings, Some(guard))
            .await
    }

    async fn delete_chat_locked_checked(
        &self,
        chat_id: ChatId,
        ownership: &Rc<AgentOwnershipJournal>,
        settings: &SettingsStore,
        guard: Option<ScriptControlCheck>,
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
            let _ = contain_sync("execution.deletion.log", || {
                logger.warn(&format!(
                    "deletion cleanup for {chat_id} will resume from the ownership journal: {error}"
                ));
            });
        }
        rollback.disarm();
        drop(rollback);
        let (execution, order, name) = tokio::join!(
            contain_cleanup(&logger, || self.queue.delete_chat_queue_file(&chat_id)),
            contain_cleanup(&logger, || settings.remove_from_all_order_lists(&chat_id)),
            contain_cleanup(&logger, || settings.remove_session_name(&chat_id)),
        );
        report_cleanup_failures(&logger, &chat_id, execution, order, name);
        Ok(DeleteChatCommandResponse {
            success: true,
            chat_id,
        })
    }

    fn abandon_deletion(&self, chat_id: &ChatId) {
        let _ = contain_sync("execution.deletion.rollback", || {
            if !self.support.chats.has_chat(chat_id) {
                return;
            }
            let logger = create_logger("commands:sessions");
            let ledger = self.ledger.clone();
            let chat = chat_id.clone();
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

async fn contain_cleanup<E: From<String>>(
    logger: &dyn Logger,
    cleanup: impl AsyncFnOnce() -> Result<(), E>,
) -> Result<(), E> {
    contain_future("execution.deletion.cleanup", async { cleanup().await })
        .await
        .unwrap_or_else(|report| {
            report.log(logger, "post-deletion cleanup panicked");
            Err(report.summary().into())
        })
}

fn report_cleanup_failures(
    logger: &dyn Logger,
    chat_id: &ChatId,
    execution: ExecutionOperationResult<()>,
    order: StoreResult<()>,
    name: StoreResult<()>,
) {
    let warn = |operation: &str, error: &dyn std::fmt::Display| {
        let _ = contain_sync("execution.deletion.log", || {
            logger.warn(&format!(
                "{operation} cleanup failed for deleted chat {chat_id}: {error}"
            ));
        });
    };
    if let Err(error) = execution {
        warn("execution state", &error);
    }
    if let Err(error) = order {
        warn("order list", &error);
    }
    if let Err(error) = name {
        warn("session name", &error);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};

    use super::*;

    #[derive(Default)]
    struct Warnings(RefCell<Vec<String>>);

    impl Sink for Warnings {
        fn write(&self, method: LogMethod, line: &str) {
            assert_eq!(method, LogMethod::Warn);
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    #[test]
    fn a_panicking_sink_does_not_interrupt_remaining_cleanup_warnings() {
        struct FailFirst(RefCell<Vec<String>>);

        impl Sink for FailFirst {
            fn write(&self, _: LogMethod, line: &str) {
                let mut attempts = self.0.borrow_mut();
                attempts.push(line.to_owned());
                if attempts.len() == 1 {
                    panic!("synthetic sink failure");
                }
            }
        }

        let sink = FailFirst(RefCell::default());
        let logger = ScopedLogger::with_sink("commands:sessions", LogLevel::Warn, &sink);
        report_cleanup_failures(
            &logger,
            &"1783725900000000".parse().unwrap(),
            Err("queue error".into()),
            Err("order error".into()),
            Err("name error".into()),
        );
        let attempts = sink.0.into_inner();
        assert_eq!(attempts.len(), 3);
        assert!(attempts[0].ends_with("queue error"));
        assert!(attempts[1].ends_with("order error"));
        assert!(attempts[2].ends_with("name error"));
    }

    #[test]
    fn reports_each_failed_cleanup_once_with_the_deleted_chat_and_cause() {
        let chat_id = "1783725900000000".parse().unwrap();
        for failures in 0_u8..8 {
            let warnings = Warnings::default();
            let logger = ScopedLogger::with_sink("commands:sessions", LogLevel::Info, &warnings);
            let result = |bit: u8, cause| {
                if failures & bit == 0 {
                    Ok(())
                } else {
                    Err(cause)
                }
            };
            report_cleanup_failures(
                &logger,
                &chat_id,
                result(1, "queue error").map_err(Into::into),
                result(2, "order error").map_err(Into::into),
                result(4, "name error").map_err(Into::into),
            );
            let expected = [
                (1, "execution state", "queue error"),
                (2, "order list", "order error"),
                (4, "session name", "name error"),
            ]
            .into_iter()
            .filter(|(bit, _, _)| failures & bit != 0)
            .map(|(_, operation, cause)| {
                format!(
                    "[commands:sessions] {operation} cleanup failed for deleted chat {chat_id}: {cause}"
                )
            })
            .collect::<Vec<_>>();
            assert_eq!(warnings.0.into_inner(), expected);
        }
    }
}
