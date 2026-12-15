use std::rc::Rc;

use garcon_js::path::native;
use rusqlite::{Connection, OpenFlags, params};

use crate::{
    blocking_store::OpenFailure,
    connection_entry::LedgerDatabase,
    connection_setup::{OFF_LOOP_BUSY_TIMEOUT, load_views, validated_current_view},
    contracts::{
        LedgerCheckpoint, LedgerRow, TranscriptView, TranscriptViewId, TranscriptViewStatus,
    },
    directories::{LedgerFormat, resolve_ledger_file},
    errors::LedgerError,
    file_stat::stat_size_if_exists,
    input_composition::ResendCache,
    sqlite_operations::{
        LedgerResult, as_error, bind_ordinal, run_transaction, with_warm_writer_io,
    },
    staging_views::{encode_drafts, encoded_payload_bytes, insert_encoded_rows, materialize_rows},
};

use super::{
    InitializeViewInput, LedgerPin, ManagedStagedView, StageViewInput, TranscriptLedgerStore,
    TranscriptLedgerStoreOptions,
    read_pages::{RowBudget, STORED_COLUMNS, read_rows, read_v4_rows},
    require_current,
    residency::ResidentView,
    validate_chat_directory_name, validate_content_start_ordinal,
};

impl TranscriptLedgerStore {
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
                    insert_encoded_rows(entry.database(), &view_id, &encoded, 1)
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
            entry
                .memory
                .maintenance
                .record_append(input.rows.len(), encoded_payload_bytes(&encoded));
            let mut cache = ResendCache::new_view(&view.view_id);
            cache.record(&view.view_id, &rows);
            *entry.memory.resend.get_mut() = cache;
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(view)
        })
        .map_err(Into::into)
    }

    pub fn current_rows(&self, chat_id: &str) -> LedgerResult<Vec<LedgerRow>> {
        self.read(chat_id, |entry| {
            let view = require_current(entry)?;
            read_view_rows(entry.database(), &view.view_id, 0, u64::MAX)
        })
    }

    pub fn seal_for_test(&self, chat_id: &str) -> LedgerResult<usize> {
        self.write(chat_id, |entry| {
            let view = require_current(entry)?.view_id.clone();
            let mut encoder = crate::blocks::BlockEncoder::new()?;
            let db = &entry.db;
            let sealed = run_transaction(db, || {
                crate::ledger_v4::seal_complete_blocks(
                    db,
                    crate::ledger_v4::require_view_seq(db, view.as_str())?,
                    &mut encoder,
                    usize::MAX,
                )
            })?;
            Ok(sealed.rows)
        })
        .map_err(Into::into)
    }

    pub async fn pin_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<LedgerPin> {
        let key = self.register_chat_key(chat_id)?;
        Ok(self.ensure_open_pinned(&key).await?)
    }

    pub async fn pin_existing_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<LedgerPin> {
        let key = self.register_chat_key(chat_id)?;
        self.probe_existing_pinned(&key).await?.ok_or_else(|| {
            LedgerError::ViewNotInitialized {
                chat_id: chat_id.into(),
            }
            .into()
        })
    }

    pub fn ledger_directory_for_test(&self, chat_id: &str) -> std::path::PathBuf {
        native::join(&[&self.state.borrow().connections.root_directory, chat_id]).into()
    }

    pub fn installed_writers_for_test(&self) -> Vec<String> {
        self.state
            .borrow()
            .connections
            .entries
            .keys()
            .cloned()
            .collect()
    }

    pub async fn close_for_test(self: &Rc<Self>) -> LedgerResult<()> {
        self.close_managed_for_shutdown().await
    }

    pub async fn seed_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
        input: InitializeViewInput<'_>,
    ) -> LedgerResult<TranscriptView> {
        let key = self.register_chat_key(chat_id)?;
        self.seed_current_view(&key, input).await
    }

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

    pub async fn close_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<()> {
        let key = self.capture_chat_key(chat_id)?;
        self.close_managed_chat(&key).await
    }

    pub fn replace_view_with_cleanup_for_test(
        self: &Rc<Self>,
        staged: &mut ManagedStagedView,
        pin: &LedgerPin,
    ) -> LedgerResult<(TranscriptView, tokio::task::JoinHandle<()>)> {
        self.replace_and_schedule_obsolete_view_cleanup(staged, pin)
    }

    pub async fn delete_chat_for_test(self: &Rc<Self>, chat_id: &str) -> LedgerResult<()> {
        let key = self.capture_chat_key(chat_id)?;
        self.delete_chat(&key).await
    }

    pub async fn probe_current_view_for_test(
        self: &Rc<Self>,
        chat_id: &str,
    ) -> LedgerResult<Option<TranscriptView>> {
        validate_chat_directory_name(chat_id)?;
        loop {
            match self.resident_view_for_test(chat_id)? {
                ResidentView::Installed(view) => return Ok(view),
                ResidentView::Settling(changed) => changed.notified().await,
                ResidentView::OnDisk => break,
            }
        }
        let directory = native::join(&[&self.state.borrow().connections.root_directory, chat_id]);
        let path = resolve_ledger_file(&directory)?.path;
        tokio::task::spawn_blocking(move || {
            read_current_view_on_disk(&path).map_err(OpenFailure::capture)
        })
        .await?
        .map_err(|failure| failure.to_error())
    }

    pub async fn with_pin_for_test<T>(
        self: &Rc<Self>,
        chat_id: &str,
        work: impl FnOnce(&Self) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        let _pin = self.pin_chat_for_test(chat_id).await?;
        work(self)
    }

    pub fn with_installed_pin_for_test<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&Self) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        let _pin = self.pin_installed(&self.capture_chat_key(chat_id)?)?;
        work(self)
    }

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

fn read_current_view_on_disk(path: &std::path::Path) -> LedgerResult<Option<TranscriptView>> {
    if stat_size_if_exists(path)?.unwrap_or(0) == 0 {
        return Ok(None);
    }
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(as_error)?;
    db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT).map_err(as_error)?;
    let current = load_views(&db).and_then(|views| validated_current_view(&views));
    db.close().map_err(|(_, error)| as_error(error))?;
    current.map_err(Into::into)
}

fn read_view_rows(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    after: u64,
    through: u64,
) -> LedgerResult<Vec<LedgerRow>> {
    if database.format == LedgerFormat::V4 {
        return read_v4_rows(
            database,
            view_id,
            after,
            through,
            None,
            RowBudget::default(),
        );
    }
    let sql = format!(
        "SELECT {STORED_COLUMNS} FROM transcript_rows
         WHERE view_id = ? AND ordinal > ? AND ordinal <= ? ORDER BY ordinal"
    );
    read_rows(
        database.db,
        &sql,
        params![view_id.as_str(), bind_ordinal(after), bind_ordinal(through)],
    )
}
