use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::LazyLock,
};

use garcon_base::{
    event_loop_stalls::ActivityTracker,
    log::{Logger, ScopedLogger, create_logger},
};
use garcon_contract::{
    chat_message_coercion::ChatContentMode,
    chat_row_contracts::{parse_chat_row_content, parse_chat_row_title},
    preambles::PendingPreambleBoundary,
};
use garcon_js::{
    clock::{Clock, SystemClock, to_iso_string},
    is_safe_integer,
    path::native,
};
use indexmap::IndexMap;
use rusqlite::params;

use crate::{
    codec::{cli_row_fingerprint, parse_ledger_cli_row_notice_detail},
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry},
    connection_setup::{
        LedgerSynchronous, close_connection, open_connection, rehydrate_connection,
    },
    contracts::{
        AppendChatRowRequest, AppendChatRowResult, AppendInputRequest,
        AppendSelectionChangeNoticeResult, InputComposition, LedgerNoticeDetail,
        LedgerPreambleSelectionChangedNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft,
        LedgerUserInputDetail, PREAMBLES_UPDATED_MESSAGE, TranscriptNativeActivityState,
        TranscriptPage, TranscriptView, TranscriptViewId, TranscriptViewStatus, transcript_view_id,
    },
    errors::{LedgerCodecError, LedgerError},
    failure_fences::{LedgerFailureFences, SharedLedgerFailure},
    file_stat::stat_size_if_exists,
    input_composition::{ResendCache, compose_input_prompt, read_resend_candidates},
    input_submission::{matching_input_submission, read_submission},
    native_activity_query::read_provider_activity_watermark,
    preamble_application::{has_preamble_boundary_proof, prepare_preamble_input},
    raw_page::read_raw_page,
    session_query::find_current_session,
    sqlite_operations::{
        LedgerResult, as_error, bind_ordinal, run_transaction, with_warm_writer_io,
    },
    staging_views::{
        StagingViews, encode_drafts, encoded_payload_bytes, insert_encoded_rows, materialize_rows,
    },
};

mod activity;
#[cfg(feature = "test-support")]
pub use activity::ActivityReadFault;
mod anchors;
mod bulk;
mod cleanup;
#[cfg(any(test, feature = "test-support"))]
mod close_fault;
mod handoff_checkpoint;
mod passive_checkpoint;
mod read_pages;
mod residency;
mod retirement;
pub use anchors::{TranscriptReadSignal, TranscriptWatermark};
pub use bulk::{ManagedStagedView, StageViewInput};
#[cfg(feature = "test-support")]
pub use close_fault::HeldWriterStatement;
pub use residency::{LedgerAdmissionError, LedgerKey, LedgerPin, ProbeFailure, ProspectiveLedger};

#[inline]
pub fn in_ledger_callback<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(feature = "test-support")]
    {
        crate::storage_gate::in_ledger_callback(work)
    }
    #[cfg(not(feature = "test-support"))]
    {
        work()
    }
}

const DEFAULT_CONNECTION_CACHE_SIZE: usize = 10;
static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:store"));

#[derive(Default)]
pub struct TranscriptLedgerStoreOptions {
    pub connection_cache_size: Option<usize>,
    pub create_view_id: Option<Rc<dyn Fn() -> TranscriptViewId>>,
    pub now: Option<Rc<dyn Fn() -> LedgerResult<String>>>,
    pub synchronous: LedgerSynchronous,
    pub activity_tracker: Option<Rc<ActivityTracker>>,
}

pub struct InitializeViewInput<'a> {
    pub view_id: Option<TranscriptViewId>,
    pub content_start_ordinal: u64,
    pub rows: &'a [LedgerRowDraft],
}

pub struct TranscriptLedgerStore {
    state: RefCell<StoreState>,
    staging: Rc<StagingViews>,
    anchor_read_epoch: Cell<u64>,
    activity_reads: activity::ActivityReads,
    passive_checkpoints: Rc<passive_checkpoint::PassiveCheckpoints>,
    trash_removals: tokio_util::task::TaskTracker,
    lifecycle_tasks: tokio_util::task::TaskTracker,
    shutdown: Cell<bool>,
    create_view_id: Rc<dyn Fn() -> LedgerResult<TranscriptViewId>>,
    now: Rc<dyn Fn() -> LedgerResult<String>>,
    #[cfg(feature = "test-support")]
    replayed_rows: Cell<u64>,
    #[cfg(feature = "test-support")]
    tail_scan_observer: RefCell<Option<crate::storage_gate::TailScanObserver>>,
}

struct StoreState {
    connections: ConnectionCache,
    fences: LedgerFailureFences,
}

impl TranscriptLedgerStore {
    #[cfg(feature = "test-support")]
    pub fn hold_next_cold_open_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::ColdOpen)
    }

    #[cfg(feature = "test-support")]
    pub fn hold_next_physical_close_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::PhysicalClose)
    }

    #[cfg(feature = "test-support")]
    pub fn hold_next_trash_rename_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::TrashRename)
    }

    #[cfg(feature = "test-support")]
    pub fn hold_next_activity_between_pages_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::ActivityBetweenPages)
    }

    #[cfg(feature = "test-support")]
    pub fn hold_next_io_on_loop_for_test(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::InlineIoKind,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        let path = self.storage_io_path(chat_id, kind.io_kind())?;
        crate::storage_gate::hold_io_on_loop_for_test(kind, path)
    }

    #[cfg(feature = "test-support")]
    fn hold_storage_io_for_test(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::IoKind,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        crate::storage_gate::hold_io_for_test(kind, self.storage_io_path(chat_id, kind)?)
    }

    #[cfg(feature = "test-support")]
    fn storage_io_path(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::IoKind,
    ) -> LedgerResult<std::path::PathBuf> {
        validate_chat_directory_name(chat_id)?;
        let state = self.state.borrow();
        let directory = native::join(&[&state.connections.root_directory, chat_id]);
        let path = match kind {
            crate::storage_gate::IoKind::TrashRename => directory,
            _ => native::join(&[&directory, "ledger.sqlite"]),
        };
        Ok(path.into())
    }

    pub(crate) fn new_view_id(&self) -> LedgerResult<TranscriptViewId> {
        (self.create_view_id)()
    }

    pub fn new(root_directory: &str, options: TranscriptLedgerStoreOptions) -> LedgerResult<Self> {
        let root_directory = crate::directories::ensure_ledger_root_directory(root_directory)?;
        let cache_size = options
            .connection_cache_size
            .unwrap_or(DEFAULT_CONNECTION_CACHE_SIZE);
        if cache_size < 1 || !is_safe_integer(cache_size as f64) {
            return Err(type_error(
                "Ledger connection cache size must be a positive integer",
            ));
        }
        let create_view_id: Rc<dyn Fn() -> LedgerResult<TranscriptViewId>> =
            match options.create_view_id {
                Some(create) => Rc::new(move || Ok(create())),
                None => Rc::new(|| Ok(transcript_view_id(&uuid::Uuid::new_v4().to_string())?)),
            };
        let staging = Rc::new(StagingViews::default());
        Ok(Self {
            state: RefCell::new(StoreState {
                connections: ConnectionCache {
                    root_directory,
                    staging: staging.clone(),
                    cache_size,
                    synchronous: options.synchronous,
                    activity_tracker: options.activity_tracker,
                    entries: IndexMap::new(),
                    failed_close: IndexMap::new(),
                    open_failures: IndexMap::new(),
                    residency: None,
                },
                fences: LedgerFailureFences::default(),
            }),
            staging,
            anchor_read_epoch: Cell::new(0),
            activity_reads: activity::ActivityReads::default(),
            passive_checkpoints: Rc::default(),
            trash_removals: tokio_util::task::TaskTracker::new(),
            lifecycle_tasks: tokio_util::task::TaskTracker::new(),
            shutdown: Cell::new(false),
            create_view_id,
            now: options
                .now
                .unwrap_or_else(|| Rc::new(|| Ok(to_iso_string(SystemClock.now_ms())?))),
            #[cfg(feature = "test-support")]
            replayed_rows: Cell::new(0),
            #[cfg(feature = "test-support")]
            tail_scan_observer: RefCell::default(),
        })
    }

    pub fn current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptView>> {
        self.read(chat_id, |entry| Ok(entry.current.clone()))
    }

    pub fn existing_current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptView>> {
        validate_chat_directory_name(chat_id)?;
        {
            let state = self.state.borrow();
            let cache = &state.connections;
            if let Some(residency) = &cache.residency {
                self.require_open()?;
                residency.require_admitting()?;
                let slot = residency.live_chat(chat_id)?;
                if let Some(failure) = state
                    .fences
                    .read_failure(chat_id)
                    .or_else(|| cache.open_failure(chat_id))
                {
                    return Err(failure);
                }
                return slot.existing_view();
            }
            if !cache.entries.contains_key(chat_id)
                && !cache.open_failures.contains_key(chat_id)
                && !state.fences.has_read_failure(chat_id)
            {
                let database_path =
                    native::join(&[&cache.root_directory, chat_id, "ledger.sqlite"]);
                if stat_size_if_exists(&database_path)?.unwrap_or(0) == 0 {
                    return Ok(None);
                }
            }
        }
        self.current_view(chat_id)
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

    pub fn append(
        &self,
        chat_id: &str,
        expected_view_id: &TranscriptViewId,
        drafts: &[LedgerRowDraft],
    ) -> LedgerResult<Vec<LedgerRow>> {
        if drafts.is_empty() {
            return Ok(Vec::new());
        }
        let encoded = encode_drafts(drafts)?;
        self.write(chat_id, |entry| {
            assert_current(entry, expected_view_id)?;
            let first_ordinal = entry.next_ordinal;
            let rows = materialize_rows(expected_view_id, &encoded, first_ordinal)?;
            with_warm_writer_io(entry, || {
                run_transaction(&entry.db, || {
                    insert_encoded_rows(&entry.db, expected_view_id, &encoded, first_ordinal)
                })
            })?;
            entry.next_ordinal += drafts.len() as u64;
            entry
                .memory
                .resend
                .get_mut()
                .record(expected_view_id, &rows);
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(rows)
        })
    }

    pub fn has_matching_input_submission(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        detail: &LedgerUserInputDetail,
    ) -> LedgerResult<bool> {
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            Ok(matching_input_submission(&entry.db, view_id, detail)?.is_some())
        })
    }

    pub fn append_input_and_compose(
        &self,
        chat_id: &str,
        request: AppendInputRequest<'_>,
    ) -> LedgerResult<InputComposition> {
        self.write(chat_id, |entry| {
            assert_current(entry, request.view_id)?;
            if let Some(existing) =
                matching_input_submission(&entry.db, request.view_id, request.detail)?
            {
                return Ok(InputComposition {
                    input: existing,
                    committed_rows: Vec::new(),
                    prompt: Vec::new(),
                    provider_prefix: String::new(),
                    inserted: false,
                });
            }
            let prepared = prepare_preamble_input(
                chat_id,
                request.at,
                request.detail,
                request.preamble_boundary,
                request.preambles,
            )?;
            let encoded = encode_drafts(&prepared.drafts)?;
            let first_ordinal = entry.next_ordinal;
            let committed_rows = materialize_rows(request.view_id, &encoded, first_ordinal)?;
            // INFALLIBLE: preparing preambles always produces a final input draft.
            let input = committed_rows.last().expect("prepared input row").clone();
            let (prompt, scanned) = with_warm_writer_io(entry, || {
                run_transaction(&entry.db, || {
                    insert_encoded_rows(&entry.db, request.view_id, &encoded, first_ordinal)?;
                    if prepared.detail.steer
                        || prepared
                            .detail
                            .message
                            .metadata
                            .as_ref()
                            .and_then(|metadata| metadata.content_mode)
                            == Some(ChatContentMode::Literal)
                    {
                        Ok((vec![input.clone()], None))
                    } else {
                        compose_input_prompt(
                            entry,
                            request.view_id,
                            &input,
                            request.excluded_ordinals,
                        )
                    }
                })
            })?;
            entry.next_ordinal += committed_rows.len() as u64;
            if let Some(cache) = scanned {
                *entry.memory.resend.get_mut() = cache;
            }
            entry
                .memory
                .resend
                .get_mut()
                .record(request.view_id, &committed_rows);
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(InputComposition {
                input,
                committed_rows,
                prompt,
                provider_prefix: prepared.provider_prefix,
                inserted: true,
            })
        })
    }

    pub fn has_preamble_boundary_proof(
        &self,
        chat_id: &str,
        boundary: &PendingPreambleBoundary,
    ) -> LedgerResult<bool> {
        self.read(chat_id, |entry| {
            let current = require_current(entry)?;
            has_preamble_boundary_proof(&entry.db, &current.view_id, boundary)
        })
    }

    pub fn append_chat_row(
        &self,
        chat_id: &str,
        request: AppendChatRowRequest<'_>,
    ) -> LedgerResult<AppendChatRowResult> {
        let detail_json = garcon_js::json::from_slice(&serde_json::to_vec(request.detail)?)?;
        let mut detail = parse_ledger_cli_row_notice_detail(&detail_json)?
            .ok_or_else(|| type_error("CLI row notice detail is required"))?;
        let title_json = serde_json::json!(detail.title);
        detail.title = parse_chat_row_title(&title_json)?.map(str::to_owned);
        let content_json = serde_json::json!(request.message);
        let message = parse_chat_row_content(&content_json)?;
        let draft = LedgerRowDraft {
            at: request.at.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: LedgerNoticeDetail::CliRow(detail.clone()),
            },
        };
        let drafts = [draft];
        let encoded = encode_drafts(&drafts)?;
        self.write(chat_id, |entry| {
            assert_current(entry, request.view_id)?;
            if let Some(existing) =
                read_submission(&entry.db, request.view_id, &detail.client_message_id)?
            {
                if let LedgerRowData::Notice {
                    message: existing_message,
                    detail: LedgerNoticeDetail::CliRow(existing_detail),
                } = &existing.data
                    && existing.provider_meta.is_none()
                    && cli_row_fingerprint(existing_message, existing_detail)?
                        == cli_row_fingerprint(message, &detail)?
                {
                    return Ok(AppendChatRowResult {
                        row: existing,
                        inserted: false,
                    });
                }
                return Err(LedgerError::SubmissionConflict {
                    client_message_id: detail.client_message_id,
                }
                .into());
            }
            let row = append_notice(entry, request.view_id, &encoded)?;
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(AppendChatRowResult {
                row,
                inserted: true,
            })
        })
    }

    pub fn append_selection_change_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        at: &str,
        detail: &LedgerPreambleSelectionChangedNoticeDetail,
    ) -> LedgerResult<AppendSelectionChangeNoticeResult> {
        let drafts = [LedgerRowDraft {
            at: at.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: PREAMBLES_UPDATED_MESSAGE.into(),
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail.clone()),
            },
        }];
        let encoded = encode_drafts(&drafts)?;
        self.write(chat_id, |entry| {
            assert_current(entry, view_id)?;
            if let Some(existing) = read_submission(&entry.db, view_id, &detail.client_message_id)?
            {
                if let LedgerRowData::Notice {
                    detail: LedgerNoticeDetail::PreambleSelectionChanged(existing_detail),
                    ..
                } = &existing.data
                    && existing.provider_meta.is_none()
                    && existing_detail.request_fingerprint == detail.request_fingerprint
                {
                    return Ok(AppendSelectionChangeNoticeResult {
                        row: existing,
                        inserted: false,
                    });
                }
                return Err(LedgerError::SubmissionConflict {
                    client_message_id: detail.client_message_id.clone(),
                }
                .into());
            }
            let row = append_notice(entry, view_id, &encoded)?;
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(AppendSelectionChangeNoticeResult {
                row,
                inserted: true,
            })
        })
    }

    pub fn resend_candidates(&self, chat_id: &str) -> LedgerResult<Vec<LedgerRow>> {
        self.read(chat_id, |entry| {
            let current = require_current(entry)?;
            read_resend_candidates(entry, &current.view_id, None)
        })
    }

    pub fn resend_candidates_through(
        &self,
        chat_id: &str,
        mark: &TranscriptWatermark,
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.read(chat_id, |entry| {
            if require_current(entry)?.view_id != mark.view_id {
                return Ok(Vec::new());
            }
            read_resend_candidates(entry, &mark.view_id, Some(mark.ordinal))
        })
    }

    pub fn current_session(&self, chat_id: &str) -> LedgerResult<Option<LedgerRow>> {
        self.read(chat_id, |entry| {
            let view = require_current(entry)?;
            find_current_session(&entry.db, view)
        })
    }

    pub fn native_activity_state(
        &self,
        chat_id: &str,
    ) -> LedgerResult<TranscriptNativeActivityState> {
        self.read(chat_id, |entry| {
            let view = require_current(entry)?;
            let session = find_current_session(&entry.db, view)?;
            let provider_watermark = read_provider_activity_watermark(
                &entry.db,
                &view.view_id,
                view.content_start_ordinal,
            )?;
            Ok(TranscriptNativeActivityState {
                view_id: view.view_id.clone(),
                session,
                provider_watermark,
            })
        })
    }

    pub fn find_submission_row(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        client_message_id: &str,
    ) -> LedgerResult<Option<LedgerRow>> {
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            read_submission(&entry.db, view_id, client_message_id)
        })
    }

    pub fn page(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        limit: u64,
        before: Option<u64>,
    ) -> LedgerResult<TranscriptPage> {
        read_pages::validate_page_limit(limit)?;
        if before.is_some_and(|value| value < 1 || !is_safe_integer(value as f64)) {
            return Err(type_error(
                "Transcript page cursor must be a positive integer",
            ));
        }
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            read_raw_page(&entry.db, view_id, limit, before)
        })
    }

    pub fn advance_content_start(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        content_start_ordinal: u64,
    ) -> LedgerResult<TranscriptView> {
        self.write(chat_id, |entry| {
            let mut current = assert_current(entry, view_id)?.clone();
            if !is_safe_integer(content_start_ordinal as f64)
                || content_start_ordinal < current.content_start_ordinal
                || content_start_ordinal > entry.next_ordinal
            {
                return Err(type_error(
                    "Content-start ordinal is outside the current transcript",
                ));
            }
            entry
                .db
                .prepare_cached(
                    "
        UPDATE transcript_views SET content_start_ordinal = ?
        WHERE view_id = ? AND status = 'current'
      ",
                )
                .map_err(as_error)?
                .execute(params![
                    bind_ordinal(content_start_ordinal),
                    view_id.as_str()
                ])
                .map_err(as_error)?;
            current.content_start_ordinal = content_start_ordinal;
            entry.current = Some(current.clone());
            Self::record_checkpoint_commit(entry, || 0);
            Ok(current)
        })
    }

    #[cfg(feature = "test-support")]
    pub fn cache_size_for_storage_gate(&self) -> usize {
        self.state.borrow().connections.cache_size
    }

    #[cfg(feature = "test-support")]
    pub fn with_storage_gate_connection<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&rusqlite::Connection) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        self.read(chat_id, |entry| work(&entry.db))
    }

    pub(crate) fn activity_tracker(&self) -> Option<Rc<ActivityTracker>> {
        self.state.borrow().connections.activity_tracker.clone()
    }

    pub(crate) fn read<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        self.require_open()?;
        let StoreState {
            connections,
            fences,
        } = &mut *self.state.borrow_mut();
        fences.read(
            chat_id,
            || connections.available(chat_id),
            |entry| {
                #[cfg(feature = "test-support")]
                crate::storage_gate::sqlite_entered();
                work(entry)
            },
        )
    }

    pub(crate) fn write<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        self.require_open()?;
        let (result, due) = {
            let StoreState {
                connections,
                fences,
            } = &mut *self.state.borrow_mut();
            let checkpoint_allowed = connections
                .residency
                .as_ref()
                .is_some_and(|r| r.require_admitting().is_ok());
            let mut due = None;
            let result = fences.write(
                chat_id,
                || connections.available(chat_id),
                |entry| {
                    #[cfg(feature = "test-support")]
                    crate::storage_gate::sqlite_entered();
                    let value = work(entry)?;
                    if checkpoint_allowed {
                        due = self.take_due_checkpoint(entry);
                    }
                    Ok(value)
                },
                rehydrate_connection,
            );
            connections.refresh_view(chat_id);
            (result, due)
        };
        self.schedule_passive_checkpoint(due);
        result
    }

    pub(crate) fn require_open(&self) -> LedgerResult<()> {
        if self.shutdown.get() {
            return Err("Transcript ledger store is closed".into());
        }
        Ok(())
    }

    pub(crate) fn seal(&self) {
        self.shutdown.set(true);
        self.trash_removals.close();
    }
}

struct ConnectionCache {
    root_directory: String,
    staging: Rc<StagingViews>,
    cache_size: usize,
    synchronous: LedgerSynchronous,
    activity_tracker: Option<Rc<ActivityTracker>>,
    entries: IndexMap<String, ConnectionEntry>,
    failed_close: IndexMap<String, ConnectionEntry>,
    open_failures: IndexMap<String, SharedLedgerFailure>,
    residency: Option<residency::Residency>,
}

impl ConnectionCache {
    fn available(&mut self, chat_id: &str) -> LedgerResult<&mut ConnectionEntry> {
        if let Some(failure) = self.open_failure(chat_id) {
            return Err(failure);
        }
        if self.residency.is_some() {
            return self.available_pinned(chat_id);
        }
        if let Err(error) = self.ensure_connection(chat_id) {
            let failure = SharedLedgerFailure::new(error);
            self.open_failures.insert(chat_id.into(), failure.clone());
            return Err(failure.fenced(chat_id));
        }
        // INFALLIBLE: ensure_connection inserts or touches this entry with a positive cache size.
        Ok(self
            .entries
            .get_mut(chat_id)
            .expect("available connection was just inserted"))
    }

    fn open_failure(&self, chat_id: &str) -> Option<Box<dyn std::error::Error>> {
        self.residency
            .as_ref()
            .and_then(|residency| residency.close_failure(chat_id))
            .or_else(|| self.open_failures.get(chat_id))
            .map(|failure| failure.fenced(chat_id))
    }

    fn ensure_connection(&mut self, chat_id: &str) -> LedgerResult<()> {
        validate_chat_directory_name(chat_id)?;
        if let Some((key, entry)) = self.entries.shift_remove_entry(chat_id) {
            self.entries.insert(key, entry);
            return Ok(());
        }
        let finish = self
            .activity_tracker
            .as_ref()
            .map(|tracker| tracker.track_activity("ledger open"));
        let opened = open_connection(
            &self.root_directory,
            chat_id,
            self.synchronous,
            &self.staging.retained(chat_id),
        );
        if let Some(finish) = finish {
            finish();
        }
        self.entries.insert(chat_id.into(), opened?);
        while self.entries.len() > self.cache_size {
            let Some((id, entry)) = self.entries.shift_remove_index(0) else {
                break;
            };
            #[cfg(feature = "test-support")]
            let closed =
                self.close_entry_observed(entry, crate::storage_gate::IoKind::EvictionClose);
            #[cfg(not(feature = "test-support"))]
            let closed = self.close_entry(entry);
            if let Err(error) = closed {
                LOGGER.error(&format!(
                    "Ledger connection eviction failed; chat is fenced {id} {error}"
                ));
            }
        }
        Ok(())
    }

    fn close_entry(&mut self, entry: ConnectionEntry) -> LedgerResult<()> {
        let chat_id = entry.chat_id.clone();
        match close_connection(entry, crate::connection_setup::CloseStaging::Preserve) {
            ConnectionCloseAttempt::Closed { checkpoint_failure } => {
                self.failed_close.shift_remove(&chat_id);
                if let Some(error) = checkpoint_failure {
                    LOGGER.warn(&format!(
                        "Passive checkpoint failed on ledger close {chat_id} {error}"
                    ));
                }
                Ok(())
            }
            ConnectionCloseAttempt::Failed { entry, failure } => {
                self.failed_close.insert(chat_id.clone(), *entry);
                self.open_failures
                    .insert(chat_id, SharedLedgerFailure::new(Box::new(failure.clone())));
                Err(Box::new(failure))
            }
        }
    }

    #[cfg(feature = "test-support")]
    fn close_entry_observed(
        &mut self,
        entry: ConnectionEntry,
        kind: crate::storage_gate::IoKind,
    ) -> LedgerResult<()> {
        let io = crate::storage_gate::enter_io(kind, &entry.db);
        let result = self.close_entry(entry);
        if let Some(io) = io {
            io.finish(result.is_ok());
        }
        result
    }
}

pub(crate) fn require_current(entry: &ConnectionEntry) -> LedgerResult<&TranscriptView> {
    entry.current.as_ref().ok_or_else(|| {
        LedgerError::ViewNotInitialized {
            chat_id: entry.chat_id.clone(),
        }
        .into()
    })
}

pub(crate) fn assert_current<'a>(
    entry: &'a ConnectionEntry,
    expected: &TranscriptViewId,
) -> LedgerResult<&'a TranscriptView> {
    let current = require_current(entry)?;
    if current.view_id != *expected {
        return Err(LedgerError::StaleView {
            chat_id: entry.chat_id.clone(),
            requested_view_id: expected.to_string(),
            current_view_id: current.view_id.to_string(),
        }
        .into());
    }
    Ok(current)
}

fn validate_chat_directory_name(chat_id: &str) -> LedgerResult<()> {
    if !is_chat_directory_name(chat_id) {
        return Err(type_error("Chat ID is not a safe ledger directory name"));
    }
    Ok(())
}

fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn validate_content_start_ordinal(value: u64, row_count: usize) -> LedgerResult<()> {
    if !is_safe_integer(value as f64) || value < 1 || value > row_count as u64 + 1 {
        return Err(type_error(
            "Content-start ordinal must address the view or its append boundary",
        ));
    }
    Ok(())
}

fn type_error(message: &str) -> Box<dyn std::error::Error> {
    LedgerCodecError::Type(message.into()).into()
}

fn append_notice(
    entry: &mut ConnectionEntry,
    view_id: &TranscriptViewId,
    encoded: &[crate::staging_views::EncodedDraft<'_>],
) -> LedgerResult<LedgerRow> {
    let ordinal = entry.next_ordinal;
    let mut rows = materialize_rows(view_id, encoded, ordinal)?;
    let append = || {
        #[cfg(feature = "test-support")]
        let timing = if entry.memory.checkpoint_key.is_none() {
            crate::storage_gate::enter_io(crate::storage_gate::IoKind::WarmWriter, &entry.db)
        } else {
            None
        };
        let result = with_warm_writer_io(entry, || {
            run_transaction(&entry.db, || {
                insert_encoded_rows(&entry.db, view_id, encoded, ordinal)
            })
        });
        #[cfg(feature = "test-support")]
        if let Some(timing) = timing {
            timing.finish(result.is_ok());
        }
        result
    };
    #[cfg(feature = "test-support")]
    crate::storage_gate::around_append(&entry.db, &rows[0], append)?;
    #[cfg(not(feature = "test-support"))]
    append()?;
    entry.next_ordinal += 1;
    entry.memory.resend.get_mut().record(view_id, &rows);
    // INFALLIBLE: the notice append paths each pass one draft.
    Ok(rows.pop().expect("materialized notice"))
}

#[cfg(test)]
mod transaction_tests;

#[cfg(test)]
mod close_tests {
    mod diagnostic_tests;

    use std::{
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use garcon_base::errors::DiagnosticError;
    use rusqlite::{
        Connection,
        hooks::{AuthAction, AuthContext, Authorization},
    };

    use super::*;
    use crate::{errors::safe_fence_diagnostic, sqlite_operations::SqliteError};

    pub(super) fn hold_statement(
        store: &TranscriptLedgerStore,
        chat: &str,
    ) -> close_fault::HeldWriterStatement {
        store.hold_writer_statement_for_test(chat).unwrap()
    }

    fn deny_passive_checkpoint(store: &TranscriptLedgerStore, chat: &str) -> Arc<AtomicUsize> {
        let (attempts, _) = observe_checkpoints(store, chat, "PASSIVE", Authorization::Deny);
        attempts
    }

    fn observe_checkpoints(
        store: &TranscriptLedgerStore,
        chat: &str,
        mode: &'static str,
        authorization: Authorization,
    ) -> (Arc<AtomicUsize>, PathBuf) {
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        let path = store
            .read(chat, |entry| {
                entry.db.authorizer(Some(move |context: AuthContext<'_>| {
                    if matches!(
                        context.action,
                        AuthAction::Pragma {
                            pragma_name: "wal_checkpoint",
                            pragma_value: Some(value),
                        } if value == mode
                    ) {
                        count.fetch_add(1, Ordering::Relaxed);
                        authorization
                    } else {
                        Authorization::Allow
                    }
                }))?;
                Ok(Path::new(&entry.directory).join("ledger.sqlite"))
            })
            .unwrap();
        (attempts, path)
    }

    fn cache_of_one(root: &tempfile::TempDir) -> TranscriptLedgerStore {
        TranscriptLedgerStore::new(
            root.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn initialize(store: &TranscriptLedgerStore, chat: &str) -> TranscriptView {
        store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(&format!("{chat}-view")).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap()
    }

    fn notice_draft(message: &str) -> LedgerRowDraft {
        LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
            },
        }
    }

    #[test]
    fn tlv5_test_07_ledger_eviction_and_close_return_connections_to_baseline() {
        let root = tempfile::tempdir().unwrap();
        let store = TranscriptLedgerStore::new(
            root.path().to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(2),
                ..Default::default()
            },
        )
        .unwrap();

        for round in 0..4 {
            let chats = ["cached", "evicted", "new"].map(|role| format!("{role}-{round}"));
            let mut expected = Vec::new();
            for (index, chat) in chats.iter().enumerate() {
                if index == 2 {
                    assert!(store.current_view(&chats[0]).unwrap().is_some());
                }
                let view = initialize(&store, chat);
                let rows = store
                    .append(chat, &view.view_id, &[notice_draft(chat)])
                    .unwrap();
                let (checkpoints, database) =
                    observe_checkpoints(&store, chat, "PASSIVE", Authorization::Allow);
                let wal = database.with_file_name("ledger.sqlite-wal");
                assert!(wal.exists(), "{chat}");
                expected.push((rows, checkpoints, wal));
            }

            let (entries, failed_close) = {
                let state = store.state.borrow();
                let cache = &state.connections;
                (
                    cache.entries.keys().cloned().collect::<Vec<_>>(),
                    cache.failed_close.len(),
                )
            };
            assert_eq!(entries, [chats[0].clone(), chats[2].clone()]);
            assert_eq!(failed_close, 0);
            assert_eq!(expected[1].1.load(Ordering::Relaxed), 1);
            assert!(
                !expected[1].2.exists(),
                "evicted SQLite handle is still open"
            );
            assert_eq!(expected[0].1.load(Ordering::Relaxed), 0);
            assert_eq!(expected[2].1.load(Ordering::Relaxed), 0);

            store.close_chat(&chats[0]).unwrap();
            assert_eq!(expected[0].1.load(Ordering::Relaxed), 1);
            assert!(
                !expected[0].2.exists(),
                "explicitly closed SQLite handle is still open"
            );
            assert_eq!(expected[2].1.load(Ordering::Relaxed), 0);
            store.close().unwrap();
            {
                let state = store.state.borrow();
                assert!(state.connections.entries.is_empty());
                assert!(state.connections.failed_close.is_empty());
            }

            let reopened = cache_of_one(&root);
            for (chat, (rows, checkpoints, wal)) in chats.iter().zip(expected) {
                assert_eq!(checkpoints.load(Ordering::Relaxed), 1, "{chat}");
                assert!(!wal.exists(), "{chat}");
                assert_eq!(reopened.current_rows(chat).unwrap(), rows, "{chat}");
            }
            reopened.close().unwrap();
        }
    }

    #[test]
    fn close_errors_remain_concrete_and_the_chat_keeps_its_fence() {
        for close_all in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = TranscriptLedgerStore::new(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions::default(),
            )
            .unwrap();
            let statement = hold_statement(&store, "test");
            let result = if close_all {
                store.close()
            } else {
                store.close_chat("test")
            };
            drop(statement);
            let error = result.unwrap_err();
            let sqlite = error
                .downcast_ref::<SqliteError>()
                .expect("close returns its SQLite failure");
            assert_eq!(sqlite.diagnostic_metadata().code, Some("SQLITE_BUSY"));
            let fenced = store.read("test", |_| Ok(())).unwrap_err();
            assert_eq!(
                safe_fence_diagnostic(fenced.as_ref()).cause_code,
                "SQLITE_BUSY"
            );
            store.close().unwrap();
        }
    }

    #[test]
    fn tlv5_l11_04_store_unit_01_attributes_an_eviction_close_failure_and_retries_that_handle_on_shutdown()
     {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        let victim = initialize(&store, "evicted");
        let statement = hold_statement(&store, "evicted");
        let healthy = initialize(&store, "healthy");

        assert_eq!(store.current_view("healthy").unwrap(), Some(healthy));
        let error = store.current_view("evicted").unwrap_err();
        assert_eq!(
            safe_fence_diagnostic(error.as_ref()).cause_code,
            "SQLITE_BUSY"
        );
        assert!(
            store
                .state
                .borrow()
                .connections
                .failed_close
                .contains_key("evicted")
        );

        // The pending statement proves that shutdown actually retries the old connection.
        let retry = store.close().unwrap_err();
        assert_eq!(
            retry
                .downcast_ref::<SqliteError>()
                .unwrap()
                .diagnostic_metadata()
                .code,
            Some("SQLITE_BUSY")
        );
        drop(statement);
        store.close().unwrap();
        assert!(store.state.borrow().connections.failed_close.is_empty());
        assert_eq!(store.current_view("evicted").unwrap(), Some(victim));
    }

    #[test]
    fn retries_an_evicted_handle_when_that_chat_is_explicitly_closed() {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        initialize(&store, "evicted");
        let held = hold_statement(&store, "evicted");
        let (attempts, _) = observe_checkpoints(&store, "evicted", "PASSIVE", Authorization::Allow);
        let healthy = initialize(&store, "healthy");

        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert!(store.current_view("evicted").is_err());
        drop(held);
        store.close_chat("evicted").unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        store.close_chat("evicted").unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(store.current_view("healthy").unwrap(), Some(healthy));
    }

    #[tokio::test]
    async fn does_not_delete_a_chat_directory_until_its_evicted_handle_closes() {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        initialize(&store, "evicted");
        let held = hold_statement(&store, "evicted");
        let (attempts, path) =
            observe_checkpoints(&store, "evicted", "PASSIVE", Authorization::Allow);
        let healthy = initialize(&store, "healthy");

        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        let error = store.delete_chat_unmanaged("evicted").unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<SqliteError>()
                .unwrap()
                .diagnostic_metadata()
                .code,
            Some("SQLITE_BUSY")
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert!(path.is_file());
        assert_eq!(store.current_view("healthy").unwrap(), Some(healthy));

        drop(held);
        store.delete_chat_unmanaged("evicted").unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert!(!root.path().join("evicted").exists());
    }

    #[test]
    fn read_fences_a_handoff_checkpoint_query_failure() {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        let view = initialize(&store, "failed");
        store
            .append("failed", &view.view_id, &[notice_draft("first")])
            .unwrap();
        let (attempts, _) = observe_checkpoints(&store, "failed", "FULL", Authorization::Deny);

        let error = store.checkpoint_for_handoff("failed").unwrap_err();
        assert_eq!(
            safe_fence_diagnostic(error.as_ref()).cause_code,
            "SQLITE_AUTH"
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        let healthy = initialize(&store, "healthy");
        assert_eq!(store.current_view("healthy").unwrap(), Some(healthy));
        assert!(store.current_rows("failed").is_err());
        assert!(store.checkpoint_for_handoff("failed").is_err());
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn rejects_an_incomplete_handoff_checkpoint_without_fencing_the_ledger() {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        let view = initialize(&store, "chat");
        store
            .append("chat", &view.view_id, &[notice_draft("first")])
            .unwrap();
        let (attempts, path) = observe_checkpoints(&store, "chat", "FULL", Authorization::Allow);
        store
            .read("chat", |entry| {
                entry.db.busy_timeout(std::time::Duration::ZERO)?;
                Ok(())
            })
            .unwrap();
        let first = store.checkpoint_for_handoff("chat").unwrap();
        assert_eq!(first.ordinal, 1);

        let reader = Connection::open(path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let count = || {
            reader
                .query_row("SELECT count(*) FROM transcript_rows", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(count(), 1);
        store
            .append("chat", &view.view_id, &[notice_draft("second")])
            .unwrap();
        assert_eq!(count(), 1);
        let error = store.checkpoint_for_handoff("chat").unwrap_err();
        assert!(
            matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::IncompleteCheckpoint { busy_frames: 1, log_frames, checkpointed_frames }) if log_frames > checkpointed_frames)
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(store.current_rows("chat").unwrap().len(), 2);
        store
            .append("chat", &view.view_id, &[notice_draft("third")])
            .unwrap();

        reader.execute_batch("ROLLBACK").unwrap();
        let checkpoint = store.checkpoint_for_handoff("chat").unwrap();
        assert_eq!(checkpoint.view_id, view.view_id);
        assert_eq!(checkpoint.ordinal, 3);
        assert_eq!(checkpoint.log_frames, checkpoint.checkpointed_frames);
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn tlv5_l11_06_store_unit_01_does_not_fence_an_evicted_chat_after_a_passive_checkpoint_failure()
    {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        let victim = initialize(&store, "evicted");
        store
            .append(
                "evicted",
                &victim.view_id,
                &[notice_draft("before eviction")],
            )
            .unwrap();
        let attempts = deny_passive_checkpoint(&store, "evicted");
        let healthy = initialize(&store, "healthy");

        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert_eq!(store.current_view("healthy").unwrap(), Some(healthy));
        store
            .append(
                "evicted",
                &victim.view_id,
                &[notice_draft("after eviction")],
            )
            .unwrap();
        let rows = store.current_rows("evicted").unwrap();
        assert_eq!(rows.len(), 2);
        for (i, message) in ["before eviction", "after eviction"]
            .into_iter()
            .enumerate()
        {
            let row = &rows[i];
            assert_eq!((&row.view_id, row.ordinal), (&victim.view_id, i as u64 + 1));
            assert!(
                matches!(&row.data, LedgerRowData::Notice { message: actual, .. } if actual == message)
            );
        }
    }

    #[tokio::test]
    async fn tlv5_l11_06_store_unit_02_completes_chat_deletion_after_a_passive_checkpoint_failure()
    {
        let root = tempfile::tempdir().unwrap();
        let store = cache_of_one(&root);
        initialize(&store, "deleted");
        let attempts = deny_passive_checkpoint(&store, "deleted");

        store.delete_chat_unmanaged("deleted").unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert!(!root.path().join("deleted").exists());
    }
}
