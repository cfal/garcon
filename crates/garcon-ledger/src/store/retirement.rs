use std::{error::Error, rc::Rc};

use futures::future::{FutureExt, LocalBoxFuture, Shared};
use garcon_base::{event_loop::yield_to_event_loop, log::Logger};

use crate::{
    blocking_store::{DrainOutcome, LedgerOpener},
    connection_entry::ConnectionEntry,
    connection_setup::CloseStaging,
    failure_fences::{SharedLedgerFailure, StoreAccessError},
    sqlite_operations::LedgerResult,
};

use super::{
    LOGGER, LedgerKey, TranscriptLedgerStore,
    maintenance::MaintenanceWake,
    residency::{
        CheckoutReason, DrainMode,
        checkout::{CheckoutTakeFailure, CheckoutTicket, DrainTicket},
    },
};

pub(super) type ManagedShutdown = Shared<LocalBoxFuture<'static, Result<(), SharedLedgerFailure>>>;

enum WriterDrainFailure {
    Unlocalized(Box<dyn Error>),
    Close(Box<dyn Error>),
}

impl WriterDrainFailure {
    fn error(self) -> Box<dyn Error> {
        match self {
            Self::Unlocalized(error) | Self::Close(error) => error,
        }
    }
}

impl TranscriptLedgerStore {
    pub(crate) async fn trim_idle_writers(self: &Rc<Self>) {
        loop {
            match self.next_maintenance() {
                MaintenanceWake::Now(_) => {}
                MaintenanceWake::At(at) => {
                    tokio::select! {
                        () = self.wait_for_idle_trim() => {}
                        () = tokio::time::sleep_until(at) => {}
                    }
                }
                MaintenanceWake::Idle => self.wait_for_idle_trim().await,
            }
            loop {
                self.evict_idle_writers().await;
                let MaintenanceWake::Now(candidate) = self.next_maintenance() else {
                    break;
                };
                match self.maintain_if_idle(&candidate).await {
                    Ok(true) => {}
                    Ok(false) => self.suspend_maintenance(&candidate),
                    Err(error) => {
                        LOGGER.warn(&format!(
                            "Ledger maintenance failed for {}: {error}",
                            candidate.chat_id(),
                        ));
                        self.suspend_maintenance(&candidate);
                    }
                }
                yield_to_event_loop().await;
            }
        }
    }

    async fn evict_idle_writers(self: &Rc<Self>) {
        while let Some(candidate) = self.idle_eviction_candidate() {
            if let Err(error) = self.evict_if_idle(&candidate).await {
                LOGGER.warn(&format!(
                    "Failed to retire idle ledger writer for {}: {error}",
                    candidate.chat_id(),
                ));
                break;
            }
        }
    }

    pub async fn evict_if_idle(self: &Rc<Self>, key: &LedgerKey) -> LedgerResult<()> {
        let opener = self.opener();
        let Some(ticket) = self.try_begin_idle_checkout(key)? else {
            return Ok(());
        };
        self.retire_writer(opener, key.clone(), ticket, CloseStaging::EvictIdle)
            .await
    }

    pub(crate) async fn close_managed_chat(self: &Rc<Self>, key: &LedgerKey) -> LedgerResult<()> {
        let opener = self.opener();
        let ticket = self.begin_checkout(key, CheckoutReason::Close)?;
        let staging = CloseStaging::for_retained(self.staging.abandon_retained_chat(key.chat_id()));
        self.retire_writer(opener, key.clone(), ticket, staging)
            .await
    }

    async fn retire_writer(
        self: &Rc<Self>,
        opener: Rc<LedgerOpener>,
        key: LedgerKey,
        ticket: CheckoutTicket,
        staging: CloseStaging,
    ) -> LedgerResult<()> {
        let store = self.clone();
        self.lifecycle_tasks()
            .spawn_local(async move {
                let _passive = store.retire_passive_checkpoints(key.chat_id()).await;
                let _readers = store.retire_activity_readers(key.chat_id()).await;
                let (ticket, entry) = store.take_reserved_writer(ticket).await?;
                store
                    .close_taken_writer(&opener, key, &ticket, entry, staging)
                    .await
            })
            .await?
    }

    pub(super) async fn take_reserved_writer(
        &self,
        ticket: CheckoutTicket,
    ) -> Result<(CheckoutTicket, Option<ConnectionEntry>), StoreAccessError<std::convert::Infallible>>
    {
        self.take_reserved_writer_classified(ticket)
            .await
            .map_err(CheckoutTakeFailure::into_access)
    }

    pub(super) async fn take_reserved_writer_classified(
        &self,
        ticket: CheckoutTicket,
    ) -> Result<(CheckoutTicket, Option<ConnectionEntry>), CheckoutTakeFailure> {
        let take = match self.wait_checkout(&ticket).await {
            Ok(()) => self.take_entry_classified(&ticket),
            Err(error) => Err(CheckoutTakeFailure::from(error)),
        };
        match take {
            Ok(entry) => Ok((ticket, entry)),
            Err(error) => {
                self.cancel_checkout(ticket)
                    .map_err(CheckoutTakeFailure::from)?;
                Err(error)
            }
        }
    }

    pub(super) async fn close_taken_writer(
        &self,
        opener: &Rc<LedgerOpener>,
        key: LedgerKey,
        ticket: &CheckoutTicket,
        entry: Option<ConnectionEntry>,
        staging: CloseStaging,
    ) -> LedgerResult<()> {
        let outcome = match entry {
            Some(entry) => Some(
                opener
                    .close_with_staging_off_loop(key, entry, staging)
                    .outcome()
                    .await,
            ),
            None => None,
        };
        self.finish_close(ticket, outcome)
    }

    pub(crate) async fn close_managed_for_shutdown(self: &Rc<Self>) -> LedgerResult<()> {
        let existing = self.state.borrow().connections.residency.shutdown.clone();
        let shutdown = match existing {
            Some(shutdown) => shutdown,
            None => {
                let opener = self.opener();
                let drain = self.begin_ledger_drain(DrainMode::Shutdown)?;
                let store = self.clone();
                let task = tokio::task::spawn_local(async move {
                    store.run_managed_shutdown(&opener, drain).await
                });
                let shutdown = async move {
                    task.await
                        .map_err(|error| SharedLedgerFailure::new(error.into()))?
                        .map_err(SharedLedgerFailure::new)
                }
                .boxed_local()
                .shared();
                self.state.borrow_mut().connections.residency.shutdown = Some(shutdown.clone());
                shutdown
            }
        };
        shutdown.await.map_err(Into::into)
    }

    async fn run_managed_shutdown(
        &self,
        opener: &Rc<LedgerOpener>,
        drain: DrainTicket,
    ) -> LedgerResult<()> {
        self.seal_activity_readers().await;
        self.seal_passive_checkpoints().await;
        let mut result = self
            .drain_managed_writers(opener, &drain)
            .await
            .map_err(WriterDrainFailure::error);
        self.lifecycle_tasks().close();
        self.lifecycle_tasks().wait().await;
        self.seal();
        self.wait_for_trash_removals().await;
        self.remove_empty_trash_after_shutdown().await;
        if let DrainOutcome::Retained(connections) = opener.drain().await {
            for connection in connections {
                LOGGER.error(&format!(
                    "Ledger writer not physically drained for {} ({:?}): {:?}",
                    connection.key.chat_id(),
                    connection.handle,
                    connection.failure,
                ));
            }
            result = Err("Ledger opener did not physically drain".into());
        }
        self.finish_ledger_drain(drain, result)
    }

    pub(crate) async fn reset_managed(self: &Rc<Self>) -> LedgerResult<()> {
        let opener = self.opener();
        let drain = self.begin_ledger_drain(DrainMode::Reset)?;
        self.anchor_read_epoch.set(self.anchor_read_epoch.get() + 1);
        self.activity_reads.close();
        let store = self.clone();
        self.lifecycle_tasks()
            .spawn_local(async move {
                let result = store.drain_managed_writers(&opener, &drain).await;
                store.passive_checkpoints.cancel_and_join(None).await;
                store.trash_removals.close();
                store.wait_for_trash_removals().await;
                store.trash_removals.reopen();
                match result {
                    Err(WriterDrainFailure::Close(error)) => {
                        store.finish_ledger_reset_after_close_failures(drain, error)
                    }
                    Err(WriterDrainFailure::Unlocalized(error)) => {
                        store.finish_ledger_drain(drain, Err(error))
                    }
                    Ok(()) => store.finish_ledger_drain(drain, Ok(())),
                }
            })
            .await?
    }

    async fn drain_managed_writers(
        &self,
        opener: &Rc<LedgerOpener>,
        drain: &DrainTicket,
    ) -> Result<(), WriterDrainFailure> {
        self.wait_for_ledger_transfers(drain)
            .await
            .map_err(WriterDrainFailure::Unlocalized)?;
        let keys = self
            .ledger_drain_keys(drain)
            .map_err(WriterDrainFailure::Unlocalized)?;
        let mut result = Ok(());
        for key in keys {
            let closed = async {
                let ticket = self
                    .begin_drain_checkout(drain, &key)
                    .map_err(WriterDrainFailure::Unlocalized)?;
                let _passive = self.retire_passive_checkpoints(key.chat_id()).await;
                let _readers = self.retire_activity_readers(key.chat_id()).await;
                let (ticket, entry) =
                    self.take_reserved_writer_classified(ticket)
                        .await
                        .map_err(|failure| match failure {
                            CheckoutTakeFailure::Custody(error) => {
                                WriterDrainFailure::Close(error.into())
                            }
                            CheckoutTakeFailure::Other(error) => {
                                WriterDrainFailure::Unlocalized(error.into())
                            }
                        })?;
                let staging = CloseStaging::for_retained(drain.cleans_staging(&key));
                self.close_taken_writer(opener, key.clone(), &ticket, entry, staging)
                    .await
                    .map_err(WriterDrainFailure::Close)
            }
            .await;
            if let Err(failure) = closed {
                let error = match &failure {
                    WriterDrainFailure::Unlocalized(error) | WriterDrainFailure::Close(error) => {
                        error
                    }
                };
                LOGGER.error(&format!(
                    "Ledger writer drain failed for {}: {error}",
                    key.chat_id(),
                ));
                if result.is_ok()
                    || matches!(failure, WriterDrainFailure::Unlocalized(_))
                        && matches!(result, Err(WriterDrainFailure::Close(_)))
                {
                    result = Err(failure);
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use garcon_base::errors::DiagnosticError;

    use super::*;
    use crate::store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKeyError, LedgerPin, PinAcquireError,
        WritablePinError, close_tests::hold_statement,
    };
    use crate::{
        blocking_store::CloseOutcome, errors::LedgerCodecError, service::TranscriptLedgerService,
    };

    const WAIT: Duration = Duration::from_secs(5);

    async fn pinned_shutdown_writer() -> (
        tempfile::TempDir,
        Rc<TranscriptLedgerStore>,
        LedgerKey,
        LedgerPin,
    ) {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
                .unwrap(),
        );
        let key = store.register_chat_key("shutdown").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        (root, store, key, pin)
    }

    #[tokio::test]
    async fn managed_shutdown_survives_a_dropped_observer_and_joins_physical_close() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (root, store, key, pin) = pinned_shutdown_writer().await;
                let wal = root.path().join("shutdown/ledger-v4.sqlite-wal");
                assert!(wal.is_file());
                let ticket = store
                    .reserve_staging_checkout(&key, &pin)
                    .unwrap()
                    .ok()
                    .unwrap();
                drop(pin);
                let entry = store.take_entry(&ticket).unwrap().unwrap();
                let ledger = TranscriptLedgerService::new(store.clone(), Default::default());

                let mut first = Box::pin(ledger.drain_managed_for_shutdown());
                assert!(futures::poll!(&mut first).is_pending());
                let sealed = store.capture_chat_key(key.chat_id()).unwrap_err();
                assert!(matches!(
                    sealed,
                    LedgerKeyError::Admission(LedgerAdmissionError::Sealed)
                ));
                let erased: Box<dyn std::error::Error> = sealed.into();
                assert_eq!(erased.downcast_ref(), Some(&LedgerAdmissionError::Sealed));
                for refused in [
                    store.capture_chat_key("../synthetic"),
                    store.register_chat_key("../synthetic"),
                ] {
                    let invalid = refused.unwrap_err();
                    assert!(matches!(invalid, LedgerKeyError::InvalidDirectoryName(_)));
                    assert_eq!(
                        invalid.to_string(),
                        "Chat ID is not a safe ledger directory name"
                    );
                    let erased: Box<dyn std::error::Error> = invalid.into();
                    let codec = erased.downcast_ref::<LedgerCodecError>().unwrap();
                    assert_eq!(codec.diagnostic_metadata().name, "TypeError");
                    assert_eq!(
                        erased.to_string(),
                        "Chat ID is not a safe ledger directory name"
                    );
                }
                drop(first);

                let mut second = Box::pin(store.close_managed_for_shutdown());
                let status = futures::poll!(&mut second);
                assert!(
                    status.is_pending(),
                    "second shutdown observer must wait for the held writer: {status:?}"
                );
                assert!(wal.is_file());
                drop(second);
                store.finish_return(ticket, entry, Ok(())).unwrap();
                tokio::time::timeout(WAIT, async {
                    while wal.exists() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .expect("the writer did not close without a shutdown observer");
                tokio::time::timeout(WAIT, store.close_managed_for_shutdown())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(store.state.borrow().connections.entries.is_empty());
                tokio::time::timeout(WAIT, ledger.drain_managed_for_shutdown())
                    .await
                    .unwrap()
                    .unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_shutdown_replays_the_failed_physical_drain() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, store, key, pin) = pinned_shutdown_writer().await;
                let statement = hold_statement(&store, key.chat_id());
                drop(pin);
                let first = tokio::time::timeout(WAIT, store.close_managed_for_shutdown())
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(
                    first
                        .source()
                        .is_some_and(|cause| cause.is::<crate::sqlite_operations::SqliteError>())
                );
                drop(statement);
                let second = tokio::time::timeout(WAIT, store.close_managed_for_shutdown())
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(std::ptr::eq(
                    first.source().unwrap(),
                    second.source().unwrap()
                ));
                let entry = store
                    .state
                    .borrow_mut()
                    .connections
                    .failed_close
                    .shift_remove(key.chat_id())
                    .unwrap();
                let opener = store.opener();
                assert!(matches!(
                    opener.close_off_loop(key, entry).outcome().await,
                    CloseOutcome::Closed | CloseOutcome::ClosedCheckpointFailed(_)
                ));
            })
            .await;
    }

    #[tokio::test]
    async fn managed_shutdown_does_not_cache_a_busy_reset_as_its_terminal_result() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, store, key, pin) = pinned_shutdown_writer().await;
                let mut reset = Box::pin(store.reset_managed());
                assert!(futures::poll!(&mut reset).is_pending());
                let busy = store.close_managed_for_shutdown().await.unwrap_err();
                assert_eq!(
                    busy.downcast_ref(),
                    Some(&LedgerAdmissionError::CheckoutBusy)
                );
                drop(pin);
                tokio::time::timeout(WAIT, reset).await.unwrap().unwrap();
                let fresh = store.capture_chat_key(key.chat_id()).unwrap();
                assert_ne!(fresh, key);
                drop(store.ensure_open_pinned(&fresh).await.unwrap());
                tokio::time::timeout(WAIT, store.close_managed_for_shutdown())
                    .await
                    .unwrap()
                    .unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_retirement_discards_abandoned_staging_before_closing() {
        use crate::{
            contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
            store::StageViewInput,
        };
        tokio::task::LocalSet::new()
            .run_until(async {
                for (mode, prospective) in [
                    (None, false),
                    (Some(DrainMode::Reset), false),
                    (Some(DrainMode::Shutdown), false),
                    (Some(DrainMode::Shutdown), true),
                ] {
                    let root = tempfile::tempdir().unwrap();
                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            root.path().to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    let chat = "retiring";
                    let prospect = if prospective {
                        Some(store.reserve_prospective_chat(chat).await.unwrap())
                    } else {
                        None
                    };
                    let key = match &prospect {
                        Some(prospect) => prospect.key().clone(),
                        None => store.register_chat_key(chat).unwrap(),
                    };
                    let pin = store.ensure_open_pinned(&key).await.unwrap();
                    let row = LedgerRowDraft {
                        at: "2026-01-01T00:00:00.000Z".into(),
                        provider_meta: None,
                        data: LedgerRowData::Notice {
                            message: "Synthetic staging fixture".into(),
                            detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
                        },
                    };
                    let current = store
                        .initialize_current_view(
                            chat,
                            InitializeViewInput {
                                view_id: None,
                                content_start_ordinal: 1,
                                rows: std::slice::from_ref(&row),
                            },
                        )
                        .unwrap();
                    drop(pin);
                    let staged = store
                        .stage_view_for_key(
                            &key,
                            &current.view_id,
                            StageViewInput {
                                view_id: transcript_view_id("abandoned").unwrap(),
                                content_start_ordinal: 1,
                                rows: &[row],
                            },
                            None,
                        )
                        .await
                        .unwrap();
                    let pin = store.pin_installed(&key).unwrap();
                    drop(prospect);
                    let mut closing = std::pin::pin!(async {
                        match mode {
                            None => store.close_managed_chat(&key).await,
                            Some(DrainMode::Reset) => store.reset_managed().await,
                            Some(DrainMode::Shutdown) => store.close_managed_for_shutdown().await,
                        }
                    });
                    assert!(futures::poll!(&mut closing).is_pending());
                    drop(staged);
                    tokio::task::yield_now().await;
                    drop(pin);
                    tokio::time::timeout(std::time::Duration::from_secs(5), closing)
                        .await
                        .unwrap()
                        .unwrap();
                    let db = rusqlite::Connection::open_with_flags(
                        root.path().join(chat).join("ledger-v4.sqlite"),
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )
                    .unwrap();
                    let counts: (i64, i64) = db
                        .query_row(
                            "SELECT (SELECT count(*) FROM transcript_views),
                                (SELECT count(*) FROM transcript_rows)",
                            [],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .unwrap();
                    assert_eq!(counts, (1, 1), "retirement left the abandoned view or rows");
                }
            })
            .await;
    }

    #[tokio::test]
    async fn idle_eviction_truncates_the_wal_without_waiting_for_a_held_reader() {
        use crate::contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft};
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
                let chat = "idle";
                let database = root.path().join(chat).join("ledger-v4.sqlite");
                let wal = database.with_file_name("ledger-v4.sqlite-wal");
                let wal_bytes = || std::fs::metadata(&wal).map_or(0, |file| file.len());
                let rows = |db: &rusqlite::Connection| -> i64 {
                    db.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                        .unwrap()
                };
                let row = LedgerRowDraft {
                    at: "2026-01-01T00:00:00.000Z".into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: "Synthetic idle fixture".into(),
                        detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
                    },
                };
                let key = store.register_chat_key(chat).unwrap();
                let pin = store.ensure_open_pinned(&key).await.unwrap();
                let view = store
                    .initialize_current_view(
                        chat,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: std::slice::from_ref(&row),
                        },
                    )
                    .unwrap();
                let observer = rusqlite::Connection::open(&database).unwrap();
                assert_eq!(rows(&observer), 1);
                drop(pin);
                assert!(wal_bytes() > 0);
                tokio::time::timeout(WAIT, store.evict_if_idle(&key))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(store.state.borrow().connections.entries.is_empty());
                assert!(wal.is_file());
                assert_eq!(wal_bytes(), 0);

                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                store.append(chat, &view.view_id, &[row]).unwrap();
                let reader = rusqlite::Connection::open(&database).unwrap();
                reader
                    .execute_batch("BEGIN; SELECT id FROM transcript_rows")
                    .unwrap();
                drop(pin);
                let held = wal_bytes();
                assert!(held > 0);
                tokio::time::timeout(Duration::from_secs(2), store.evict_if_idle(&key))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(store.state.borrow().connections.entries.is_empty());
                assert_eq!(wal_bytes(), held);
                drop(reader);

                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let pragmas = store
                    .read(chat, |entry| {
                        let get = |name| {
                            entry
                                .db
                                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                        };
                        Ok((
                            get("busy_timeout")?,
                            get("wal_autocheckpoint")?,
                            get("journal_size_limit")?,
                        ))
                    })
                    .unwrap();
                assert_eq!(pragmas, (0, 0, -1));
                assert_eq!(rows(&observer), 2);
                drop(pin);
                drop(observer);
                store.close_managed_for_shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_close_distinguishes_passive_failure_from_physical_refusal() {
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
                let chat = "close-diagnostics";
                let key = store.register_chat_key(chat).unwrap();
                let pin = store.ensure_open_pinned(&key).await.unwrap();
                let view = store
                    .initialize_current_view(
                        chat,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                store
                    .read(chat, |entry| {
                        entry.db.execute_batch("BEGIN IMMEDIATE")?;
                        assert!(
                            entry
                                .db
                                .execute_batch("PRAGMA wal_checkpoint(PASSIVE)")
                                .is_err()
                        );
                        Ok(())
                    })
                    .unwrap();
                drop(pin);
                store.close_managed_chat(&key).await.unwrap();

                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                assert_eq!(
                    store.current_view_for_pin(&key, &pin).unwrap(),
                    Some(view.clone())
                );
                let statement = hold_statement(&store, chat);
                drop(pin);
                let refusal = store.close_managed_chat(&key).await.unwrap_err();
                assert!(refusal.is::<crate::sqlite_operations::SqliteError>());
                assert!(store.probe_existing_pinned(&key).await.is_err());
                drop(statement);
                store.close_managed_chat(&key).await.unwrap();
                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                assert_eq!(store.current_view_for_pin(&key, &pin).unwrap(), Some(view));
                drop(pin);
                store.close_managed_for_shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_reset_reopens_only_the_writer_that_physically_closed() {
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
                let failed = store.register_chat_key("failed").unwrap();
                let healthy = store.register_chat_key("healthy").unwrap();
                let pin = store.ensure_open_pinned(&failed).await.unwrap();
                let statement = hold_statement(&store, failed.chat_id());
                drop(pin);
                drop(store.ensure_open_pinned(&healthy).await.unwrap());

                let error = store.reset_managed().await.unwrap_err();
                assert!(error.is::<crate::sqlite_operations::SqliteError>());
                assert!(store.probe_existing_pinned(&failed).await.is_err());
                assert!(store.probe_existing_pinned(&healthy).await.is_err());
                let fresh = store.capture_chat_key(healthy.chat_id()).unwrap();
                assert!(fresh != healthy);
                drop(store.ensure_open_pinned(&fresh).await.unwrap());

                drop(statement);
                store.close_managed_chat(&failed).await.unwrap();
                assert!(matches!(
                    store.ensure_open_pinned(&failed).await,
                    Err(WritablePinError::Acquire(PinAcquireError::Admission(
                        LedgerAdmissionError::Retired
                    )))
                ));
                let retry = store.capture_chat_key(failed.chat_id()).unwrap();
                assert!(failed != retry);
                drop(store.ensure_open_pinned(&retry).await.unwrap());
                store.close_managed_for_shutdown().await.unwrap();
            })
            .await;
    }
}
