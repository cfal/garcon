use std::collections::HashSet;

use garcon_base::{
    event_loop::yield_to_event_loop,
    panic_containment::{contain_sync, test_fault},
};

use crate::{
    blocking_store::OpenFailure,
    connection_entry::LedgerDatabase,
    connection_setup::{rehydrate_checked_out_connection, restore_checked_out_writer},
    failure_fences::{ReadFence, StagedWriteError, staged_write_error},
    ledger_v4::{corrupt_storage, validated_next_ordinal},
    sqlite_operations::{run_transaction, with_warm_writer_io},
    staging_views::{Batch, delete_staging_batch, warn_staging_cleanup_deferred},
};

use super::{
    super::{LOGGER, LedgerPin, TranscriptReadSignal},
    *,
};

#[must_use = "dropping an unpromoted staging receipt schedules keyed rollback"]
pub struct ManagedStagedView {
    stage: Option<Stage>,
    resend: Option<Box<ResendCache>>,
}

struct Stage {
    store: Rc<TranscriptLedgerStore>,
    key: LedgerKey,
    view: TranscriptView,
    source: Option<TranscriptViewId>,
    generation: u64,
}

type BatchOutcome<T> = LedgerResult<(T, Option<usize>)>;

impl Drop for ManagedStagedView {
    fn drop(&mut self) {
        if let Some(stage) = self.stage.take() {
            stage.spawn_discard();
        }
    }
}

impl ManagedStagedView {
    pub(crate) fn replacement_source(
        &self,
        store: &Rc<TranscriptLedgerStore>,
        pin: &LedgerPin,
    ) -> LedgerResult<(&LedgerKey, &TranscriptViewId)> {
        let stage = self.stage()?;
        if !Rc::ptr_eq(store, &stage.store) {
            return Err(LedgerAdmissionError::Retired.into());
        }
        stage.check()?;
        stage.check_source(pin)?;
        let source = stage
            .source
            .as_ref()
            .ok_or_else(|| LedgerError::Schema("Missing replacement source view".into()))?;
        Ok((&stage.key, source))
    }

    fn stage(&self) -> LedgerResult<&Stage> {
        self.stage.as_ref().ok_or_else(|| {
            LedgerError::Schema("Transcript staging receipt was already settled".into()).into()
        })
    }

    fn disarm(&mut self) {
        if let Some(stage) = self.stage.take() {
            stage.release();
        }
    }
}

impl Stage {
    fn check(&self) -> LedgerResult<()> {
        self.store.require_staging_authority(&self.key)?;
        self.store
            .staging
            .assert_generation(self.key.chat_id(), self.generation)
    }

    fn check_source(&self, pin: &LedgerPin) -> LedgerResult<()> {
        if let Some(source) = &self.source {
            let current = self.store.current_view_for_pin(&self.key, pin)?;
            if let Some(current) = current {
                if &current.view_id == source {
                    return Ok(());
                }
                return Err(LedgerError::StaleView {
                    chat_id: self.key.chat_id().into(),
                    requested_view_id: source.to_string(),
                    current_view_id: current.view_id.to_string(),
                }
                .into());
            }
            return Err(LedgerError::ViewNotInitialized {
                chat_id: self.key.chat_id().into(),
            }
            .into());
        }
        Ok(())
    }

    fn release(&self) {
        let staging = &self.store.staging;
        if staging.generation(self.key.chat_id()) == self.generation {
            staging.release(self.key.chat_id(), &self.view.view_id);
        }
    }

    fn spawn_discard(self) -> tokio::task::JoinHandle<()> {
        let store = self.store.clone();
        store.lifecycle_tasks().spawn_local(async move {
            let result = self.discard().await;
            self.release();
            if let Err(error) = result
                && !matches!(
                    error.downcast_ref(),
                    Some(
                        LedgerAdmissionError::Retired
                            | LedgerAdmissionError::Sealed
                            | LedgerAdmissionError::CheckoutBusy
                    )
                )
                && !matches!(
                    error.downcast_ref(),
                    Some(LedgerError::BulkOperationAbandoned { .. })
                )
            {
                warn_staging_cleanup_deferred(
                    &*LOGGER,
                    self.key.chat_id(),
                    &self.view.view_id,
                    error.as_ref(),
                );
            }
        })
    }

    async fn discard(&self) -> LedgerResult<()> {
        loop {
            let result = self
                .run_batch(None, &|| Ok(()), |entry, view| {
                    test_fault::reach_blocking(
                        fault_points::DELETE_STAGING_BATCH,
                        &entry.directory,
                    );
                    delete_staging_batch(&entry.db, view)
                })
                .await?;
            if result.unwrap_or(true) {
                return Ok(());
            }
            yield_to_event_loop().await;
        }
    }

    async fn insert(
        &self,
        rows: &[LedgerRowDraft],
        signal: Option<TranscriptReadSignal<'_>>,
        check: &impl Fn() -> LedgerResult<()>,
    ) -> LedgerResult<ResendCache> {
        let mut client_ids = HashSet::new();
        let mut cursor = 0;
        let mut resend = ResendCache::new_view(&self.view.view_id);
        let staged_next_ordinal = rows.len() as u64 + 1;
        while cursor < rows.len() {
            check_work(signal, check)?;
            let batch = Batch::encode(&self.view.view_id, rows, &mut cursor, &mut client_ids)?;
            let last = cursor >= rows.len();
            resend = self
                .run_batch(signal, check, move |database, view| {
                    let inserted = batch.insert(database, view, resend)?;
                    if last
                        && validated_next_ordinal(database.db, view.as_str())?
                            != staged_next_ordinal
                    {
                        return Err(corrupt_storage(
                            "A staged transcript view does not end where its batches did",
                        ));
                    }
                    Ok(inserted)
                })
                .await?
                .ok_or_else(|| self.abandoned())?;
        }
        Ok(resend)
    }

    async fn run_batch<T: Send + 'static>(
        &self,
        signal: Option<TranscriptReadSignal<'_>>,
        check: &impl Fn() -> LedgerResult<()>,
        sql: impl FnOnce(LedgerDatabase<'_>, &TranscriptViewId) -> BatchOutcome<T> + Send + 'static,
    ) -> LedgerResult<Option<T>> {
        let store = &self.store;
        let ticket = loop {
            self.check()?;
            check_work(signal, check)?;
            let Some(pin) = until_cancelled(signal, store.probe_existing_pinned(&self.key)).await?
            else {
                return Ok(None);
            };
            self.check()?;
            check_work(signal, check)?;
            self.check_source(&pin)?;
            let reservation = store.reserve_staging_checkout(&self.key, &pin)?;
            drop(pin);
            match reservation {
                Ok(ticket) => break ticket,
                Err(changed) => {
                    until_cancelled(signal, async {
                        changed.notified().await;
                        Ok(())
                    })
                    .await?;
                }
            }
        };
        let entry = match async {
            store.wait_checkout(&ticket).await?;
            self.check()?;
            check_work(signal, check)?;
            store.take_entry(&ticket)
        }
        .await
        {
            Ok(Some(entry)) => entry,
            Err(error) => {
                let _ = store.cancel_checkout(ticket);
                return Err(error);
            }
            Ok(None) => {
                let _ = store.cancel_checkout(ticket);
                return Err(self.abandoned());
            }
        };

        let store = store.clone();
        let view = self.view.view_id.clone();
        let job = tokio::task::spawn_blocking(move || {
            let mut entry = entry;
            let result = match contain_sync("ledger.staging.batch", || sql(entry.database(), &view))
            {
                Ok(result) => result.map_err(|error| {
                    staged_write_error(&mut entry, error, rehydrate_checked_out_connection)
                }),
                Err(report) => {
                    report.log(&*LOGGER, "Ledger staging batch panicked");
                    Err(StagedWriteError::Storage {
                        cause: OpenFailure::capture("Transcript staging batch panicked".into()),
                        read: ReadFence::SameCause,
                    })
                }
            };
            entry.refresh_freelist();
            let restored =
                restore_checked_out_writer(&entry.db).map_err(|cause| StagedWriteError::Storage {
                    cause,
                    read: ReadFence::SameCause,
                });
            (entry, restored.and(result))
        });
        store
            .lifecycle_tasks()
            .spawn_local({
                let store = store.clone();
                let key = self.key.clone();
                async move {
                    match job.await {
                        Ok((mut entry, result)) => {
                            let mut due = None;
                            let result = result.map(|(value, committed_bytes)| {
                                if let Some(bytes) = committed_bytes {
                                    TranscriptLedgerStore::record_checkpoint_commit(
                                        &mut entry,
                                        || bytes,
                                    );
                                    if store.require_staging_authority(&key).is_ok() {
                                        due = store.take_due_checkpoint(&mut entry);
                                    }
                                }
                                value
                            });
                            let value = store.finish_fenced_return(ticket, entry, result)?;
                            store.schedule_passive_checkpoint(due);
                            Ok(Some(value))
                        }
                        Err(error) => store.finish_return_lost(ticket, error).map(|()| None),
                    }
                }
            })
            .await?
    }

    fn abandoned(&self) -> Box<dyn std::error::Error> {
        LedgerError::BulkOperationAbandoned {
            chat_id: self.key.chat_id().into(),
        }
        .into()
    }
}

impl TranscriptLedgerStore {
    fn begin_managed_stage(
        self: &Rc<Self>,
        key: &LedgerKey,
        source: Option<TranscriptViewId>,
        view_id: TranscriptViewId,
        content_start_ordinal: u64,
    ) -> LedgerResult<ManagedStagedView> {
        let created_at = (self.now)()?;
        self.staging.begin(
            self,
            key.chat_id(),
            &view_id,
            content_start_ordinal,
            &created_at,
        )?;
        Ok(ManagedStagedView {
            resend: None,
            stage: Some(Stage {
                store: self.clone(),
                key: key.clone(),
                view: TranscriptView {
                    view_id,
                    status: TranscriptViewStatus::Staging,
                    created_at,
                    content_start_ordinal,
                },
                source,
                generation: self.staging.generation(key.chat_id()),
            }),
        })
    }

    pub(crate) async fn seed_managed_with(
        self: &Rc<Self>,
        key: &LedgerKey,
        input: InitializeViewInput<'_>,
        signal: Option<TranscriptReadSignal<'_>>,
        check: impl Fn() -> LedgerResult<()>,
        settled: impl FnOnce(&LedgerPin, &TranscriptView, bool) -> LedgerResult<()>,
    ) -> LedgerResult<TranscriptView> {
        validate_content_start_ordinal(input.content_start_ordinal, input.rows.len())?;
        check_work(signal, &check)?;
        self.require_staging_authority(key)?;
        let small = self.staging.fits_one_transaction(input.rows);
        let requested_view = match input.view_id {
            Some(view) => view,
            None => self.new_view_id()?,
        };
        let pin = until_cancelled(signal, self.ensure_open_pinned(key)).await?;
        check_work(signal, &check)?;
        if self.current_view_for_pin(key, &pin)?.is_some() {
            drop(pin);
            if small {
                let mut cursor = 0;
                let mut ids = HashSet::new();
                while cursor < input.rows.len() {
                    Batch::encode(&requested_view, input.rows, &mut cursor, &mut ids)?;
                    if cursor < input.rows.len() {
                        yield_to_event_loop().await;
                        check_work(signal, &check)?;
                        self.require_staging_authority(key)?;
                    }
                }
            }
            let pin = until_cancelled(signal, self.probe_existing_pinned(key))
                .await?
                .ok_or_else(|| LedgerError::ViewNotInitialized {
                    chat_id: key.chat_id().into(),
                })?;
            check_work(signal, &check)?;
            let current = self.current_view_for_pin(key, &pin)?.ok_or_else(|| {
                LedgerError::ViewNotInitialized {
                    chat_id: key.chat_id().into(),
                }
            })?;
            settled(&pin, &current, false)?;
            return Ok(current);
        }

        let mut receipt =
            self.begin_managed_stage(key, None, requested_view, input.content_start_ordinal)?;
        drop(pin);
        let resend = receipt.stage()?.insert(input.rows, signal, &check).await?;
        let stage = receipt.stage()?;
        let pin = until_cancelled(signal, self.probe_existing_pinned(key))
            .await?
            .ok_or_else(|| stage.abandoned())?;
        stage.check()?;
        check_work(signal, &check)?;
        if let Some(current) = self.current_view_for_pin(key, &pin)? {
            settled(&pin, &current, false)?;
            return Ok(current);
        }
        let mut promoted = stage.view.clone();
        promoted.status = TranscriptViewStatus::Current;
        self.write(key.chat_id(), |entry| {
            with_warm_writer_io(entry, || {
                run_transaction(&entry.db, || {
                    promote_staging_view(&entry.db, &promoted.view_id)
                })
            })?;
            entry.current = Some(promoted.clone());
            entry.next_ordinal = input.rows.len() as u64 + 1;
            entry.refresh_maintenance();
            *entry.memory.resend.get_mut() = resend;
            Self::record_checkpoint_commit(entry, || 0);
            Ok(())
        })?;
        receipt.disarm();
        settled(&pin, &promoted, true)?;
        Ok(promoted)
    }

    pub async fn stage_view_for_key(
        self: &Rc<Self>,
        key: &LedgerKey,
        expected_source: &TranscriptViewId,
        input: StageViewInput<'_>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<ManagedStagedView> {
        validate_content_start_ordinal(input.content_start_ordinal, input.rows.len())?;
        self.require_staging_authority(key)?;
        let pin = until_cancelled(signal, self.probe_existing_writable_pinned(key))
            .await?
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: key.chat_id().into(),
            })?;
        check_work(signal, &|| Ok(()))?;
        self.read(key.chat_id(), |entry| {
            assert_current(entry, expected_source).map(|_| ())
        })?;
        let mut receipt = self.begin_managed_stage(
            key,
            Some(expected_source.clone()),
            input.view_id,
            input.content_start_ordinal,
        )?;
        drop(pin);
        let resend = receipt
            .stage()?
            .insert(input.rows, signal, &|| Ok(()))
            .await?;
        receipt.resend = Some(Box::new(resend));
        receipt.stage()?.check()?;
        check_work(signal, &|| Ok(()))?;
        Ok(receipt)
    }

    pub(crate) fn replace_managed_current_view(
        self: &Rc<Self>,
        staged: &mut ManagedStagedView,
        pin: &LedgerPin,
    ) -> LedgerResult<TranscriptView> {
        self.replace_and_schedule_obsolete_view_cleanup(staged, pin)
            .map(|(current, _cleanup)| current)
    }

    pub(in crate::store) fn replace_and_schedule_obsolete_view_cleanup(
        self: &Rc<Self>,
        staged: &mut ManagedStagedView,
        pin: &LedgerPin,
    ) -> LedgerResult<(TranscriptView, tokio::task::JoinHandle<()>)> {
        let source = staged.replacement_source(self, pin)?.1.clone();
        let ManagedStagedView { stage, resend } = staged;
        let stage = stage.as_ref().ok_or_else(|| {
            LedgerError::Schema("Transcript staging receipt was already settled".into())
        })?;
        let current = match self.promote_replacement(
            stage.key.chat_id(),
            &source,
            &stage.view.view_id,
            resend,
        ) {
            Ok(current) => current,
            Err(failure) => match self.current_view_for_pin(&stage.key, pin)? {
                Some(current) if current.view_id == stage.view.view_id => current,
                _ => return Err(failure),
            },
        };
        self.staging.retain(stage.key.chat_id(), &source);
        let obsolete = Stage {
            store: self.clone(),
            key: stage.key.clone(),
            view: TranscriptView {
                view_id: source.clone(),
                ..stage.view.clone()
            },
            source: Some(current.view_id.clone()),
            generation: stage.generation,
        };
        staged.disarm();
        Ok((current, obsolete.spawn_discard()))
    }

    pub async fn discard_managed_staging_view(&self, mut staged: ManagedStagedView) {
        if let Some(stage) = staged.stage.take() {
            let _ = stage.spawn_discard().await;
        }
    }
}

fn check_work(
    signal: Option<TranscriptReadSignal<'_>>,
    check: &impl Fn() -> LedgerResult<()>,
) -> LedgerResult<()> {
    if let Some(signal) = signal {
        signal.check()?;
    }
    check()
}

async fn until_cancelled<T>(
    signal: Option<TranscriptReadSignal<'_>>,
    work: impl Future<Output = LedgerResult<T>>,
) -> LedgerResult<T> {
    let Some(signal) = signal else {
        return work.await;
    };
    tokio::select! {
        biased;
        () = signal.token().cancelled() => Err(signal.abort_error()),
        result = work => result,
    }
}
