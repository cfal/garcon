//! Ports `legacy/server/controller/chats/search/controller.ts`.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError,
    errors::{NamedError, abort_error_with_message, error_metadata, is_abort_error},
    event_loop_stalls::ActivityTracker,
    subscription::Subscription,
};
use garcon_contract::{
    chat_search::{
        CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS, CHAT_SEARCH_MAX_OFFSET,
        CHAT_SEARCH_MAX_PAGE_SIZE, CHAT_SEARCH_MAX_PREFIX_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
        ChatSearchFailedChat, ChatSearchFailureStage, ChatSearchIndexStatus, ChatSearchResponse,
        ChatSearchResultMode, ChatSearchSort, TranscriptSearchAllowedChat,
        TranscriptSearchQueryStatsV1, TranscriptSearchStatusV1,
        classify_chat_search_failure_recovery, compile_chat_search_query,
    },
    chat_types::ChatMessage,
    error_codes::ErrorCode,
};
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::{Number, is_integer, json::Opaque};
use garcon_ledger::{
    adoption::TranscriptAdoptionService,
    contracts::{LedgerRow, LedgerRowData, TranscriptView, TranscriptViewId},
    errors::{LedgerError, safe_fence_diagnostic},
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
    store::{
        LedgerAdmissionError, LedgerKey, ProbeFailure, TranscriptLedgerStore, TranscriptReadSignal,
        TranscriptWatermark,
    },
};
use garcon_search::{
    message_projector::project_search_message,
    query::TranscriptSearchOrder,
    rows::HistoricalSearchMessageRow,
    schema::{SearchChatStatus, SearchSyncMode},
    transcript_search_service::{
        SearchFrameSource, SearchServiceError, SearchStatusListener, TranscriptSearchRequest,
        TranscriptSearchService, TranscriptSearchSyncFrame, TranscriptSearchSyncRequest,
    },
    worker_protocol::ReaderSearch,
};
use serde_json::{Value, json};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::settings_coordinator::TranscriptSearchLifecycle;

const DEFAULT_SEARCH_TIMEOUT: Duration = Duration::from_secs(5);
const LEDGER_PAGE_ROWS: u64 = 512;
const LEDGER_FENCED_VIEW: &str = "ledger-fenced";
const LEDGER_UNADOPTED_VIEW: &str = "ledger-unadopted";

#[async_trait(?Send)]
pub trait TranscriptSearchAdoption {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptView>;
}

#[async_trait(?Send)]
impl<C> TranscriptSearchAdoption for TranscriptAdoptionService<C> {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptView> {
        let signal = Some(TranscriptReadSignal::new(signal));
        match key {
            Some(key) => {
                garcon_ledger::view_reader::TranscriptViewAdoption::ensure(self, key, signal).await
            }
            None => TranscriptAdoptionService::ensure(self, chat_id, signal).await,
        }
    }
}

pub struct TranscriptSearchControllerDeps {
    pub list_chat_ids: Rc<dyn Fn() -> Vec<String>>,
    pub has_chat: Rc<dyn Fn(&str) -> bool>,
    pub store: Rc<TranscriptLedgerStore>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub adoption: Rc<dyn TranscriptSearchAdoption>,
    pub service: Rc<TranscriptSearchService>,
    pub logger: Rc<dyn AgentLogger>,
    pub activities: Rc<ActivityTracker>,
    pub timeout: Option<Duration>,
}

pub struct TranscriptSearchOptions<'a> {
    pub query: &'a str,
    pub text_tokens: Option<&'a [String]>,
    pub allowed_chat_ids: &'a [String],
    pub sort: ChatSearchSort,
    pub mode: Option<ChatSearchResultMode>,
    pub offset: f64,
    pub limit: Option<f64>,
    pub snippet_limit: Option<f64>,
    pub signal: Option<&'a CancellationToken>,
}

#[derive(Default)]
struct Admissions {
    indexed: HashMap<String, TranscriptWatermark>,
    snapshots: HashMap<String, TranscriptWatermark>,
    adoption_failed: HashMap<String, String>,
    adopting: HashSet<String>,
    fenced: HashMap<String, String>,
}

#[derive(Clone)]
struct Tail {
    done: watch::Receiver<()>,
    key: Rc<()>,
}

impl Tail {
    fn new() -> (Self, watch::Sender<()>) {
        let (send, done) = watch::channel(());
        (
            Self {
                done,
                key: Rc::new(()),
            },
            send,
        )
    }

    async fn wait(mut self) {
        let _ = self.done.changed().await;
    }
}

pub struct TranscriptSearchController {
    deps: TranscriptSearchControllerDeps,
    weak: Weak<Self>,
    lifecycle_abort: CancellationToken,
    enabled: Cell<bool>,
    admission_failed: Cell<bool>,
    closed: Cell<bool>,
    enable_abort: RefCell<Option<CancellationToken>>,
    admissions: RefCell<Admissions>,
    unsubscribe: RefCell<Option<Subscription>>,
    resync_tail: RefCell<Option<Tail>>,
    chat_tails: RefCell<HashMap<String, Tail>>,
    dirty: RefCell<HashSet<String>>,
    commit_jobs: RefCell<HashMap<String, Option<LedgerKey>>>,
    ingest_pacer: IngestPacer,
    tasks: TaskTracker,
}

impl TranscriptSearchController {
    pub fn new(deps: TranscriptSearchControllerDeps) -> Rc<Self> {
        let controller = Rc::new_cyclic(|weak| Self {
            deps,
            weak: weak.clone(),
            lifecycle_abort: CancellationToken::new(),
            enabled: Cell::default(),
            admission_failed: Cell::default(),
            closed: Cell::default(),
            enable_abort: RefCell::default(),
            admissions: RefCell::default(),
            unsubscribe: RefCell::default(),
            resync_tail: RefCell::default(),
            chat_tails: RefCell::default(),
            dirty: RefCell::default(),
            commit_jobs: RefCell::default(),
            ingest_pacer: IngestPacer::default(),
            tasks: TaskTracker::new(),
        });
        let weak = controller.weak.clone();
        controller
            .unsubscribe
            .replace(Some(controller.deps.ledger.subscribe(Rc::new(
                move |event| {
                    if let Some(controller) = weak.upgrade() {
                        controller.on_commit(&event);
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                },
            ))));
        let weak = controller.weak.clone();
        controller.deps.service.set_resync_handler(Rc::new(move || {
            let run = weak
                .upgrade()
                .and_then(|controller| controller.track_resync());
            Box::pin(async move {
                if let Some(run) = run {
                    run.wait().await;
                }
                Ok(())
            })
        }));
        controller
    }

    async fn start(&self) -> ExecutorResult<()> {
        if self.closed.get() {
            return Err("Transcript search controller is closed".into());
        }
        if self.enabled.get() {
            return Ok(());
        }
        self.enable_abort
            .replace(Some(self.lifecycle_abort.child_token()));
        if let Err(error) = self.deps.service.enable(&self.lifecycle_abort).await {
            if let Some(abort) = self.enable_abort.take() {
                abort.cancel();
            }
            self.enabled.set(false);
            self.admission_failed.set(true);
            return Err(error.into());
        }
        self.enabled.set(true);
        self.admission_failed.set(false);
        self.track_resync();
        Ok(())
    }

    pub async fn initialize(&self, enabled: bool) -> ExecutorResult<()> {
        if enabled {
            self.start().await
        } else {
            self.disable_and_delete().await
        }
    }

    pub fn status(&self) -> TranscriptSearchStatusV1 {
        self.deps.service.status()
    }

    pub fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        self.deps.service.query_stats()
    }

    pub fn on_status_changed(&self, listener: SearchStatusListener) -> Subscription {
        self.deps.service.on_status_changed(listener)
    }

    fn enabled(&self) -> bool {
        self.enabled.get() && !self.closed.get()
    }

    pub fn validate_result_view(&self, chat_id: &str, view: &str) -> ExecutorResult<bool> {
        if !self.enabled() || !(self.deps.has_chat)(chat_id) {
            return Ok(false);
        }
        match self.deps.store.existing_current_view(chat_id) {
            Ok(current) => Ok(current.is_some_and(|current| current.view_id.as_str() == view)),
            Err(error)
                if fenced(error.as_ref())
                    || matches!(
                        error.downcast_ref::<LedgerAdmissionError>(),
                        Some(
                            LedgerAdmissionError::Unprobed
                                | LedgerAdmissionError::Retired
                                | LedgerAdmissionError::UnknownChat
                        )
                    ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn search(
        &self,
        options: TranscriptSearchOptions<'_>,
    ) -> ExecutorResult<ChatSearchResponse> {
        if !self.enabled() {
            return Err(if self.admission_failed.get() || self.closed.get() {
                unavailable(
                    ErrorCode::SEARCH_INDEX_UNAVAILABLE,
                    "Transcript search is unavailable",
                    true,
                )
            } else {
                unavailable(
                    ErrorCode::TRANSCRIPT_SEARCH_DISABLED,
                    "Transcript search is disabled",
                    false,
                )
            }
            .into());
        }
        let execution = self
            .enable_abort
            .borrow()
            .as_ref()
            .map_or_else(CancellationToken::new, CancellationToken::child_token);
        let timeout = self.deps.timeout.unwrap_or(DEFAULT_SEARCH_TIMEOUT);
        let deadline = tokio::time::sleep_until(Instant::now() + timeout);
        let timeout_signal = execution.clone();
        let cancel = async {
            deadline.await;
            timeout_signal.cancel();
        };
        let search = self.search_current_views(&options, &execution);
        tokio::pin!(search);
        let result = tokio::select! {
            biased;
            result = &mut search => result,
            () = cancel => search.await,
        };
        result.map_err(|error| {
            let js_abort = error
                .downcast_ref::<SearchServiceError>()
                .is_some_and(|error| matches!(error, SearchServiceError::Aborted));
            if js_abort && options.signal.is_some_and(CancellationToken::is_cancelled) {
                return abort_error_with_message("Aborted").into();
            }
            self.translate_search_error(error.as_ref()).into()
        })
    }

    async fn search_current_views(
        &self,
        options: &TranscriptSearchOptions<'_>,
        execution: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        if options.signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(SearchServiceError::Aborted.into());
        }
        let start = Instant::now();
        let (allowed, failures, unindexed, unique) = self.admit(options.allowed_chat_ids);
        let snapshot_ms = elapsed_ms(start);
        let mode = options.mode.unwrap_or(ChatSearchResultMode::Page);
        let snippet_limit = clamp(
            options.snippet_limit,
            1,
            CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
            CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
        );
        let offset = clamp(Some(options.offset), 0, CHAT_SEARCH_MAX_OFFSET, 0);
        if mode == ChatSearchResultMode::Prefix && (offset != 0 || snippet_limit != 1) {
            return Err(NamedError {
                name: "RangeError".into(),
                message: "Invalid transcript search prefix projection".into(),
                code: None,
            }
            .into());
        }
        let compile_started = Instant::now();
        let query = compile_chat_search_query(options.query, options.text_tokens);
        let clause_count = query.clauses.len();
        let compile_ms = elapsed_ms(compile_started);
        let order = match options.sort {
            ChatSearchSort::Relevance => TranscriptSearchOrder::Relevance,
            _ => TranscriptSearchOrder::Allowlist,
        };
        let limit = clamp(
            options.limit,
            1,
            match mode {
                ChatSearchResultMode::Page => CHAT_SEARCH_MAX_PAGE_SIZE,
                ChatSearchResultMode::Prefix => CHAT_SEARCH_MAX_PREFIX_SIZE,
            },
            CHAT_SEARCH_DEFAULT_PAGE_SIZE,
        );
        let allowed_views: HashMap<_, _> = allowed
            .iter()
            .map(|chat| (chat.chat_id.clone(), chat.transcript_view_id.clone()))
            .collect();
        let mut result = match self
            .deps
            .service
            .search(TranscriptSearchRequest {
                search: ReaderSearch {
                    query,
                    order,
                    mode,
                    offset,
                    limit,
                    snippet_limit: snippet_limit as usize,
                },
                allowed_chats: allowed,
                admission_signal: options.signal,
                execution_signal: execution,
            })
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if matches!(
                    error,
                    SearchServiceError::Timeout | SearchServiceError::Aborted
                ) && !options.signal.is_some_and(CancellationToken::is_cancelled)
                {
                    self.warn(
                        "Transcript search controller timed out",
                        "SEARCH_TIMEOUT",
                        [
                            (
                                "requestedCandidateCount",
                                json!(options.allowed_chat_ids.len()),
                            ),
                            ("uniqueCandidateCount", json!(unique)),
                            ("admittedChatCount", json!(allowed_views.len())),
                            ("controllerFailureCount", json!(failures.len())),
                            ("unindexedChatCount", json!(unindexed)),
                            ("clauseCount", json!(clause_count)),
                            ("snapshotMs", json!(snapshot_ms)),
                            ("compileMs", json!(compile_ms)),
                            ("totalMs", json!(elapsed_ms(start))),
                        ],
                    );
                }
                return Err(error.into());
            }
        };
        let total_results = result.results.len();
        let mut results = Vec::with_capacity(total_results);
        for row in result.results.drain(..) {
            if allowed_views.get(&row.chat_id) == Some(&row.transcript_view_id)
                && self.validate_result_view(&row.chat_id, &row.transcript_view_id)?
            {
                results.push(row);
            }
        }
        Ok(ChatSearchResponse {
            query: options.query.into(),
            mode: result.mode,
            snippet_limit: Number(result.snippet_limit as f64),
            removed_stale_result_count: (total_results - results.len()) as u64,
            results,
            page: result.page,
            index: merge_search_failures(result.index, failures, unindexed),
        })
    }

    fn admit(
        &self,
        ids: &[String],
    ) -> (
        Vec<TranscriptSearchAllowedChat>,
        Vec<ChatSearchFailedChat>,
        u64,
        usize,
    ) {
        let state = self.admissions.borrow();
        let mut unique = HashSet::new();
        let mut allowed = Vec::new();
        let mut failures = Vec::new();
        let mut unindexed = 0;
        for id in ids.iter().filter(|id| unique.insert(*id)) {
            if let Some(snapshot) = state.snapshots.get(id) {
                allowed.push(TranscriptSearchAllowedChat {
                    chat_id: id.clone(),
                    transcript_view_id: snapshot.view_id.to_string(),
                    through_ordinal: snapshot.ordinal,
                });
            } else if let Some(code) = state.fenced.get(id) {
                failures.push(search_failure_detail(
                    id,
                    ChatSearchFailureStage::Ledger,
                    code,
                ));
            } else if let Some(code) = state.adoption_failed.get(id) {
                failures.push(search_failure_detail(
                    id,
                    ChatSearchFailureStage::Adoption,
                    code,
                ));
            } else {
                unindexed += 1;
            }
        }
        (allowed, failures, unindexed, unique.len())
    }

    fn translate_search_error(&self, error: &(dyn Error + 'static)) -> DomainError {
        let message = error.to_string();
        if message == "SEARCH_TIMEOUT" || is_abort(error) {
            return unavailable(
                ErrorCode::SEARCH_TIMEOUT,
                "Transcript search timed out",
                true,
            );
        }
        if message == "SEARCH_INDEX_BUSY" {
            return unavailable(
                ErrorCode::SEARCH_INDEX_BUSY,
                "Transcript search is busy",
                true,
            );
        }
        let name = error_metadata(error).name;
        let name = if name.len() <= 64
            && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            name
        } else {
            "UNKNOWN"
        };
        self.warn(
            "Transcript search request failed",
            safe_code(&message).unwrap_or("SEARCH_INTERNAL"),
            [("errorName", json!(name))],
        );
        unavailable(
            ErrorCode::SEARCH_INDEX_UNAVAILABLE,
            "Transcript search is unavailable",
            true,
        )
    }
}

fn unavailable(code: ErrorCode, message: &str, retryable: bool) -> DomainError {
    DomainError::new(
        code,
        message,
        if code == ErrorCode::TRANSCRIPT_SEARCH_DISABLED {
            409
        } else {
            503
        },
        retryable,
    )
}

fn elapsed_ms(started: Instant) -> u64 {
    (started.elapsed().as_secs_f64() * 1000.0).round() as u64
}

fn safe_code(value: &str) -> Option<&str> {
    (value.len() <= 64
        && value.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some(value)
}

fn is_abort(error: &(dyn Error + 'static)) -> bool {
    is_abort_error(error)
        || error
            .downcast_ref::<SearchServiceError>()
            .is_some_and(|error| matches!(error, SearchServiceError::Aborted))
}

fn clamp(value: Option<f64>, minimum: u64, maximum: u64, default: u64) -> u64 {
    value
        .filter(|&value| is_integer(value))
        .map_or(default, |value| {
            value.clamp(minimum as f64, maximum as f64) as u64
        })
}

fn search_failure_detail(
    chat_id: &str,
    stage: ChatSearchFailureStage,
    code: &str,
) -> ChatSearchFailedChat {
    let recovery = classify_chat_search_failure_recovery(&stage, code);
    ChatSearchFailedChat {
        chat_id: chat_id.into(),
        transcript_view_id: None,
        stage,
        error_code: code.into(),
        indexed_through_ordinal: None,
        target_through_ordinal: None,
        recovery,
    }
}

fn merge_search_failures(
    mut index: ChatSearchIndexStatus,
    mut failures: Vec<ChatSearchFailedChat>,
    unindexed: u64,
) -> ChatSearchIndexStatus {
    index.failed_chat_count += failures.len() as u64;
    failures.sort_by(|left, right| {
        garcon_js::collation::Collation::english().compare(&left.chat_id, &right.chat_id)
    });
    let mut seen = HashSet::new();
    index.failed_chats = failures
        .into_iter()
        .chain(index.failed_chats)
        .filter(|failure| seen.insert(failure.chat_id.clone()))
        .take(CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS)
        .collect();
    index.unindexed_chat_count = unindexed;
    index.failed_chats_omitted_count = index
        .failed_chat_count
        .saturating_sub(index.failed_chats.len() as u64);
    index
}

fn fenced(error: &(dyn Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    )
}

impl TranscriptSearchController {
    fn capture_chat_key(&self, chat_id: &str) -> ExecutorResult<Option<LedgerKey>> {
        self.deps
            .ledger
            .has_managed_lifecycle()
            .then(|| self.deps.store.capture_chat_key(chat_id))
            .transpose()
    }

    fn key_is_current(&self, chat_id: &str, key: Option<&LedgerKey>) -> bool {
        (self.deps.has_chat)(chat_id)
            && key.is_none_or(|key| {
                self.deps
                    .store
                    .capture_chat_key(chat_id)
                    .is_ok_and(|current| current == *key)
            })
    }

    pub fn catalog_may_have_changed(&self, chat_id: &str) {
        let Ok(key) = self.capture_chat_key(chat_id) else {
            return;
        };
        let mut admissions = self.admissions.borrow_mut();
        admissions.adoption_failed.remove(chat_id);
        if !self.enabled() || admissions.adopting.contains(chat_id) {
            return;
        }
        drop(admissions);
        self.note_catalog_total();
        self.schedule(
            chat_id,
            "catalog-refresh",
            move |controller, id| async move { controller.sync_catalog_chat(&id, key.as_ref()).await },
        );
    }

    pub(super) fn schedule_source_available(self: &Rc<Self>, chat_id: String) {
        let Ok(key) = self.capture_chat_key(&chat_id) else {
            return;
        };
        let index = self.clone();
        self.tasks
            .spawn_local(async move { index.source_available(&chat_id, key.as_ref()).await });
    }

    async fn source_available(&self, chat_id: &str, key: Option<&LedgerKey>) {
        let resync = self.resync_tail.borrow().clone();
        if let Some(resync) = resync {
            resync.wait().await;
        }
        let tail = self.chat_tails.borrow().get(chat_id).cloned();
        if let Some(tail) = tail {
            tail.wait().await;
        }
        if (key.is_none() || self.key_is_current(chat_id, key))
            && self
                .admissions
                .borrow()
                .adoption_failed
                .contains_key(chat_id)
        {
            self.catalog_may_have_changed(chat_id);
        }
    }

    pub fn delete_chat(&self, chat_id: &str) {
        self.forget_chat(chat_id);
        if !self.enabled() {
            return;
        }
        self.note_catalog_total();
        self.schedule(chat_id, "delete", |controller, id| async move {
            controller.deps.service.delete_chat(id).await?;
            Ok(())
        });
    }

    fn note_catalog_total(&self) {
        if let Err(error) = self
            .deps
            .service
            .set_catalog_chat_total((self.deps.list_chat_ids)().len() as u64)
        {
            self.warn_catalog_failure("catalog-total", &error);
        }
    }

    fn track_resync(&self) -> Option<Tail> {
        let controller = self.weak.upgrade()?;
        let (tail, done) = Tail::new();
        let previous = self.resync_tail.replace(Some(tail.clone()));
        self.tasks.spawn_local(async move {
            if let Some(previous) = previous {
                previous.wait().await;
            }
            if let Err(error) = controller.resync_all().await {
                controller.warn_catalog_failure("synchronization", error.as_ref());
            }
            drop(done);
        });
        Some(tail)
    }

    async fn drain_jobs(&self) {
        let resync = self.resync_tail.borrow().clone();
        if let Some(resync) = resync {
            resync.wait().await;
        }
        let jobs: Vec<_> = self.chat_tails.borrow().values().cloned().collect();
        for job in jobs {
            job.wait().await;
        }
        self.chat_tails.borrow_mut().clear();
        self.dirty.borrow_mut().clear();
        self.commit_jobs.borrow_mut().clear();
        self.admissions.replace(Admissions::default());
    }

    pub async fn disable_and_delete(&self) -> ExecutorResult<()> {
        if self.closed.get() {
            return Err("Transcript search controller is closed".into());
        }
        self.enabled.set(false);
        self.admission_failed.set(false);
        self.cancel_enable();
        self.drain_jobs().await;
        self.deps
            .service
            .disable_and_delete(&CancellationToken::new())
            .await?;
        Ok(())
    }

    pub(super) async fn close(&self, timeout: std::time::Duration) -> ExecutorResult<()> {
        if self.closed.replace(true) {
            return Ok(());
        }
        self.enabled.set(false);
        self.cancel_enable();
        self.lifecycle_abort.cancel();
        drop(self.unsubscribe.take());
        self.tasks.close();
        let drained = tokio::time::timeout(timeout, self.tasks.wait()).await;
        if drained.is_ok() {
            self.drain_jobs().await;
        }
        self.deps.service.close().await;
        drained.map_err(|_| "server: transcript search drain timed out".into())
    }

    fn cancel_enable(&self) {
        if let Some(enable) = self.enable_abort.take() {
            enable.cancel();
        }
    }

    async fn catalog_snapshot(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        operation: &str,
    ) -> ExecutorResult<Option<TranscriptWatermark>> {
        let result = self.read_catalog_snapshot(chat_id, key).await;
        if key.is_some() && !self.key_is_current(chat_id, key) {
            return Ok(None);
        }
        match result {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                if error.is::<ProbeFailure>() {
                    self.warn_index_failure(chat_id, operation, error.as_ref());
                    return Ok(None);
                }
                {
                    let mut state = self.admissions.borrow_mut();
                    state.adopting.remove(chat_id);
                    state.indexed.remove(chat_id);
                    state.snapshots.remove(chat_id);
                }
                if is_abort(error.as_ref()) && !self.enabled() {
                    return Err(error);
                }
                if !(self.deps.has_chat)(chat_id) {
                    self.forget_chat(chat_id);
                    return Ok(None);
                }
                let code = search_failure_code(error.as_ref());
                let view = if fenced(error.as_ref()) {
                    let mut state = self.admissions.borrow_mut();
                    state.fenced.insert(chat_id.into(), code.clone());
                    state.adoption_failed.remove(chat_id);
                    LEDGER_FENCED_VIEW
                } else {
                    let mut state = self.admissions.borrow_mut();
                    state.fenced.remove(chat_id);
                    state.adoption_failed.insert(chat_id.into(), code.clone());
                    LEDGER_UNADOPTED_VIEW
                };
                if let Err(mark) = self
                    .deps
                    .service
                    .mark_chat_unavailable(chat_id.into(), view.into(), code)
                    .await
                {
                    self.warn_index_failure(chat_id, operation, &mark);
                }
                self.warn_index_failure(chat_id, operation, error.as_ref());
                Ok(None)
            }
        }
    }

    async fn read_catalog_snapshot(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
    ) -> ExecutorResult<Option<TranscriptWatermark>> {
        let view = self
            .pace("ledger open", async {
                let _pin = if let Some(key) = key {
                    let Some(pin) = self.deps.store.probe_existing_pinned(key).await? else {
                        return Ok(None);
                    };
                    Some(pin)
                } else {
                    None
                };
                self.deps.store.existing_current_view(chat_id)
            })
            .await?;
        if key.is_some() && !self.key_is_current(chat_id, key) {
            return Ok(None);
        }
        let view = match view {
            Some(view) => view,
            None => {
                self.admissions.borrow_mut().adopting.insert(chat_id.into());
                let signal = self
                    .enable_abort
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| self.lifecycle_abort.clone());
                let adopted = self
                    .pace("adoption", async {
                        if !self.key_is_current(chat_id, key) {
                            return Ok(None);
                        }
                        self.deps
                            .adoption
                            .ensure(chat_id, key, &signal)
                            .await
                            .map(Some)
                    })
                    .await;
                if key.is_some() && !self.key_is_current(chat_id, key) {
                    return Ok(None);
                }
                self.admissions.borrow_mut().adopting.remove(chat_id);
                let Some(view) = adopted? else {
                    if key.is_none() {
                        self.forget_chat(chat_id);
                    }
                    return Ok(None);
                };
                view
            }
        };
        let watermark = self
            .pace("watermark", async {
                let _pin = if let Some(key) = key {
                    Some(
                        self.deps
                            .store
                            .probe_existing_pinned(key)
                            .await?
                            .ok_or("SEARCH_VIEW_MISMATCH")?,
                    )
                } else {
                    None
                };
                if !self.key_is_current(chat_id, key) {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                let watermark = self.deps.store.high_watermark(chat_id)?;
                if watermark.view_id != view.view_id {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                self.set_snapshot(chat_id, Some(watermark.clone()));
                Ok::<_, Box<dyn Error>>(watermark)
            })
            .await?;
        if !self.key_is_current(chat_id, key) {
            if key.is_none() {
                self.forget_chat(chat_id);
            }
            return Ok(None);
        }
        Ok(Some(watermark))
    }

    async fn resync_all(self: &Rc<Self>) -> ExecutorResult<()> {
        if !self.enabled() {
            return Ok(());
        }
        let started = Instant::now();
        let states = match self.deps.service.chat_states().await {
            Ok(states) => states,
            Err(error) => {
                self.deps
                    .service
                    .record_resync_failure(&resync_failure_code(&error));
                return Err(error.into());
            }
        };
        let by_id: HashMap<_, _> = states
            .iter()
            .map(|state| (state.chat_id.as_str(), state))
            .collect();
        let mut registry = HashSet::new();
        let chat_ids: Vec<_> = (self.deps.list_chat_ids)()
            .into_iter()
            .filter(|id| registry.insert(id.clone()))
            .map(|id| {
                let key = self.capture_chat_key(&id);
                (id, key)
            })
            .collect();
        let scope = self.deps.service.begin_resync(chat_ids.len() as u64)?;
        let (mut current, mut jobs, mut deletions, mut failures) = (0, 0, 0, 0);
        let result = async {
            for (chat_id, key) in chat_ids.iter() {
                if !self.enabled() {
                    return Ok(false);
                }
                let Ok(key) = key else {
                    failures += 1;
                    scope.chat_settled()?;
                    continue;
                };
                let snapshot = self.catalog_snapshot(chat_id, key.as_ref(), "resync").await;
                if let Ok(Some(snapshot)) = &snapshot
                    && (key.is_none() || self.key_is_current(chat_id, key.as_ref()))
                {
                    if let Some(state) = by_id.get(chat_id.as_str())
                        && state.status == SearchChatStatus::Indexed
                        && state.transcript_view_id == snapshot.view_id.as_str()
                        && state.indexed_through >= snapshot.ordinal
                    {
                        self.admissions.borrow_mut().indexed.insert(
                            chat_id.clone(),
                            TranscriptWatermark {
                                view_id: snapshot.view_id.clone(),
                                ordinal: state.indexed_through,
                            },
                        );
                        current += 1;
                    } else {
                        jobs += 1;
                        let key = key.clone();
                        let run =
                            self.schedule(chat_id, "resync", move |controller, id| async move {
                                controller.sync_current_chat(&id, key.as_ref()).await
                            });
                        if let Some(run) = run {
                            run.wait().await;
                        }
                    }
                } else {
                    failures += 1;
                }
                scope.chat_settled()?;
                snapshot?;
            }
            for state in &states {
                let id = &state.chat_id;
                if registry.contains(id) || (self.deps.has_chat)(id) {
                    continue;
                }
                {
                    let mut admissions = self.admissions.borrow_mut();
                    admissions.snapshots.remove(id);
                    admissions.fenced.remove(id);
                }
                deletions += 1;
                let run = self.schedule(id, "prune", |controller, id| async move {
                    if !(controller.deps.has_chat)(&id) {
                        controller.deps.service.delete_chat(id).await?;
                    }
                    Ok(())
                });
                if let Some(run) = run {
                    run.wait().await;
                }
            }
            if self.enabled() {
                scope.complete()?;
            }
            Ok::<_, Box<dyn Error>>(true)
        }
        .await;
        match result {
            Err(error) => {
                scope.fail(&resync_failure_code(error.as_ref()));
                Err(error)
            }
            Ok(false) => Ok(()),
            Ok(true) => {
                self.deps.logger.info(
                    "Transcript search resync complete",
                    Some(&fields(
                        "SEARCH_RESYNC_COMPLETE",
                        [
                            ("chats", json!(chat_ids.len())),
                            ("current", json!(current)),
                            ("jobs", json!(jobs)),
                            ("deletions", json!(deletions)),
                            ("failures", json!(failures)),
                            ("wallMs", json!(elapsed_ms(started))),
                        ],
                    )),
                );
                Ok(())
            }
        }
    }

    async fn sync_catalog_chat(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
    ) -> ExecutorResult<()> {
        if !self.enabled() || (key.is_some() && !self.key_is_current(chat_id, key)) {
            return Ok(());
        }
        if !(self.deps.has_chat)(chat_id) {
            self.forget_chat(chat_id);
            self.deps.service.delete_chat(chat_id.into()).await?;
            return Ok(());
        }
        if let Some(snapshot) = self
            .catalog_snapshot(chat_id, key, "catalog-refresh")
            .await?
        {
            let current = self
                .admissions
                .borrow()
                .indexed
                .get(chat_id)
                .is_some_and(|cached| {
                    cached.view_id == snapshot.view_id && cached.ordinal >= snapshot.ordinal
                });
            if !current {
                self.sync_current_chat(chat_id, key).await?;
            }
        }
        Ok(())
    }

    async fn sync_current_chat(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
    ) -> ExecutorResult<()> {
        if key.is_none() && !(self.deps.has_chat)(chat_id) {
            self.forget_chat(chat_id);
            return Ok(());
        }
        let snapshot = async {
            let _pin = if let Some(key) = key {
                let Some(pin) = self.deps.store.probe_existing_pinned(key).await? else {
                    return Ok(None);
                };
                Some(pin)
            } else {
                None
            };
            let Some(view) = self.deps.store.existing_current_view(chat_id)? else {
                return Ok(None);
            };
            let ordinal = self.deps.store.high_watermark(chat_id)?.ordinal;
            Ok::<_, Box<dyn Error>>(Some(TranscriptWatermark {
                view_id: view.view_id,
                ordinal,
            }))
        }
        .await;
        if !self.key_is_current(chat_id, key) {
            return Ok(());
        }
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) if fenced(error.as_ref()) => {
                let code = search_failure_code(error.as_ref());
                {
                    let mut state = self.admissions.borrow_mut();
                    state.indexed.remove(chat_id);
                    state.snapshots.remove(chat_id);
                    state.fenced.insert(chat_id.into(), code.clone());
                }
                self.deps
                    .service
                    .mark_chat_unavailable(chat_id.into(), LEDGER_FENCED_VIEW.into(), code)
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        self.set_snapshot(chat_id, snapshot.clone());
        let Some(snapshot) = snapshot else {
            self.admissions.borrow_mut().indexed.remove(chat_id);
            return Ok(());
        };
        self.sync_chat(chat_id, key, &snapshot, SearchSyncMode::Replace, 0)
            .await?;
        self.indexed(chat_id, key, snapshot);
        Ok(())
    }

    fn on_commit(&self, event: &TranscriptCommitEvent) {
        if !self.enabled() {
            return;
        }
        let (chat, snapshot) = match event {
            TranscriptCommitEvent::Rows {
                chat_id,
                view_id,
                rows,
                ..
            } => {
                let Some(row) = rows.last() else {
                    return;
                };
                (
                    chat_id,
                    Some(TranscriptWatermark {
                        view_id: view_id.clone(),
                        ordinal: row.ordinal,
                    }),
                )
            }
            TranscriptCommitEvent::Session {
                chat_id,
                view_id,
                row,
            }
            | TranscriptCommitEvent::Permission {
                chat_id,
                view_id,
                row,
                ..
            }
            | TranscriptCommitEvent::RunEnded {
                chat_id,
                view_id,
                row,
                ..
            } => (
                chat_id,
                Some(TranscriptWatermark {
                    view_id: view_id.clone(),
                    ordinal: row.ordinal,
                }),
            ),
            TranscriptCommitEvent::ViewReplaced { chat_id, .. } => (chat_id, None),
        };
        if !(self.deps.has_chat)(chat) {
            self.forget_chat(chat);
            return;
        }
        let Ok(key) = self.capture_chat_key(chat) else {
            return;
        };
        self.set_snapshot(chat, snapshot);
        self.admissions.borrow_mut().adoption_failed.remove(chat);
        self.dirty.borrow_mut().insert(chat.clone());
        {
            let mut jobs = self.commit_jobs.borrow_mut();
            if jobs.get(chat) == Some(&key) {
                return;
            }
            jobs.insert(chat.clone(), key.clone());
        }
        self.schedule(chat, "commit", move |controller, id| async move {
            while controller.enabled()
                && (key.is_none() || controller.key_is_current(&id, key.as_ref()))
                && controller.dirty.borrow_mut().remove(&id)
            {
                if let Err(error) = controller.sync_committed_chat(&id, key.as_ref()).await {
                    controller.warn_index_failure(&id, "append", error.as_ref());
                }
            }
            let mut jobs = controller.commit_jobs.borrow_mut();
            if jobs.get(&id) == Some(&key) {
                jobs.remove(&id);
            }
            Ok(())
        });
    }

    async fn sync_committed_chat(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
    ) -> ExecutorResult<()> {
        if !self.key_is_current(chat_id, key) {
            if key.is_none() {
                self.forget_chat(chat_id);
            }
            return Ok(());
        }
        let (target, indexed) = {
            let state = self.admissions.borrow();
            (
                state.snapshots.get(chat_id).cloned(),
                state.indexed.get(chat_id).cloned(),
            )
        };
        let (Some(target), Some(indexed)) = (target, indexed) else {
            return self.sync_current_chat(chat_id, key).await;
        };
        if target.view_id != indexed.view_id {
            return self.sync_current_chat(chat_id, key).await;
        }
        if indexed.ordinal >= target.ordinal {
            return Ok(());
        }
        match self
            .sync_chat(
                chat_id,
                key,
                &target,
                SearchSyncMode::Append,
                indexed.ordinal,
            )
            .await
        {
            Ok(()) => {
                self.indexed(chat_id, key, target);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.to_string().as_str(),
                    "SEARCH_INDEX_GAP" | "SEARCH_VIEW_MISMATCH"
                ) =>
            {
                if key.is_none() || self.key_is_current(chat_id, key) {
                    self.sync_current_chat(chat_id, key).await?;
                }
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn sync_chat(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        snapshot: &TranscriptWatermark,
        mode: SearchSyncMode,
        after: u64,
    ) -> Result<(), SearchServiceError> {
        let (chat, view, through) = (
            chat_id.to_owned(),
            snapshot.view_id.clone(),
            snapshot.ordinal,
        );
        let controller = self.weak.clone();
        let key = key.cloned();
        self.deps
            .service
            .sync_chat(TranscriptSearchSyncRequest {
                mode,
                chat_id: chat.clone(),
                transcript_view_id: view.to_string(),
                expected_after_ordinal: after,
                target_through: through,
                source: Rc::new(move |cursor| {
                    Box::new(LedgerFrames {
                        owner: controller.clone(),
                        chat_id: chat.clone(),
                        key: key.clone(),
                        view: view.clone(),
                        through,
                        cursor,
                    })
                }),
            })
            .await
    }

    fn schedule<F, Fut>(&self, chat_id: &str, operation: &'static str, work: F) -> Option<Tail>
    where
        F: FnOnce(Rc<Self>, String) -> Fut + 'static,
        Fut: Future<Output = ExecutorResult<()>> + 'static,
    {
        let owner = self.weak.upgrade()?;
        let id = chat_id.to_owned();
        let (tail, done) = Tail::new();
        let previous = self
            .chat_tails
            .borrow_mut()
            .insert(id.clone(), tail.clone());
        let key = tail.key.clone();
        self.tasks.spawn_local(async move {
            if let Some(previous) = previous {
                previous.wait().await;
            }
            if let Err(error) = work(owner.clone(), id.clone()).await {
                owner.warn_index_failure(&id, operation, error.as_ref());
            }
            let mut tails = owner.chat_tails.borrow_mut();
            if tails
                .get(&id)
                .is_some_and(|tail| Rc::ptr_eq(&tail.key, &key))
            {
                tails.remove(&id);
            }
            drop(done);
        });
        Some(tail)
    }

    fn set_snapshot(&self, chat_id: &str, snapshot: Option<TranscriptWatermark>) {
        let mut state = self.admissions.borrow_mut();
        state.fenced.remove(chat_id);
        if let Some(snapshot) = snapshot {
            state.adoption_failed.remove(chat_id);
            state.snapshots.insert(chat_id.into(), snapshot);
        } else {
            state.snapshots.remove(chat_id);
        }
    }

    fn indexed(&self, chat_id: &str, key: Option<&LedgerKey>, snapshot: TranscriptWatermark) {
        if self.key_is_current(chat_id, key) {
            self.admissions
                .borrow_mut()
                .indexed
                .insert(chat_id.into(), snapshot);
        } else if key.is_none() {
            self.forget_chat(chat_id);
        }
    }

    fn forget_chat(&self, chat_id: &str) {
        self.dirty.borrow_mut().remove(chat_id);
        self.commit_jobs.borrow_mut().remove(chat_id);
        let mut state = self.admissions.borrow_mut();
        state.indexed.remove(chat_id);
        state.snapshots.remove(chat_id);
        state.adoption_failed.remove(chat_id);
        state.adopting.remove(chat_id);
        state.fenced.remove(chat_id);
    }

    fn warn(
        &self,
        message: &str,
        code: &str,
        values: impl IntoIterator<Item = (&'static str, Value)>,
    ) {
        self.deps.logger.warn(message, Some(&fields(code, values)));
    }

    fn warn_index_failure(&self, chat_id: &str, operation: &str, error: &(dyn Error + 'static)) {
        self.warn(
            "Transcript search indexing job failed",
            &search_failure_code(error),
            [("chatId", json!(chat_id)), ("operation", json!(operation))],
        );
    }

    fn warn_catalog_failure(&self, operation: &str, error: &(dyn Error + 'static)) {
        self.warn(
            "Transcript search catalog job failed",
            &resync_failure_code(error),
            [("operation", json!(operation))],
        );
    }

    async fn pace<T>(&self, activity: &str, work: impl Future<Output = T>) -> T {
        let mut debt = self.ingest_pacer.debt_ms.lock().await;
        let started = Instant::now();
        let result = self
            .deps
            .activities
            .with_activity(&format!("search {activity}"), work)
            .await;
        *debt += started.elapsed().as_secs_f64() * 1000.0;
        let milliseconds = debt.floor();
        *debt -= milliseconds;
        sleep(Duration::from_millis(milliseconds as u64)).await;
        result
    }
}

#[async_trait(?Send)]
impl TranscriptSearchLifecycle for TranscriptSearchController {
    async fn start(&self) -> ExecutorResult<()> {
        TranscriptSearchController::start(self).await
    }

    async fn disable_and_delete(&self) -> ExecutorResult<()> {
        TranscriptSearchController::disable_and_delete(self).await
    }
}

#[derive(Default)]
struct IngestPacer {
    debt_ms: Mutex<f64>,
}

struct LedgerFrames {
    owner: Weak<TranscriptSearchController>,
    chat_id: String,
    key: Option<LedgerKey>,
    view: TranscriptViewId,
    through: u64,
    cursor: u64,
}

#[async_trait(?Send)]
impl SearchFrameSource for LedgerFrames {
    async fn next(&mut self) -> ExecutorResult<Option<TranscriptSearchSyncFrame>> {
        let owner = self.owner.upgrade().ok_or("SEARCH_VIEW_MISMATCH")?;
        if self.key.is_some() && !owner.key_is_current(&self.chat_id, self.key.as_ref()) {
            return Err("SEARCH_VIEW_MISMATCH".into());
        }
        if self.cursor >= self.through {
            return Ok(None);
        }
        let frame = owner
            .pace("ledger page", async {
                let _pin = if let Some(key) = self.key.as_ref() {
                    Some(
                        owner
                            .deps
                            .store
                            .probe_existing_pinned(key)
                            .await?
                            .ok_or("SEARCH_VIEW_MISMATCH")?,
                    )
                } else {
                    None
                };
                if !owner.key_is_current(&self.chat_id, self.key.as_ref()) {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                let page = owner
                    .deps
                    .store
                    .replay_rows(
                        &self.chat_id,
                        &self.view,
                        self.cursor,
                        self.through,
                        LEDGER_PAGE_ROWS,
                    )
                    .map_err(|error| {
                        if matches!(
                            error.downcast_ref::<LedgerError>(),
                            Some(LedgerError::Fenced { .. } | LedgerError::StaleView { .. })
                        ) {
                            "SEARCH_VIEW_MISMATCH".into()
                        } else {
                            error
                        }
                    })?;
                self.cursor = page.last().ok_or("SEARCH_INDEX_GAP")?.ordinal;
                Ok::<_, Box<dyn Error>>(TranscriptSearchSyncFrame {
                    rows: searchable_rows(page),
                    advance_to: self.cursor.min(self.through),
                })
            })
            .await?;
        if self.key.is_some()
            && (!owner.key_is_current(&self.chat_id, self.key.as_ref())
                || !owner.validate_result_view(&self.chat_id, self.view.as_str())?)
        {
            return Err("SEARCH_VIEW_MISMATCH".into());
        }
        Ok(Some(frame))
    }
}

fn searchable_rows(page: Vec<LedgerRow>) -> Vec<HistoricalSearchMessageRow> {
    page.into_iter()
        .filter_map(|row| {
            let message = match row.data {
                LedgerRowData::UserInput { detail } => ChatMessage::User(detail.message),
                LedgerRowData::ProviderRow { message } => message,
                _ => return None,
            };
            Some(HistoricalSearchMessageRow {
                ordinal: row.ordinal,
                row: project_search_message(&message)?,
            })
        })
        .collect()
}

fn fields(
    code: &str,
    values: impl IntoIterator<Item = (&'static str, Value)>,
) -> indexmap::IndexMap<String, Opaque> {
    [("code", json!(code))]
        .into_iter()
        .chain(values)
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect()
}

fn search_failure_code(error: &(dyn Error + 'static)) -> String {
    if fenced(error) {
        let cause = safe_fence_diagnostic(error).cause_code;
        return if cause == "UNKNOWN" {
            "LEDGER_FENCED".into()
        } else {
            cause
        };
    }
    if let Some(code) = error_metadata(error).code.and_then(safe_code) {
        return code.into();
    }
    safe_code(&error.to_string())
        .unwrap_or("SEARCH_INDEX_UNAVAILABLE")
        .to_owned()
}

fn resync_failure_code(error: &(dyn Error + 'static)) -> String {
    safe_code(&error.to_string())
        .unwrap_or("SEARCH_RESYNC_FAILED")
        .into()
}

#[cfg(test)]
mod tests;
