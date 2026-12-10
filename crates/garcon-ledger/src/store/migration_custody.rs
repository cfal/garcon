use std::{path::PathBuf, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::panic_containment::contain_future;
use tokio_util::sync::CancellationToken;

use crate::{blocking_store::CloseOutcome, errors::LedgerError, sqlite_operations::LedgerResult};

use super::{LedgerKey, TranscriptLedgerStore, residency::CheckoutReason};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrationCustodyEffect {
    Unchanged,
    Replaced,
}

pub(crate) type CustodyWork<T> =
    Box<dyn FnOnce() -> LocalBoxFuture<'static, (T, MigrationCustodyEffect)>>;

impl TranscriptLedgerStore {
    pub(crate) fn ledger_chat_directory(&self, chat_id: &str) -> PathBuf {
        PathBuf::from(&self.state.borrow().connections.root_directory).join(chat_id)
    }

    pub(crate) fn ledger_root_directory(&self) -> PathBuf {
        PathBuf::from(&self.state.borrow().connections.root_directory)
    }

    pub(crate) fn is_chat_idle_for_migration(&self, key: &LedgerKey) -> bool {
        self.is_idle_for_migration(key)
    }

    pub(crate) fn has_migration_checkout_slot(&self, key: &LedgerKey) -> bool {
        self.is_free_for_migration(key)
    }

    pub(crate) async fn with_migration_custody<T: 'static>(
        self: &Rc<Self>,
        key: &LedgerKey,
        cancellation: CancellationToken,
        work: CustodyWork<T>,
    ) -> LedgerResult<T> {
        let opener = self.opener();
        let ticket = self.begin_checkout(key, CheckoutReason::Migrate)?;
        let store = self.clone();
        let key = key.clone();
        self.lifecycle_tasks()
            .spawn_local(async move {
                let _passive = store.retire_passive_checkpoints(key.chat_id()).await;
                let _readers = store.retire_activity_readers(key.chat_id()).await;
                let reserved = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => None,
                    acquired = store.wait_checkout(&ticket) => Some(acquired),
                };
                match reserved {
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        store.cancel_checkout(ticket)?;
                        return Err(error);
                    }
                    None => {
                        store.cancel_checkout(ticket)?;
                        return Err(LedgerError::Ledger(
                            "Ledger migration custody was cancelled before it was acquired".into(),
                        )
                        .into());
                    }
                }
                let (ticket, entry) = store.take_reserved_writer(ticket).await?;
                let closed = match entry {
                    Some(entry) => {
                        match opener.close_off_loop(key.clone(), entry).outcome().await {
                            outcome @ (CloseOutcome::Closed
                            | CloseOutcome::ClosedCheckpointFailed(_)) => Some(outcome),
                            outcome => {
                                return Err(store
                                    .finish_close(&ticket, Some(outcome))
                                    .err()
                                    .unwrap_or_else(|| {
                                        "Ledger writer did not close for migration".into()
                                    }));
                            }
                        }
                    }
                    None => None,
                };
                if opener.holds_failed_close(&key) {
                    store.finish_migration_custody(
                        &ticket,
                        closed,
                        MigrationCustodyEffect::Unchanged,
                    )?;
                    return Err(LedgerError::Fenced {
                        chat_id: key.chat_id().into(),
                        cause: "Ledger opener still holds a connection that failed to close".into(),
                    }
                    .into());
                }
                match contain_future("ledger.migration.custody", work()).await {
                    Ok((value, effect)) => {
                        store.finish_migration_custody(&ticket, closed, effect)?;
                        Ok(value)
                    }
                    Err(report) => {
                        report.log(&*super::LOGGER, "Ledger migration custody panicked");
                        store.finish_migration_custody(
                            &ticket,
                            closed,
                            MigrationCustodyEffect::Unchanged,
                        )?;
                        Err("Ledger migration custody panicked".into())
                    }
                }
            })
            .await?
    }
}
