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
    errors::LedgerError,
    failure_fences::{StagedWriteError, StoreAccessError, compromises_storage, staged_write_error},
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

#[derive(Debug, thiserror::Error)]
pub enum MaintenanceError {
    #[error("{0}")]
    Access(StoreAccessError<LedgerError>),
    #[error(transparent)]
    Lost(#[from] tokio::task::JoinError),
}

impl From<StoreAccessError<LedgerError>> for MaintenanceError {
    fn from(error: StoreAccessError<LedgerError>) -> Self {
        Self::Access(error)
    }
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

    pub async fn maintain_if_idle(
        self: &Rc<Self>,
        key: &LedgerKey,
    ) -> Result<bool, MaintenanceError> {
        let Some(ticket) = self
            .try_begin_maintenance_checkout(key)
            .map_err(StoreAccessError::Admission)?
        else {
            return Ok(false);
        };
        let (ticket, entry) = self
            .take_reserved_writer(ticket)
            .await
            .map_err(StoreAccessError::widen)?;
        let Some(entry) = entry else {
            self.cancel_checkout(ticket)
                .map_err(StoreAccessError::Admission)?;
            return Ok(false);
        };
        let job = tokio::task::spawn_blocking(move || {
            let mut entry = entry;
            let outcome = run_maintenance_step(&mut entry);
            let restored =
                restore_checked_out_writer(&entry.db).map_err(StagedWriteError::same_cause);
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
                                    due = store.checked_out_commit(&key, &mut entry, step.written);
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
                    Err(error) => store.finish_return_lost(ticket, error).map_err(StoreAccessError::widen),
                }
            })
            .await?
            .map_err(MaintenanceError::Access)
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
        maintenance_step(&entry.db, view.as_ref(), previous).map_err(Into::into)
    }) {
        Ok(step) => step,
        Err(report) => {
            report.log(&*LOGGER, "Ledger maintenance panicked");
            return Err(StagedWriteError::same_cause(OpenFailure::capture(
                "Transcript maintenance panicked".into(),
            )));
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
    let wal_truncated = truncate_large_wal(&entry.db, &ledger)
        .map_err(Box::<dyn std::error::Error>::from)
        .unwrap_or_else(|error| {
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
