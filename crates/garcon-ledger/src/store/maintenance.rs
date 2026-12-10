use std::{rc::Rc, time::Duration};

use garcon_base::{
    log::Logger,
    panic_containment::{contain_sync, test_fault},
};

use crate::{
    blocking_store::OpenFailure,
    connection_entry::ConnectionEntry,
    connection_setup::{
        OFF_LOOP_BUSY_TIMEOUT, rehydrate_checked_out_connection, restore_checked_out_writer,
    },
    failure_fences::{ReadFence, StagedWriteError, compromises_storage, staged_write_error},
    fault_points,
    ledger_v4::{MaintenanceStep, maintenance_step, truncate_large_wal},
    sqlite_operations::{LedgerResult, as_error},
};

use super::{LOGGER, LedgerKey, TranscriptLedgerStore};

pub(crate) const MAINTENANCE_IDLE_DELAY: Duration = Duration::from_secs(5);

pub(crate) enum MaintenanceWake {
    Now(LedgerKey),
    At(tokio::time::Instant),
    Idle,
}

enum StepOutcome {
    Completed {
        step: MaintenanceStep,
        wal_truncated: bool,
    },
    RolledBack(String),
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
            let outcome = run_maintenance_step(&mut entry);
            let restored =
                restore_checked_out_writer(&entry.db).map_err(|cause| StagedWriteError::Storage {
                    cause,
                    read: ReadFence::SameCause,
                });
            (entry, restored.and(outcome))
        });
        let store = self.clone();
        let key = key.clone();
        self.lifecycle_tasks()
            .spawn_local(async move {
                match job.await {
                    Ok((mut entry, result)) => {
                        let last_used = entry.memory.maintenance.last_used;
                        let mut due = None;
                        let result = result.map(|outcome| match outcome {
                            StepOutcome::Completed {
                                step,
                                wal_truncated,
                            } => {
                                entry.memory.maintenance = step.snapshot;
                                if !step.progressed && entry.memory.maintenance.due() {
                                    LOGGER.warn(&format!(
                                        "Ledger maintenance for {} made no progress and is suspended until its writer reopens",
                                        entry.chat_id
                                    ));
                                    entry.memory.maintenance.suspended = true;
                                }
                                if wal_truncated {
                                    entry.memory.commits_since_checkpoint = 0;
                                    entry.memory.bytes_since_checkpoint = 0;
                                } else if step.written > 0 {
                                    TranscriptLedgerStore::record_checkpoint_commit(
                                        &mut entry,
                                        || step.written,
                                    );
                                    if store.require_staging_authority(&key).is_ok() {
                                        due = store.take_due_checkpoint(&mut entry);
                                    }
                                }
                            }
                            StepOutcome::RolledBack(error) => {
                                LOGGER.warn(&format!(
                                    "Ledger maintenance for {} failed and is suspended until its writer reopens: {error}",
                                    entry.chat_id
                                ));
                                entry.memory.maintenance.suspended = true;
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

fn run_maintenance_step(entry: &mut ConnectionEntry) -> Result<StepOutcome, StagedWriteError> {
    let view = entry.current.as_ref().map(|view| view.view_id.clone());
    let ledger = entry.database_path();
    let previous = entry.memory.maintenance;
    test_fault::reach_blocking(fault_points::MAINTENANCE_STEP, &ledger);
    let step = match contain_sync("ledger.maintenance", || -> LedgerResult<_> {
        entry
            .db
            .busy_timeout(OFF_LOOP_BUSY_TIMEOUT)
            .map_err(as_error)?;
        maintenance_step(&entry.db, view.as_ref(), previous)
    }) {
        Ok(step) => step,
        Err(report) => {
            report.log(&*LOGGER, "Ledger maintenance panicked");
            return Err(StagedWriteError::Storage {
                cause: OpenFailure::capture("Transcript maintenance panicked".into()),
                read: ReadFence::SameCause,
            });
        }
    };
    let step = match step {
        Ok(step) => step,
        Err(error) if entry.db.is_autocommit() && !compromises_storage(error.as_ref()) => {
            return Ok(StepOutcome::RolledBack(error.to_string()));
        }
        Err(error) => {
            return Err(staged_write_error(
                entry,
                error,
                rehydrate_checked_out_connection,
            ));
        }
    };
    let wal_truncated = truncate_large_wal(&entry.db, &ledger).unwrap_or_else(|error| {
        LOGGER.warn(&format!(
            "Ledger WAL truncation failed for {}: {error}",
            entry.chat_id
        ));
        false
    });
    Ok(StepOutcome::Completed {
        step,
        wal_truncated,
    })
}

#[cfg(test)]
mod tests;
