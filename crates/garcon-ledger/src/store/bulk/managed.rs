use std::convert::Infallible;

use garcon_base::{
    event_loop::yield_to_event_loop,
    panic_containment::{contain_sync, test_fault},
};

use crate::{
    blocking_store::OpenFailure,
    connection_entry::ConnectionEntry,
    connection_setup::{rehydrate_checked_out_connection, restore_checked_out_writer},
    failure_fences::{StagedWriteError, StoreAccessError, staged_write_error},
    fault_points,
    ledger_v4::{corrupt_storage, validated_next_ordinal},
    sqlite_operations::{run_transaction, with_warm_writer_io},
    staging_views::{
        Batches, StagingAbandoned, delete_staging_batch, warn_staging_cleanup_deferred,
    },
};

use super::{
    super::{LOGGER, LedgerPin, TranscriptReadSignal},
    seed_error::SeedError,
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

    fn stage(&self) -> Result<&Stage, LedgerError> {
        self.stage.as_ref().ok_or_else(|| {
            LedgerError::Schema("Transcript staging receipt was already settled".into())
        })
    }

    fn disarm(&mut self) {
        if let Some(stage) = self.stage.take() {
            stage.release();
        }
    }
}

impl Stage {
    fn check(&self) -> Result<(), SeedError<Infallible>> {
        self.store.require_staging_authority(&self.key)?;
        self.store
            .staging
            .assert_generation(self.key.chat_id(), self.generation)?;
        Ok(())
    }

    fn check_source(&self, pin: &LedgerPin) -> Result<(), SeedError<Infallible>> {
        if let Some(source) = &self.source {
            let current = self.store.current_view_for_pin(&self.key, pin)?;
            if let Some(current) = current {
                if &current.view_id == source {
                    return Ok(());
                }
                return Err(SeedError::StaleView {
                    chat_id: self.key.chat_id().into(),
                    requested_view_id: source.to_string(),
                    current_view_id: current.view_id.to_string(),
                });
            }
            return Err(SeedError::NotInitialized {
                chat_id: self.key.chat_id().into(),
            });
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
                .run_batch(None, &|| Ok::<(), Infallible>(()), |entry, view| {
                    test_fault::reach_blocking(
                        fault_points::DELETE_STAGING_BATCH,
                        &entry.directory,
                    );
                    delete_staging_batch(entry.database(), view)
                })
                .await?;
            if result.unwrap_or(true) {
                return Ok(());
            }
            yield_to_event_loop().await;
        }
    }

    async fn insert<E>(
        &self,
        rows: &[LedgerRowDraft],
        signal: Option<TranscriptReadSignal<'_>>,
        check: &impl Fn() -> Result<(), E>,
    ) -> Result<ResendCache, SeedError<E>> {
        let mut batches = Batches::new(rows);
        let mut resend = ResendCache::new_view(&self.view.view_id);
        let staged_next_ordinal = rows.len() as u64 + 1;
        while batches.has_more() {
            check_work(signal, check)?;
            let batch = batches
                .encode(&self.view.view_id)
                .map_err(SeedError::Draft)?;
            let last = !batches.has_more();
            resend = self
                .run_batch(signal, check, move |entry, view| {
                    let inserted = batch.insert(entry.database(), view, resend)?;
                    if last
                        && validated_next_ordinal(&entry.db, view.as_str())? != staged_next_ordinal
                    {
                        return Err(corrupt_storage(
                            "A staged transcript view does not end where its batches did",
                        )
                        .into());
                    }
                    Ok(inserted)
                })
                .await?
                .ok_or_else(|| self.abandoned())?;
        }
        Ok(resend)
    }

    async fn run_batch<T: Send + 'static, E>(
        &self,
        signal: Option<TranscriptReadSignal<'_>>,
        check: &impl Fn() -> Result<(), E>,
        sql: impl FnOnce(&ConnectionEntry, &TranscriptViewId) -> BatchOutcome<T> + Send + 'static,
    ) -> Result<Option<T>, SeedError<E>> {
        let store = &self.store;
        let ticket = loop {
            self.check().map_err(SeedError::widen)?;
            check_work(signal, check)?;
            let probe = store.probe_existing_pinned(&self.key);
            let Some(pin) = until_cancelled(signal, probe).await?? else {
                return Ok(None);
            };
            self.check().map_err(SeedError::widen)?;
            check_work(signal, check)?;
            self.check_source(&pin).map_err(SeedError::widen)?;
            let reservation = store.reserve_staging_checkout(&self.key, &pin)?;
            drop(pin);
            match reservation {
                Ok(ticket) => break ticket,
                Err(changed) => until_cancelled(signal, changed.notified()).await?,
            }
        };
        let entry = match async {
            store.wait_checkout(&ticket).await?;
            self.check().map_err(SeedError::widen)?;
            check_work(signal, check)?;
            store
                .take_entry_classified(&ticket)
                .map_err(|failure| SeedError::<E>::from(failure.into_access()))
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
                return Err(self.abandoned().into());
            }
        };

        let store = store.clone();
        let view = self.view.view_id.clone();
        let job = tokio::task::spawn_blocking(move || {
            let mut entry = entry;
            let result = match contain_sync("ledger.staging.batch", || sql(&entry, &view)) {
                Ok(result) => result.map_err(|error| {
                    staged_write_error(&mut entry, error, rehydrate_checked_out_connection)
                }),
                Err(report) => {
                    report.log(&*LOGGER, "Ledger staging batch panicked");
                    Err(StagedWriteError::same_cause(OpenFailure::capture(
                        "Transcript staging batch panicked".into(),
                    )))
                }
            };
            entry.refresh_freelist();
            let restored =
                restore_checked_out_writer(&entry.db).map_err(StagedWriteError::same_cause);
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
                                    due = store.checked_out_commit(&key, &mut entry, bytes);
                                }
                                value
                            });
                            let value = store.finish_fenced_return(ticket, entry, result)?;
                            store.schedule_passive_checkpoint(due);
                            Ok::<_, StoreAccessError<LedgerError>>(Some(value))
                        }
                        Err(error) => store
                            .finish_return_lost(ticket, error)
                            .map_err(StoreAccessError::widen),
                    }
                }
            })
            .await
            .map_err(SeedError::Lost)?
            .map_err(Into::into)
    }

    fn abandoned(&self) -> StagingAbandoned {
        StagingAbandoned {
            chat_id: self.key.chat_id().into(),
        }
    }
}

impl TranscriptLedgerStore {
    fn begin_managed_stage(
        self: &Rc<Self>,
        key: &LedgerKey,
        source: Option<TranscriptViewId>,
        view_id: TranscriptViewId,
        content_start_ordinal: u64,
    ) -> Result<ManagedStagedView, SeedError<Infallible>> {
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

    pub(crate) async fn seed_managed_with<E>(
        self: &Rc<Self>,
        key: &LedgerKey,
        input: InitializeViewInput<'_>,
        signal: Option<TranscriptReadSignal<'_>>,
        check: impl Fn() -> Result<(), E>,
        settled: impl FnOnce(&LedgerPin, &TranscriptView, bool) -> Result<(), E>,
    ) -> Result<TranscriptView, SeedError<E>> {
        validate_content_start_ordinal(input.content_start_ordinal, input.rows.len())?;
        check_work(signal, &check)?;
        self.require_staging_authority(key)?;
        let small = self.staging.fits_one_transaction(input.rows);
        let requested_view = match input.view_id {
            Some(view) => view,
            None => self.new_view_id()?,
        };
        let pin = until_cancelled(signal, self.ensure_open_pinned(key)).await??;
        check_work(signal, &check)?;
        if self.current_view_for_pin(key, &pin)?.is_some() {
            drop(pin);
            if small {
                let mut batches = Batches::new(input.rows);
                while batches.has_more() {
                    batches.encode(&requested_view).map_err(SeedError::Draft)?;
                    if batches.has_more() {
                        yield_to_event_loop().await;
                        check_work(signal, &check)?;
                        self.require_staging_authority(key)?;
                    }
                }
            }
            let not_initialized = || SeedError::NotInitialized {
                chat_id: key.chat_id().into(),
            };
            let pin = until_cancelled(signal, self.probe_existing_pinned(key))
                .await??
                .ok_or_else(not_initialized)?;
            check_work(signal, &check)?;
            let current = self
                .current_view_for_pin(key, &pin)?
                .ok_or_else(not_initialized)?;
            settled(&pin, &current, false).map_err(SeedError::Caller)?;
            return Ok(current);
        }

        let mut receipt = self
            .begin_managed_stage(key, None, requested_view, input.content_start_ordinal)
            .map_err(SeedError::widen)?;
        drop(pin);
        let resend = receipt.stage()?.insert(input.rows, signal, &check).await?;
        let stage = receipt.stage()?;
        let pin = until_cancelled(signal, self.probe_existing_pinned(key))
            .await??
            .ok_or_else(|| stage.abandoned())?;
        stage.check().map_err(SeedError::widen)?;
        check_work(signal, &check)?;
        if let Some(current) = self.current_view_for_pin(key, &pin)? {
            settled(&pin, &current, false).map_err(SeedError::Caller)?;
            return Ok(current);
        }
        let mut promoted = stage.view.clone();
        promoted.status = TranscriptViewStatus::Current;
        self.write_classified(
            key.chat_id(),
            |entry| -> Result<(), crate::sqlite_operations::StorageError> {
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
            },
        )?;
        receipt.disarm();
        settled(&pin, &promoted, true).map_err(SeedError::Caller)?;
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
            .await??
            .ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: key.chat_id().into(),
            })?;
        check_work(signal, &|| Ok::<(), Infallible>(()))?;
        self.read(key.chat_id(), |entry| {
            assert_current(entry, expected_source)
                .map(|_| ())
                .map_err(Into::into)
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
            .insert(input.rows, signal, &|| Ok::<(), Infallible>(()))
            .await?;
        receipt.resend = Some(Box::new(resend));
        receipt.stage()?.check()?;
        check_work(signal, &|| Ok::<(), Infallible>(()))?;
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

fn check_work<E>(
    signal: Option<TranscriptReadSignal<'_>>,
    check: &impl Fn() -> Result<(), E>,
) -> Result<(), SeedError<E>> {
    if let Some(signal) = signal {
        signal.check().map_err(SeedError::Aborted)?;
    }
    check().map_err(SeedError::Caller)
}

struct Cancelled(Box<dyn std::error::Error>);

impl<E> From<Cancelled> for SeedError<E> {
    fn from(Cancelled(reason): Cancelled) -> Self {
        Self::Aborted(reason)
    }
}

impl From<Cancelled> for Box<dyn std::error::Error> {
    fn from(Cancelled(reason): Cancelled) -> Self {
        reason
    }
}

async fn until_cancelled<T>(
    signal: Option<TranscriptReadSignal<'_>>,
    work: impl Future<Output = T>,
) -> Result<T, Cancelled> {
    let Some(signal) = signal else {
        return Ok(work.await);
    };
    tokio::select! {
        biased;
        () = signal.token().cancelled() => Err(Cancelled(signal.abort_error())),
        output = work => Ok(output),
    }
}
