use std::{
    cell::{Cell, RefCell},
    convert::Infallible,
    rc::Rc,
    sync::LazyLock,
};

use garcon_base::{
    event_loop_stalls::ActivityTracker,
    log::{ScopedLogger, create_logger},
};
use garcon_contract::{
    chat_message_coercion::ChatContentMode,
    chat_row_contracts::{parse_chat_row_content, parse_chat_row_title},
    js_safe_u64::JsSafeU64,
    preambles::PendingPreambleBoundary,
};
use garcon_js::clock::{Clock, InvalidTimeValue, SystemClock, to_iso_string};
use indexmap::IndexMap;
use rusqlite::params;

use crate::{
    codec::{cli_row_fingerprint, parse_ledger_cli_row_notice_detail},
    connection_entry::ConnectionEntry,
    connection_setup::{LedgerSynchronous, rehydrate_connection},
    contracts::{
        AppendChatRowRequest, AppendChatRowResult, AppendInputRequest,
        AppendSelectionChangeNoticeResult, InputComposition, LedgerNoticeDetail,
        LedgerPreambleSelectionChangedNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft,
        LedgerUserInputDetail, PREAMBLES_UPDATED_MESSAGE, TranscriptNativeActivityState,
        TranscriptPage, TranscriptView, TranscriptViewId, transcript_view_id,
    },
    directories::{LedgerFormat, is_chat_directory_name},
    errors::{LedgerCodecError, LedgerError},
    failure_fences::{FenceClass, LedgerFailureFences, SharedLedgerFailure, StoreAccessError},
    input_composition::{compose_input_prompt, read_resend_candidates},
    input_submission::{matching_input_submission, read_submission},
    native_activity_query::read_provider_activity_watermark,
    preamble_application::{has_preamble_boundary_proof, prepare_preamble_input},
    raw_page::read_raw_page,
    session_query::find_current_session,
    sqlite_operations::{
        LedgerResult, StorageError, as_error, bind_ordinal, run_transaction, with_warm_writer_io,
    },
    staging_views::{
        StagingViews, encode_drafts, encoded_payload_bytes, insert_encoded_rows, materialize_rows,
    },
};

mod activity;
mod anchors;
mod bulk;
mod cleanup;
#[cfg(any(test, feature = "test-support"))]
mod close_fault;
mod handoff_checkpoint;
mod legacy_upgrade;
mod maintenance;
mod migration_custody;
mod passive_checkpoint;
mod read_pages;
mod residency;
mod retirement;
#[cfg(feature = "test-support")]
mod storage_gate_support;
#[cfg(any(test, feature = "test-support"))]
mod test_fixtures;
pub(crate) use activity::run_outcome_before;
pub use anchors::{AnchorReadError, TranscriptReadSignal, TranscriptWatermark};
pub use bulk::{ManagedStagedView, SeedError, StageViewInput};
pub use cleanup::StartupCleanupError;
#[cfg(any(test, feature = "test-support"))]
pub use close_fault::HeldWriterStatement;
pub use legacy_upgrade::{LegacyLedgerUpgrade, LegacyUpgradeRefusal};
pub use maintenance::MaintenanceError;
pub(crate) use migration_custody::MigrationCustodyEffect;
pub use residency::{
    CurrentViewError, LedgerAdmissionError, LedgerKey, LedgerKeyError, LedgerPin, PinAcquireError,
    PinInstalledError, ProbeFailure, ProspectReservationError, ProspectiveLedger, WritablePinError,
};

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
    pub now: Option<Rc<dyn Fn() -> Result<String, InvalidTimeValue>>>,
    pub synchronous: LedgerSynchronous,
    pub activity_tracker: Option<Rc<ActivityTracker>>,
}

pub struct InitializeViewInput<'a> {
    pub view_id: Option<TranscriptViewId>,
    pub content_start_ordinal: u64,
    pub rows: &'a [LedgerRowDraft],
}

pub type LedgerOperationError = StoreAccessError<StorageError>;

pub struct TranscriptLedgerStore {
    state: RefCell<StoreState>,
    staging: Rc<StagingViews>,
    anchor_read_epoch: Cell<u64>,
    activity_reads: activity::ActivityReads,
    passive_checkpoints: Rc<passive_checkpoint::PassiveCheckpoints>,
    trash_removals: tokio_util::task::TaskTracker,
    lifecycle_tasks: tokio_util::task::TaskTracker,
    shutdown: Cell<bool>,
    create_view_id: Rc<dyn Fn() -> Result<TranscriptViewId, LedgerCodecError>>,
    now: Rc<dyn Fn() -> Result<String, InvalidTimeValue>>,
    legacy_upgrade: RefCell<Option<Rc<dyn LegacyLedgerUpgrade>>>,
}

struct StoreState {
    connections: ConnectionCache,
    fences: LedgerFailureFences,
}

impl TranscriptLedgerStore {
    pub(crate) fn new_view_id(&self) -> Result<TranscriptViewId, LedgerCodecError> {
        (self.create_view_id)()
    }

    pub fn new_managed(
        root_directory: &str,
        options: TranscriptLedgerStoreOptions,
    ) -> LedgerResult<Self> {
        let root_directory = crate::directories::ensure_ledger_root_directory(root_directory)?;
        let cache_size = options
            .connection_cache_size
            .unwrap_or(DEFAULT_CONNECTION_CACHE_SIZE);
        if cache_size < 1 || JsSafeU64::new(cache_size as u64).is_none() {
            return Err(type_error(
                "Ledger connection cache size must be a positive integer",
            ));
        }
        let create_view_id: Rc<dyn Fn() -> Result<TranscriptViewId, LedgerCodecError>> =
            match options.create_view_id {
                Some(create) => Rc::new(move || Ok(create())),
                None => Rc::new(|| transcript_view_id(&uuid::Uuid::new_v4().to_string())),
            };
        let staging = Rc::new(StagingViews::default());
        let residency = residency::Residency::open(&root_directory, options.synchronous, &staging)?;
        Ok(Self {
            state: RefCell::new(StoreState {
                connections: ConnectionCache {
                    root_directory,
                    staging: staging.clone(),
                    cache_size,
                    activity_tracker: options.activity_tracker,
                    entries: IndexMap::new(),
                    failed_close: IndexMap::new(),
                    open_failures: IndexMap::new(),
                    residency,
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
                .unwrap_or_else(|| Rc::new(|| to_iso_string(SystemClock.now_ms()))),
            legacy_upgrade: RefCell::default(),
        })
    }

    pub fn current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptView>> {
        self.read(chat_id, |entry| Ok(entry.current.clone()))
    }

    pub fn existing_current_view(
        &self,
        chat_id: &str,
    ) -> Result<Option<TranscriptView>, CurrentViewError> {
        validate_chat_directory_name(chat_id).map_err(CurrentViewError::InvalidDirectoryName)?;
        let state = self.state.borrow();
        let cache = &state.connections;
        self.require_open()?;
        cache.residency.require_admitting()?;
        let slot = cache.residency.live_chat(chat_id)?;
        if let Some(failure) = state
            .fences
            .read_fence(chat_id)
            .or_else(|| cache.open_fence(chat_id))
        {
            return Err(CurrentViewError::fenced(chat_id, failure));
        }
        slot.existing_view().map_err(CurrentViewError::Admission)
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
                    insert_encoded_rows(entry.database(), expected_view_id, &encoded, first_ordinal)
                })
            })?;
            entry.next_ordinal += drafts.len() as u64;
            entry
                .memory
                .resend
                .get_mut()
                .record(expected_view_id, &rows);
            entry
                .memory
                .maintenance
                .record_append(drafts.len(), encoded_payload_bytes(&encoded));
            Self::record_checkpoint_commit(entry, || encoded_payload_bytes(&encoded));
            Ok(rows)
        })
        .map_err(Into::into)
    }

    pub fn has_matching_input_submission(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        detail: &LedgerUserInputDetail,
    ) -> Result<bool, LedgerOperationError> {
        self.read_classified(chat_id, |entry| {
            assert_current(entry, view_id)?;
            Ok(matching_input_submission(entry.database(), view_id, detail)?.is_some())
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
                matching_input_submission(entry.database(), request.view_id, request.detail)?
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
            let input = committed_rows.last().expect("prepared input row").clone();
            let (prompt, scanned) = with_warm_writer_io(entry, || {
                run_transaction(&entry.db, || {
                    insert_encoded_rows(
                        entry.database(),
                        request.view_id,
                        &encoded,
                        first_ordinal,
                    )?;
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
                        .map_err(Box::<dyn std::error::Error>::from)
                    }
                })
            })?;
            entry.next_ordinal += committed_rows.len() as u64;
            entry
                .memory
                .maintenance
                .record_append(committed_rows.len(), encoded_payload_bytes(&encoded));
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
        .map_err(Into::into)
    }

    pub fn has_preamble_boundary_proof(
        &self,
        chat_id: &str,
        boundary: &PendingPreambleBoundary,
    ) -> LedgerResult<bool> {
        self.read(chat_id, |entry| {
            let current = require_current(entry)?;
            has_preamble_boundary_proof(entry.database(), &current.view_id, boundary)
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
                read_submission(entry.database(), request.view_id, &detail.client_message_id)?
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
        .map_err(Into::into)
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
            if let Some(existing) =
                read_submission(entry.database(), view_id, &detail.client_message_id)?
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
        .map_err(Into::into)
    }

    pub fn resend_candidates(&self, chat_id: &str) -> Result<Vec<LedgerRow>, LedgerOperationError> {
        self.read_classified(chat_id, |entry| {
            let current = require_current(entry)?;
            read_resend_candidates(entry, &current.view_id, None)
        })
    }

    pub fn resend_candidates_through(
        &self,
        chat_id: &str,
        mark: &TranscriptWatermark,
    ) -> Result<Vec<LedgerRow>, LedgerOperationError> {
        self.read_classified(chat_id, |entry| {
            if require_current(entry)?.view_id != mark.view_id {
                return Ok(Vec::new());
            }
            read_resend_candidates(entry, &mark.view_id, Some(mark.ordinal))
        })
    }

    pub fn current_session(
        &self,
        chat_id: &str,
    ) -> Result<Option<LedgerRow>, LedgerOperationError> {
        self.read_classified(chat_id, |entry| {
            let view = require_current(entry)?;
            find_current_session(entry.database(), view)
        })
    }

    pub fn native_activity_state(
        &self,
        chat_id: &str,
    ) -> LedgerResult<TranscriptNativeActivityState> {
        self.read(chat_id, |entry| {
            let view = require_current(entry)?;
            let session = find_current_session(entry.database(), view)?;
            let provider_watermark = read_provider_activity_watermark(
                entry.database(),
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
    ) -> Result<Option<LedgerRow>, LedgerOperationError> {
        self.read_classified(chat_id, |entry| {
            assert_current(entry, view_id)?;
            read_submission(entry.database(), view_id, client_message_id)
        })
    }

    pub fn page(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        limit: u64,
        before: Option<u64>,
    ) -> Result<TranscriptPage, LedgerOperationError> {
        read_pages::validate_page_limit(limit)
            .map_err(|error| StoreAccessError::Work(StorageError::Codec(error)))?;
        if before.is_some_and(|value| value < 1 || JsSafeU64::new(value).is_none()) {
            return Err(StoreAccessError::Work(StorageError::Codec(
                LedgerCodecError::Type("Transcript page cursor must be a positive integer".into()),
            )));
        }
        self.read_classified(chat_id, |entry| {
            assert_current(entry, view_id)?;
            read_raw_page(entry.database(), view_id, limit, before)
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
            if content_start_ordinal < current.content_start_ordinal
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
        .map_err(Into::into)
    }

    pub(crate) fn activity_tracker(&self) -> Option<Rc<ActivityTracker>> {
        self.state.borrow().connections.activity_tracker.clone()
    }

    pub(crate) fn read<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&mut ConnectionEntry) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        self.read_classified(chat_id, work).map_err(Into::into)
    }

    fn read_classified<T, E: FenceClass>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&mut ConnectionEntry) -> Result<T, E>,
    ) -> Result<T, StoreAccessError<E>> {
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
    ) -> Result<T, StoreAccessError<Box<dyn std::error::Error>>> {
        self.write_classified(chat_id, work)
    }

    pub(crate) fn write_classified<T, E: FenceClass + From<LedgerError>>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&mut ConnectionEntry) -> Result<T, E>,
    ) -> Result<T, StoreAccessError<E>> {
        self.require_open()?;
        let (result, due) = {
            let StoreState {
                connections,
                fences,
            } = &mut *self.state.borrow_mut();
            let checkpoint_allowed = connections.residency.require_admitting().is_ok();
            let mut due = None;
            let result = fences.write(
                chat_id,
                || connections.available(chat_id),
                |entry| -> Result<T, E> {
                    #[cfg(feature = "test-support")]
                    crate::storage_gate::sqlite_entered();
                    require_writable_ledger(entry)?;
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

    pub(crate) fn require_open(&self) -> Result<(), StoreClosed> {
        if self.shutdown.get() {
            return Err(StoreClosed);
        }
        Ok(())
    }

    pub(crate) fn seal(&self) {
        self.shutdown.set(true);
        self.trash_removals.close();
    }
}

#[derive(Debug)]
pub(crate) struct StoreClosed;

impl std::fmt::Display for StoreClosed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Transcript ledger store is closed")
    }
}

impl From<StoreClosed> for Box<dyn std::error::Error> {
    fn from(closed: StoreClosed) -> Self {
        closed.to_string().into()
    }
}

struct ConnectionCache {
    root_directory: String,
    staging: Rc<StagingViews>,
    cache_size: usize,
    activity_tracker: Option<Rc<ActivityTracker>>,
    entries: IndexMap<String, ConnectionEntry>,
    failed_close: IndexMap<String, ConnectionEntry>,
    open_failures: IndexMap<String, SharedLedgerFailure>,
    residency: residency::Residency,
}

impl ConnectionCache {
    fn available(
        &mut self,
        chat_id: &str,
    ) -> Result<&mut ConnectionEntry, StoreAccessError<Infallible>> {
        if let Some(failure) = self.open_fence(chat_id) {
            return Err(StoreAccessError::fenced(chat_id, failure));
        }
        self.available_pinned(chat_id)
            .map_err(StoreAccessError::Admission)
    }

    fn open_failure(&self, chat_id: &str) -> Option<Box<dyn std::error::Error>> {
        self.open_fence(chat_id)
            .map(|failure| failure.fenced(chat_id))
    }

    fn open_fence(&self, chat_id: &str) -> Option<&SharedLedgerFailure> {
        self.residency
            .close_failure(chat_id)
            .or_else(|| self.open_failures.get(chat_id))
    }
}

fn require_writable_ledger(entry: &ConnectionEntry) -> Result<(), LedgerError> {
    if entry.format == LedgerFormat::Legacy {
        return Err(LedgerError::LegacyLedgerReadOnly {
            chat_id: entry.chat_id.clone(),
        });
    }
    Ok(())
}

pub(crate) fn require_current(entry: &ConnectionEntry) -> Result<&TranscriptView, LedgerError> {
    entry
        .current
        .as_ref()
        .ok_or_else(|| LedgerError::ViewNotInitialized {
            chat_id: entry.chat_id.clone(),
        })
}

pub(crate) fn assert_current<'a>(
    entry: &'a ConnectionEntry,
    expected: &TranscriptViewId,
) -> Result<&'a TranscriptView, LedgerError> {
    let current = require_current(entry)?;
    if current.view_id != *expected {
        return Err(LedgerError::StaleView {
            chat_id: entry.chat_id.clone(),
            requested_view_id: expected.to_string(),
            current_view_id: current.view_id.to_string(),
        });
    }
    Ok(current)
}

fn validate_chat_directory_name(chat_id: &str) -> Result<(), LedgerCodecError> {
    if !is_chat_directory_name(chat_id) {
        return Err(LedgerCodecError::Type(
            "Chat ID is not a safe ledger directory name".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_content_start_ordinal(
    value: u64,
    row_count: usize,
) -> Result<(), LedgerCodecError> {
    if value < 1 || value > row_count as u64 + 1 {
        return Err(LedgerCodecError::Type(
            "Content-start ordinal must address the view or its append boundary".into(),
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
    let append = || -> LedgerResult<()> {
        with_warm_writer_io(entry, || {
            run_transaction(&entry.db, || {
                insert_encoded_rows(entry.database(), view_id, encoded, ordinal)
            })
        })
        .map_err(Into::into)
    };
    #[cfg(feature = "test-support")]
    crate::storage_gate::around_append(&rows[0], append)?;
    #[cfg(not(feature = "test-support"))]
    append()?;
    entry.next_ordinal += 1;
    entry.memory.resend.get_mut().record(view_id, &rows);
    entry
        .memory
        .maintenance
        .record_append(1, encoded_payload_bytes(encoded));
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

    use rusqlite::{
        Connection,
        hooks::{AuthAction, AuthContext, Authorization},
    };

    use super::*;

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
                Ok(Path::new(&entry.directory).join("ledger-v4.sqlite"))
            })
            .unwrap();
        (attempts, path)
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

    fn managed_with_cache(root: &tempfile::TempDir, size: usize) -> Rc<TranscriptLedgerStore> {
        Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions {
                    connection_cache_size: Some(size),
                    ..Default::default()
                },
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn tlv5_test_07_ledger_eviction_and_close_return_connections_to_baseline() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = managed_with_cache(&root, 2);
                for round in 0..4 {
                    let chats = ["cached", "evicted", "new"].map(|role| format!("{role}-{round}"));
                    let mut expected = Vec::new();
                    for (index, chat) in chats.iter().enumerate() {
                        if index == 2 {
                            let touched = store.with_installed_pin_for_test(&chats[0], |store| {
                                store.current_view(&chats[0])
                            });
                            assert!(touched.unwrap().is_some());
                        }
                        let pin = store.pin_chat_for_test(chat).await.unwrap();
                        let view = initialize(&store, chat);
                        let rows = store
                            .append(chat, &view.view_id, &[notice_draft(chat)])
                            .unwrap();
                        let mode = if index == 1 { "TRUNCATE" } else { "PASSIVE" };
                        let (checkpoints, database) =
                            observe_checkpoints(&store, chat, mode, Authorization::Allow);
                        let wal = database.with_file_name("ledger-v4.sqlite-wal");
                        assert!(wal.exists(), "{chat}");
                        drop(pin);
                        expected.push((rows, checkpoints, wal));
                    }

                    let candidate = store.idle_eviction_candidate().unwrap();
                    assert_eq!(candidate.chat_id(), chats[1]);
                    store.evict_if_idle(&candidate).await.unwrap();
                    assert!(store.idle_eviction_candidate().is_none());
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

                    store.close_chat_for_test(&chats[0]).await.unwrap();
                    assert_eq!(expected[0].1.load(Ordering::Relaxed), 1);
                    assert!(
                        !expected[0].2.exists(),
                        "explicitly closed SQLite handle is still open"
                    );
                    assert_eq!(expected[2].1.load(Ordering::Relaxed), 0);
                    store.close_chat_for_test(&chats[2]).await.unwrap();
                    {
                        let state = store.state.borrow();
                        assert!(state.connections.entries.is_empty());
                        assert!(state.connections.failed_close.is_empty());
                    }

                    let reopened = managed_with_cache(&root, 1);
                    for (chat, (rows, checkpoints, wal)) in chats.iter().zip(expected) {
                        assert_eq!(checkpoints.load(Ordering::Relaxed), 1, "{chat}");
                        assert!(!wal.exists(), "{chat}");
                        let reread = reopened
                            .with_pin_for_test(chat, |pinned| pinned.current_rows(chat))
                            .await
                            .unwrap();
                        assert_eq!(reread, rows, "{chat}");
                    }
                    reopened.close_for_test().await.unwrap();
                }
                store.close_for_test().await.unwrap();
            })
            .await;
    }
}
