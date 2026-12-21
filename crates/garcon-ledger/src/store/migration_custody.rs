use std::{path::PathBuf, rc::Rc};

use garcon_base::panic_containment::contain_future;
use tokio_util::sync::CancellationToken;

use crate::{blocking_store::CloseOutcome, errors::LedgerError, sqlite_operations::LedgerResult};

use super::{LedgerKey, TranscriptLedgerStore, residency::CheckoutReason};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrationCustodyEffect {
    Unchanged,
    Replaced,
}

impl TranscriptLedgerStore {
    pub(crate) fn ledger_chat_directory(&self, chat_id: &str) -> PathBuf {
        PathBuf::from(&self.state.borrow().connections.root_directory).join(chat_id)
    }

    pub(crate) fn ledger_root_directory(&self) -> PathBuf {
        PathBuf::from(&self.state.borrow().connections.root_directory)
    }

    pub(crate) async fn with_migration_custody<T: 'static, F>(
        self: &Rc<Self>,
        key: &LedgerKey,
        cancellation: CancellationToken,
        work: impl FnOnce() -> F + 'static,
    ) -> LedgerResult<T>
    where
        F: Future<Output = (T, MigrationCustodyEffect)> + 'static,
    {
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
                    () = cancellation.cancelled() => Err(LedgerError::Ledger(
                        "Ledger migration custody was cancelled before it was acquired".into(),
                    ).into()),
                    acquired = store.wait_checkout(&ticket) => acquired.map_err(Into::into),
                };
                let entry = match reserved.and_then(|()| store.take_entry(&ticket)) {
                    Ok(entry) => entry,
                    Err(error) => {
                        store.cancel_checkout(ticket)?;
                        return Err(error);
                    }
                };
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
                    store.finish_close(&ticket, closed)?;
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
                        store.finish_close(&ticket, closed)?;
                        Err("Ledger migration custody panicked".into())
                    }
                }
            })
            .await?
    }
}
