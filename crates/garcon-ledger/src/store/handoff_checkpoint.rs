use std::rc::Rc;

use garcon_base::panic_containment::contain_sync;
use rusqlite::OptionalExtension;

use crate::{
    connection_entry::ConnectionEntry,
    contracts::LedgerCheckpoint,
    errors::LedgerError,
    sqlite_operations::{LedgerResult, non_negative_integer, run_query},
};

use super::{
    LOGGER, LedgerKey, TranscriptLedgerStore, TranscriptWatermark, require_current,
    residency::CheckoutReason,
};

impl TranscriptLedgerStore {
    pub fn checkpoint_for_handoff(&self, chat_id: &str) -> LedgerResult<LedgerCheckpoint> {
        self.require_unmanaged_lifecycle()?;
        self.write(chat_id, |entry| {
            let current = require_current(entry)?;
            let (log_frames, checkpointed_frames) =
                verify_checkpoint(run_query(|| checkpoint_frames(entry))?)?;
            Ok(LedgerCheckpoint {
                view_id: current.view_id.clone(),
                ordinal: entry.next_ordinal - 1,
                log_frames,
                checkpointed_frames,
            })
        })
    }

    pub async fn checkpoint_managed_for_handoff(
        self: &Rc<Self>,
        key: &LedgerKey,
        expected: TranscriptWatermark,
    ) -> LedgerResult<LedgerCheckpoint> {
        let ticket = self.begin_checkout(key, CheckoutReason::HandoffFull)?;
        let (store, key) = (self.clone(), key.clone());
        self.lifecycle_tasks()
            .spawn_local(async move {
                let _readers = store.retire_activity_readers(key.chat_id()).await;
                let (ticket, entry) = store.take_reserved_writer(ticket).await?;
                // The residency contract never takes a FULL ticket without a writer.
                let entry = entry.ok_or("Handoff checkpoint did not take a ledger writer")?;
                #[cfg(feature = "test-support")]
                let inline = entry.db.path().is_some_and(|path| {
                    use crate::storage_gate::{InlineIoKind, is_inline_io_armed};
                    is_inline_io_armed(InlineIoKind::FullCheckpoint, std::path::Path::new(path))
                });
                let checkpoint = move || {
                    let read =
                        contain_sync("ledger.handoff.full", || checkpoint_and_read_head(&entry));
                    (entry, read)
                };
                #[cfg(feature = "test-support")]
                let returned = if inline {
                    Ok(checkpoint())
                } else {
                    tokio::task::spawn_blocking(checkpoint).await
                };
                #[cfg(not(feature = "test-support"))]
                let returned = tokio::task::spawn_blocking(checkpoint).await;
                let (entry, read) = match returned {
                    Ok(owned) => owned,
                    Err(join) => {
                        store.finish_return_lost(ticket, join)?;
                        return Err("Ledger checkpoint writer did not return".into());
                    }
                };
                let result = match read {
                    Ok(read) => run_query(|| read).and_then(|(frames, head)| {
                        checkpoint_at_expected_head(expected, frames, head)
                    }),
                    Err(report) => {
                        report.log(&*LOGGER, "Ledger handoff checkpoint panicked");
                        Err(
                            LedgerError::Ledger("Transcript handoff checkpoint panicked".into())
                                .into(),
                        )
                    }
                };
                store.finish_return(ticket, entry, result)
            })
            .await?
    }
}

type CheckpointFrames = (i64, i64, i64);
type CheckpointHead = (String, u64);

fn checkpoint_frames(entry: &ConnectionEntry) -> rusqlite::Result<Option<CheckpointFrames>> {
    #[cfg(feature = "test-support")]
    let receipt =
        crate::storage_gate::enter_io(crate::storage_gate::IoKind::FullCheckpoint, &entry.db);
    let frames = entry
        .db
        .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional();
    #[cfg(feature = "test-support")]
    if let Some(receipt) = receipt {
        receipt.finish(matches!(frames, Ok(Some((0, log, done))) if log == done));
    }
    frames
}

fn checkpoint_and_read_head(
    entry: &ConnectionEntry,
) -> rusqlite::Result<(Option<CheckpointFrames>, Option<CheckpointHead>)> {
    let frames = checkpoint_frames(entry)?;
    if !matches!(frames, Some((0, log, done)) if log == done) {
        return Ok((frames, None));
    }
    let head = entry
        .db
        .query_row(
            "SELECT v.view_id, COALESCE((SELECT MAX(r.ordinal) FROM transcript_rows r \
             WHERE r.view_id = v.view_id), 0) FROM transcript_views v WHERE v.status = 'current'",
            [],
            |row| Ok((row.get(0)?, non_negative_integer(row.get(1)?, 1)?)),
        )
        .optional()?;
    Ok((frames, head))
}

fn verify_checkpoint(frames: Option<CheckpointFrames>) -> LedgerResult<(i64, i64)> {
    let Some((busy_frames, log_frames, checkpointed_frames)) = frames else {
        return Err(LedgerError::Schema("Transcript checkpoint returned no result".into()).into());
    };
    if busy_frames != 0 || log_frames != checkpointed_frames {
        return Err(LedgerError::IncompleteCheckpoint {
            busy_frames,
            log_frames,
            checkpointed_frames,
        }
        .into());
    }
    Ok((log_frames, checkpointed_frames))
}

fn checkpoint_at_expected_head(
    expected: TranscriptWatermark,
    frames: Option<CheckpointFrames>,
    head: Option<CheckpointHead>,
) -> LedgerResult<LedgerCheckpoint> {
    let (log_frames, checkpointed_frames) = verify_checkpoint(frames)?;
    if !head.is_some_and(|(view, ordinal)| {
        view == expected.view_id.as_str() && ordinal == expected.ordinal
    }) {
        return Err(LedgerError::Ledger(
            "Transcript changed while the handoff checkpoint was captured".into(),
        )
        .into());
    }
    Ok(LedgerCheckpoint {
        view_id: expected.view_id,
        ordinal: expected.ordinal,
        log_frames,
        checkpointed_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::InitializeViewInput;

    #[tokio::test]
    async fn managed_full_returns_the_writer_when_the_captured_head_differs() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let original = TranscriptLedgerStore::new(path, Default::default()).unwrap();
                original
                    .initialize_current_view(
                        "handoff",
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                original.close().unwrap();
                let store =
                    Rc::new(TranscriptLedgerStore::new_managed(path, Default::default()).unwrap());
                let key = store.register_chat_key("handoff").unwrap();
                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let head = store.high_watermark("handoff").unwrap();
                drop(pin);

                let mut wrong = head.clone();
                wrong.ordinal += 1;
                let error = store
                    .checkpoint_managed_for_handoff(&key, wrong)
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Transcript changed while the handoff checkpoint was captured",
                );
                let pin = store.pin_installed(&key).unwrap();
                assert_eq!(store.high_watermark("handoff").unwrap(), head);
                drop(pin);
                let checkpoint = store
                    .checkpoint_managed_for_handoff(&key, head.clone())
                    .await
                    .unwrap();
                assert_eq!(checkpoint.view_id, head.view_id);
                assert_eq!(checkpoint.ordinal, head.ordinal);
                assert_eq!(checkpoint.log_frames, checkpoint.checkpointed_frames);
                store.close_managed_for_shutdown().await.unwrap();
            })
            .await;
    }
}
