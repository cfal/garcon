//! Synchronous seeding, whole-view reads and writer custody shortcuts for
//! tests. Serving paths stage views through `seed_current_view`, read in
//! bounded pages and retire writers through the ledger service instead.

use std::rc::Rc;

use rusqlite::params;

use crate::{
    contracts::{LedgerCheckpoint, LedgerRow, TranscriptView, TranscriptViewStatus},
    errors::LedgerError,
    input_composition::ResendCache,
    sqlite_operations::{
        LedgerResult, as_error, bind_ordinal, run_transaction, with_warm_writer_io,
    },
    staging_views::{encode_drafts, encoded_payload_bytes, insert_encoded_rows, materialize_rows},
};

use super::{
    InitializeViewInput, LedgerPin, ManagedStagedView, StageViewInput, TranscriptLedgerStore,
    TranscriptLedgerStoreOptions,
    read_pages::{STORED_COLUMNS, read_rows},
    require_current, validate_content_start_ordinal,
};

impl TranscriptLedgerStore {
    /// Seeds one chat in a short-lived store and closes it, leaving the ledger
    /// on disk as a previous process would.
    pub async fn seed_on_disk_for_test(
        root_directory: &str,
        options: TranscriptLedgerStoreOptions,
        chat_id: &str,
        input: InitializeViewInput<'_>,
    ) -> LedgerResult<TranscriptView> {
        tokio::task::LocalSet::new()
            .run_until(async {
                let store = Rc::new(Self::new_managed(root_directory, options)?);
                let view = store
                    .with_pin_for_test(chat_id, |pinned| {
                        pinned.initialize_current_view(chat_id, input)
                    })
                    .await?;
                store.close_for_test().await?;
                Ok(view)
            })
            .await
    }

    /// Seeds a current view in one transaction under a pin the caller holds.
    pub fn initialize_current_view(
        &self,
        chat_id: &str,
        input: InitializeViewInput<'_>,
    ) -> LedgerResult<TranscriptView> {
        validate_content_start_ordinal(input.content_start_ordinal, input.rows.len())?;
        let view_id = match input.view_id {
            Some(view_id) => view_id,
            None => (self.create_view_id)()?,
        };
        let encoded = encode_drafts(input.rows)?;
        let rows = materialize_rows(&view_id, &encoded, 1)?;
        self.write(chat_id, |entry| {
            if let Some(current) = &entry.current {
                return Ok(current.clone());
            }
            let created_at = (self.now)()?;
            with_warm_writer_io(entry, || {
                run_transaction(&entry.db, || {
                    entry
                        .db
                        .prepare_cached(
                            "
          INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
          VALUES (?, 'current', ?, ?)
        ",
                        )
                        .map_err(as_error)?
                        .execute(params![
                            view_id.as_str(),
                            created_at,
                            bind_ordinal(input.content_start_ordinal)
                        ])
                        .map_err(as_error)?;
                    insert_encoded_rows(&entry.db, &view_id, &encoded, 1)
                })
            })?;
            let view = TranscriptView {
                view_id,
                status: TranscriptViewStatus::Current,
                created_at,
                content_start_ordinal: input.content_start_ordinal,
            };
            entry.current = Some(view.clone());
            entry.next_ordinal = input.rows.len() as u64 + 1;
            let mut cache = ResendCache::new_view(&view.view_id);
            cache.record(&view.view_id, &rows);
            *entry.memory.resend.get_mut() = cache;
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(view)
        })
    }

    /// Reads every row of the current view.
    pub fn current_rows(&self, chat_id: &str) -> LedgerResult<Vec<LedgerRow>> {
        self.read(chat_id, |entry| {
            let view = require_current(entry)?;
            let sql = format!(
                "SELECT {STORED_COLUMNS} FROM transcript_rows WHERE view_id = ? ORDER BY ordinal"
            );
            read_rows(&entry.db, &sql, [view.view_id.as_str()])
        })
    }

    /// Registers the chat if needed and holds its installed writer.
    pub async fn pin_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<LedgerPin> {
        let key = self.register_chat_key(chat_id)?;
        self.ensure_open_pinned(&key).await
    }

    /// Closes every writer and seals the store, as controller shutdown does.
    pub async fn close_for_test(self: &Rc<Self>) -> LedgerResult<()> {
        self.close_managed_for_shutdown().await
    }

    /// Registers the chat and seeds its first view through the production path.
    pub async fn seed_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
        input: InitializeViewInput<'_>,
    ) -> LedgerResult<TranscriptView> {
        let key = self.register_chat_key(chat_id)?;
        self.seed_current_view(&key, input).await
    }

    /// Stages a replacement for the chat's current view through the production path.
    pub async fn stage_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
        input: StageViewInput<'_>,
    ) -> LedgerResult<ManagedStagedView> {
        let key = self.capture_chat_key(chat_id)?;
        let current = {
            let pin = self.ensure_open_pinned(&key).await?;
            self.current_view_for_pin(&key, &pin)?.ok_or_else(|| {
                LedgerError::ViewNotInitialized {
                    chat_id: chat_id.into(),
                }
            })?
        };
        self.stage_view_for_key(&key, &current.view_id, input, None)
            .await
    }

    /// Retires the chat's writer as an explicit close does.
    pub async fn close_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<()> {
        let key = self.capture_chat_key(chat_id)?;
        self.close_managed_chat(&key).await
    }

    /// Deletes the chat's ledger as a registry deletion does.
    pub async fn delete_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<()> {
        let key = self.capture_chat_key(chat_id)?;
        self.delete_chat(&key).await
    }

    /// Reads the current view without creating a ledger that does not exist.
    /// A retired incarnation was deleted, so it has no view either.
    pub async fn probe_current_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
    ) -> LedgerResult<Option<TranscriptView>> {
        let key = match self.register_chat_key(chat_id) {
            Err(error) if error.downcast_ref() == Some(&super::LedgerAdmissionError::Retired) => {
                return Ok(None);
            }
            key => key?,
        };
        match self.probe_existing_pinned(&key).await? {
            Some(pin) => self.current_view_for_pin(&key, &pin),
            None => Ok(None),
        }
    }

    /// Runs synchronous reads or writes under a pin released before returning.
    pub async fn with_pin_for_test<T>(
        self: &Rc<Self>,
        chat_id: &str,
        work: impl FnOnce(&Self) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        let _pin = self.pin_chat_for_test(chat_id).await?;
        work(self)
    }

    /// Runs synchronous reads or writes under a pin on the chat's already
    /// installed writer, for callers that cannot await.
    pub fn with_installed_pin_for_test<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&Self) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        let _pin = self.pin_installed(&self.capture_chat_key(chat_id)?)?;
        work(self)
    }

    /// Checkpoints the chat's current head as a full handoff does.
    pub async fn checkpoint_for_test(
        self: &Rc<Self>,
        chat_id: &str,
    ) -> LedgerResult<LedgerCheckpoint> {
        let key = self.capture_chat_key(chat_id)?;
        let head = self
            .with_pin_for_test(chat_id, |store| store.high_watermark(chat_id))
            .await?;
        self.checkpoint_managed_for_handoff(&key, head).await
    }

    /// Stages a replacement and installs it as current without service notifications.
    pub async fn replace_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
        input: StageViewInput<'_>,
    ) -> LedgerResult<TranscriptView> {
        let mut staged = self.stage_view_for_test(chat_id, input).await?;
        let pin = self.pin_chat_for_test(chat_id).await?;
        self.replace_managed_current_view(&mut staged, &pin)
    }
}
