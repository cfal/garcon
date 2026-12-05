use rusqlite::OptionalExtension;

use crate::{
    contracts::LedgerCheckpoint,
    errors::LedgerError,
    sqlite_operations::{LedgerResult, run_query},
};

use super::{TranscriptLedgerStore, require_current};

impl TranscriptLedgerStore {
    pub fn checkpoint_for_handoff(&self, chat_id: &str) -> LedgerResult<LedgerCheckpoint> {
        self.write(chat_id, |entry| {
            let current = require_current(entry)?;
            #[cfg(feature = "test-support")]
            let timing = crate::storage_gate::enter_io(
                crate::storage_gate::IoKind::FullCheckpoint,
                &entry.db,
            );
            let checkpoint = run_query(|| {
                entry
                    .db
                    .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    })
                    .optional()
            });
            #[cfg(feature = "test-support")]
            if let Some(timing) = timing {
                timing.finish(matches!(checkpoint, Ok(Some((0, log, done))) if log == done));
            }
            let checkpoint = checkpoint?;
            let Some((busy_frames, log_frames, checkpointed_frames)) = checkpoint else {
                return Err(
                    LedgerError::Schema("Transcript checkpoint returned no result".into()).into(),
                );
            };
            if busy_frames != 0 || log_frames != checkpointed_frames {
                return Err(LedgerError::IncompleteCheckpoint {
                    busy_frames,
                    log_frames,
                    checkpointed_frames,
                }
                .into());
            }
            Ok(LedgerCheckpoint {
                view_id: current.view_id.clone(),
                ordinal: entry.next_ordinal - 1,
                log_frames,
                checkpointed_frames,
            })
        })
    }
}
