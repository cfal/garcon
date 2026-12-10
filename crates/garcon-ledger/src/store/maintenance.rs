use std::{rc::Rc, time::Duration};

use garcon_base::{log::Logger, panic_containment::contain_sync};

use crate::{
    blocking_store::OpenFailure,
    connection_setup::{rehydrate_checked_out_connection, restore_checked_out_writer},
    failure_fences::{ReadFence, StagedWriteError, staged_write_error},
    ledger_v4::{maintenance_step, truncate_large_wal},
    sqlite_operations::LedgerResult,
};

use super::{LOGGER, LedgerKey, TranscriptLedgerStore};

pub(crate) const MAINTENANCE_IDLE_DELAY: Duration = Duration::from_secs(5);

pub(crate) enum MaintenanceWake {
    Now(LedgerKey),
    At(tokio::time::Instant),
    Idle,
}

impl TranscriptLedgerStore {
    pub(crate) fn next_maintenance(&self) -> MaintenanceWake {
        match self.maintenance_candidate(tokio::time::Instant::now(), MAINTENANCE_IDLE_DELAY) {
            Ok(key) => MaintenanceWake::Now(key),
            Err(Some(at)) => MaintenanceWake::At(at),
            Err(None) => MaintenanceWake::Idle,
        }
    }

    pub async fn maintain_if_idle(self: &Rc<Self>, key: &LedgerKey) -> LedgerResult<bool> {
        let Some(ticket) = self.try_begin_maintenance_checkout(key)? else {
            return Ok(false);
        };
        let (ticket, entry) = self.take_reserved_writer(ticket).await?;
        let Some(entry) = entry else {
            self.cancel_checkout(ticket)?;
            return Ok(false);
        };
        let job = tokio::task::spawn_blocking(move || {
            let mut entry = entry;
            let view = entry.current.as_ref().map(|view| view.view_id.clone());
            let ledger = entry.database_path();
            let result = match contain_sync("ledger.maintenance", || -> LedgerResult<_> {
                let (snapshot, written) = maintenance_step(&entry.db, view.as_ref())?;
                let wal_truncated =
                    truncate_large_wal(&entry.db, &ledger).unwrap_or_else(|error| {
                        LOGGER.warn(&format!(
                            "Ledger WAL truncation failed for {}: {error}",
                            entry.chat_id
                        ));
                        false
                    });
                Ok((snapshot, written, wal_truncated))
            }) {
                Ok(result) => result.map_err(|error| {
                    staged_write_error(&mut entry, error, rehydrate_checked_out_connection)
                }),
                Err(report) => {
                    report.log(&*LOGGER, "Ledger maintenance panicked");
                    Err(StagedWriteError::Storage {
                        cause: OpenFailure::capture("Transcript maintenance panicked".into()),
                        read: ReadFence::SameCause,
                    })
                }
            };
            let restored =
                restore_checked_out_writer(&entry.db).map_err(|cause| StagedWriteError::Storage {
                    cause,
                    read: ReadFence::SameCause,
                });
            (entry, restored.and(result))
        });
        let store = self.clone();
        let key = key.clone();
        self.lifecycle_tasks()
            .spawn_local(async move {
                match job.await {
                    Ok((mut entry, result)) => {
                        let last_used = entry.memory.maintenance.last_used;
                        let mut due = None;
                        let result = result.map(|(snapshot, written, wal_truncated)| {
                            entry.memory.maintenance = snapshot;
                            if wal_truncated {
                                entry.memory.commits_since_checkpoint = 0;
                                entry.memory.bytes_since_checkpoint = 0;
                            } else if written > 0 {
                                TranscriptLedgerStore::record_checkpoint_commit(&mut entry, || {
                                    written
                                });
                                if store.require_staging_authority(&key).is_ok() {
                                    due = store.take_due_checkpoint(&mut entry);
                                }
                            }
                        });
                        entry.memory.maintenance.last_used = last_used;
                        entry.memory.maintenance.suspended |= result.is_err();
                        store.finish_fenced_return(ticket, entry, result)?;
                        store.schedule_passive_checkpoint(due);
                        Ok(true)
                    }
                    Err(error) => store.finish_return_lost(ticket, error).map(|()| false),
                }
            })
            .await?
    }
}

#[cfg(test)]
mod tests;
