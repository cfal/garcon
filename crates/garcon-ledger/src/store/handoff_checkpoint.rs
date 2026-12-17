use std::rc::Rc;

use garcon_base::panic_containment::{
    contain_sync,
    test_fault::{self, Reached},
};
use rusqlite::OptionalExtension;

use crate::{
    blocking_store::OpenFailure,
    connection_entry::ConnectionEntry,
    connection_setup::{OFF_LOOP_BUSY_TIMEOUT, restore_checked_out_writer},
    contracts::LedgerCheckpoint,
    errors::LedgerError,
    failure_fences::StagedWriteError,
    fault_points,
    ledger_v4::queries::CURRENT_VIEW_HEAD_SQL,
    sqlite_operations::{LedgerResult, non_negative_integer, run_query},
};

use super::{
    LOGGER, LedgerKey, TranscriptLedgerStore, TranscriptWatermark, require_current,
    require_writable_ledger, residency::CheckoutReason,
};

impl TranscriptLedgerStore {
    pub async fn checkpoint_managed_for_handoff(
        self: &Rc<Self>,
        key: &LedgerKey,
        expected: TranscriptWatermark,
    ) -> LedgerResult<LedgerCheckpoint> {
        self.checkpoint_managed_with(key, expected, checkpoint_and_read_head)
            .await
    }

    async fn checkpoint_managed_with(
        self: &Rc<Self>,
        key: &LedgerKey,
        expected: TranscriptWatermark,
        read_head: impl FnOnce(&ConnectionEntry) -> rusqlite::Result<CheckpointRead> + Send + 'static,
    ) -> LedgerResult<LedgerCheckpoint> {
        self.require_writable_installed(key)?;
        let ticket = self.begin_checkout(key, CheckoutReason::HandoffFull)?;
        let (store, key) = (self.clone(), key.clone());
        self.lifecycle_tasks()
            .spawn_local(async move {
                let _passive = store.retire_passive_checkpoints(key.chat_id()).await;
                let _readers = store.retire_activity_readers(key.chat_id()).await;
                let (ticket, entry) = store.take_reserved_writer(ticket).await?;
                let entry = entry.ok_or("Handoff checkpoint did not take a ledger writer")?;
                if let Err(error) = require_writable_ledger(&entry)
                    .map_err(Into::into)
                    .and_then(|()| require_current(&entry).map_err(Into::into))
                {
                    return store.finish_return(ticket, entry, Err(error));
                }
                let inline =
                    test_fault::reach_blocking_with(fault_points::FULL_CHECKPOINT_INLINE, || {
                        entry.db.path().unwrap_or_default()
                    }) == Reached::Fail;
                let checkpoint = move || {
                    let read = match contain_sync("ledger.handoff.full", || {
                        run_query(&entry.db, |db| {
                            db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT)?;
                            read_head(&entry)
                        })
                        .map_err(|error| OpenFailure::capture(error.into()))
                    }) {
                        Ok(result) => result,
                        Err(report) => {
                            report.log(&*LOGGER, "Ledger handoff checkpoint panicked");
                            Err(OpenFailure::capture(
                                LedgerError::Ledger(
                                    "Transcript handoff checkpoint panicked".into(),
                                )
                                .into(),
                            ))
                        }
                    };
                    let restored = restore_checked_out_writer(&entry.db);
                    (entry, restored.and(read))
                };
                let returned = if inline {
                    Ok(checkpoint())
                } else {
                    tokio::task::spawn_blocking(checkpoint).await
                };
                let (entry, read) = match returned {
                    Ok(owned) => owned,
                    Err(join) => return store.finish_return_lost(ticket, join).map_err(Into::into),
                };
                match read {
                    Ok((frames, head)) => {
                        let result =
                            checkpoint_at_expected_head(key.chat_id(), expected, frames, head);
                        store.finish_return(ticket, entry, result.map_err(Into::into))
                    }
                    Err(cause) => store
                        .finish_fenced_return(
                            ticket,
                            entry,
                            Err(StagedWriteError::same_cause(cause)),
                        )
                        .map_err(Into::into),
                }
            })
            .await?
    }
}

impl TranscriptLedgerStore {
    fn require_writable_installed(&self, key: &LedgerKey) -> Result<(), LedgerError> {
        match self.state.borrow().connections.entries.get(key.chat_id()) {
            Some(entry) => require_writable_ledger(entry),
            None => Ok(()),
        }
    }
}

type CheckpointFrames = (i64, i64, i64);
type CheckpointHead = (String, u64);
type CheckpointRead = (Option<CheckpointFrames>, Option<CheckpointHead>);

fn checkpoint_frames(entry: &ConnectionEntry) -> rusqlite::Result<Option<CheckpointFrames>> {
    #[cfg(feature = "test-support")]
    let operation =
        crate::storage_gate::enter_db_io(crate::storage_gate::IoKind::FullCheckpoint, &entry.db);
    let frames = entry
        .db
        .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional();
    #[cfg(feature = "test-support")]
    operation.finish(matches!(frames, Ok(Some((0, log, done))) if log == done));
    frames
}

fn checkpoint_and_read_head(entry: &ConnectionEntry) -> rusqlite::Result<CheckpointRead> {
    let frames = checkpoint_frames(entry)?;
    if !matches!(frames, Some((0, log, done)) if log == done) {
        return Ok((frames, None));
    }
    let head = entry
        .db
        .query_row(CURRENT_VIEW_HEAD_SQL, [], |row| {
            Ok((row.get(0)?, non_negative_integer(row.get(2)?, 2)?))
        })
        .optional()?;
    Ok((frames, head))
}

fn verify_checkpoint(frames: Option<CheckpointFrames>) -> Result<(i64, i64), LedgerError> {
    let Some((busy_frames, log_frames, checkpointed_frames)) = frames else {
        return Err(LedgerError::Schema(
            "Transcript checkpoint returned no result".into(),
        ));
    };
    if busy_frames != 0 || log_frames != checkpointed_frames {
        return Err(LedgerError::IncompleteCheckpoint {
            busy_frames,
            log_frames,
            checkpointed_frames,
        });
    }
    Ok((log_frames, checkpointed_frames))
}

fn checkpoint_at_expected_head(
    chat_id: &str,
    expected: TranscriptWatermark,
    frames: Option<CheckpointFrames>,
    head: Option<CheckpointHead>,
) -> Result<LedgerCheckpoint, LedgerError> {
    let (log_frames, checkpointed_frames) = verify_checkpoint(frames)?;
    if head.is_none() {
        return Err(LedgerError::ViewNotInitialized {
            chat_id: chat_id.into(),
        });
    }
    if !head.is_some_and(|(view, ordinal)| {
        view == expected.view_id.as_str() && ordinal == expected.ordinal
    }) {
        return Err(LedgerError::Ledger(
            "Transcript changed while the handoff checkpoint was captured".into(),
        ));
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
    use crate::{
        errors::safe_fence_diagnostic, failure_fences::StoreAccessError,
        sqlite_operations::QueryFailure, store::InitializeViewInput,
    };

    #[test]
    fn checkpoint_validation_rejects_missing_or_incomplete_frames_before_the_head() {
        assert!(matches!(
            verify_checkpoint(None),
            Err(LedgerError::Schema(_))
        ));
        for frames in [(1, 3, 3), (0, 3, 2)] {
            assert!(matches!(
                verify_checkpoint(Some(frames)),
                Err(LedgerError::IncompleteCheckpoint { .. })
            ));
        }
        let expected = TranscriptWatermark {
            view_id: crate::contracts::TranscriptViewId("view".into()),
            ordinal: 2,
        };
        let check =
            |head| checkpoint_at_expected_head("chat", expected.clone(), Some((0, 3, 3)), head);
        assert!(matches!(
            check(None),
            Err(LedgerError::ViewNotInitialized { .. })
        ));
        assert!(matches!(
            check(Some(("view".into(), 1))),
            Err(LedgerError::Ledger(_))
        ));
        assert!(matches!(
            check(Some(("other".into(), 2))),
            Err(LedgerError::Ledger(_))
        ));
        check(Some(("view".into(), 2))).unwrap();
    }

    fn initialize(store: &TranscriptLedgerStore) -> TranscriptWatermark {
        store
            .initialize_current_view(
                "handoff",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        store.high_watermark("handoff").unwrap()
    }

    #[tokio::test]
    async fn managed_full_fences_reads_and_writes_on_sqlite_query_failure() {
        check_managed_full_fault(false).await;
    }

    #[tokio::test]
    async fn managed_full_fences_reads_and_writes_on_worker_panic() {
        check_managed_full_fault(true).await;
    }

    async fn check_managed_full_fault(panic_in_sql: bool) {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let key = store.register_chat_key("handoff").unwrap();
                let pin = store.ensure_open_pinned(&key).await.unwrap();
                let head = initialize(&store);
                if !panic_in_sql {
                    store
                        .read("handoff", |entry| {
                            use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
                            entry.db.authorizer(Some(|context: AuthContext<'_>| {
                                if matches!(
                                    context.action,
                                    AuthAction::Pragma {
                                        pragma_name: "wal_checkpoint",
                                        pragma_value: Some("FULL"),
                                    }
                                ) {
                                    Authorization::Deny
                                } else {
                                    Authorization::Allow
                                }
                            }))?;
                            Ok(())
                        })
                        .unwrap();
                }
                drop(pin);
                let failure = if panic_in_sql {
                    store
                        .checkpoint_managed_with(&key, head, |_| panic!("synthetic FULL panic"))
                        .await
                } else {
                    store.checkpoint_managed_for_handoff(&key, head).await
                }
                .unwrap_err();
                let Some(LedgerError::Fenced { cause, .. }) = failure.downcast_ref() else {
                    panic!("expected FULL fence, received {failure:?}");
                };
                if panic_in_sql {
                    assert_eq!(cause.to_string(), "Transcript handoff checkpoint panicked");
                } else {
                    assert!(cause.source().unwrap().is::<QueryFailure>());
                    assert_eq!(
                        safe_fence_diagnostic(failure.as_ref()).cause_code,
                        "SQLITE_AUTH"
                    );
                }
                assert!(store.state.borrow().fences.has_read_failure("handoff"));
                assert!(matches!(
                    store.current_view("handoff").unwrap_err().downcast_ref(),
                    Some(LedgerError::Fenced { .. })
                ));
                assert!(matches!(
                    store.write("handoff", |_| Ok(())),
                    Err(StoreAccessError::Fenced { .. })
                ));
                store.close_managed_for_shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_full_returns_the_writer_when_the_captured_head_differs() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let original =
                    Rc::new(TranscriptLedgerStore::new_managed(path, Default::default()).unwrap());
                let pin = original.pin_chat_for_test("handoff").await.unwrap();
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
                drop(pin);
                original.close_for_test().await.unwrap();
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
                let incomplete = store
                    .checkpoint_managed_with(&key, head.clone(), |_| Ok((Some((1, 3, 2)), None)))
                    .await
                    .unwrap_err();
                assert!(matches!(
                    incomplete.downcast_ref(),
                    Some(LedgerError::IncompleteCheckpoint {
                        busy_frames: 1,
                        log_frames: 3,
                        checkpointed_frames: 2,
                    })
                ));
                let pin = store.pin_installed(&key).unwrap();
                assert_eq!(store.high_watermark("handoff").unwrap(), head);
                assert_eq!(store.write("handoff", |_| Ok(1)).unwrap(), 1);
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
