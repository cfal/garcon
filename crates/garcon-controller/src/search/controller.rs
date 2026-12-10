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
        SearchFrameSource, SearchServiceError, SearchStatusListener, SearchTeardownIncomplete,
        TranscriptSearchRequest, TranscriptSearchService, TranscriptSearchSyncFrame,
        TranscriptSearchSyncRequest,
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

mod frames;
mod query;
mod sync;

use frames::LedgerFrames;
use query::{elapsed_ms, fenced, is_abort, safe_code};

#[async_trait(?Send)]
pub(crate) trait TranscriptSearchAdoption {
    async fn ensure(
        &self,
        key: &LedgerKey,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptView>;
}

#[async_trait(?Send)]
impl TranscriptSearchAdoption for TranscriptAdoptionService {
    async fn ensure(
        &self,
        key: &LedgerKey,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptView> {
        let signal = Some(TranscriptReadSignal::new(signal));
        garcon_ledger::view_reader::TranscriptViewAdoption::ensure(self, key, signal).await
    }
}

pub(crate) struct TranscriptSearchControllerDeps {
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

pub(crate) struct TranscriptSearchOptions<'a> {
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

pub(crate) struct TranscriptSearchController {
    deps: TranscriptSearchControllerDeps,
    weak: Weak<Self>,
    lifecycle_abort: CancellationToken,
    enabled: Cell<bool>,
    admission_failed: Cell<bool>,
    closed: Cell<bool>,
    index_released: Cell<bool>,
    enable_abort: RefCell<Option<CancellationToken>>,
    admissions: RefCell<Admissions>,
    unsubscribe: RefCell<Option<Subscription>>,
    resync_tail: RefCell<Option<Tail>>,
    chat_tails: RefCell<HashMap<String, Tail>>,
    dirty: RefCell<HashSet<String>>,
    commit_jobs: RefCell<HashMap<String, LedgerKey>>,
    ingest_pacer: IngestPacer,
    tasks: TaskTracker,
}

impl TranscriptSearchController {
    pub(crate) fn new(deps: TranscriptSearchControllerDeps) -> Rc<Self> {
        let controller = Rc::new_cyclic(|weak| Self {
            deps,
            weak: weak.clone(),
            lifecycle_abort: CancellationToken::new(),
            enabled: Cell::default(),
            admission_failed: Cell::default(),
            closed: Cell::default(),
            index_released: Cell::default(),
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

    pub(crate) async fn initialize(&self, enabled: bool) -> ExecutorResult<()> {
        if enabled {
            self.start().await
        } else {
            self.disable_and_delete().await
        }
    }

    pub(crate) fn status(&self) -> TranscriptSearchStatusV1 {
        self.deps.service.status()
    }

    pub(crate) fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        self.deps.service.query_stats()
    }

    pub(crate) fn on_status_changed(&self, listener: SearchStatusListener) -> Subscription {
        self.deps.service.on_status_changed(listener)
    }

    fn enabled(&self) -> bool {
        self.enabled.get() && !self.closed.get()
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

    pub(crate) async fn disable_and_delete(&self) -> ExecutorResult<()> {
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

    pub(crate) async fn close(&self, timeout: std::time::Duration) -> ExecutorResult<()> {
        let drained = self.drain(timeout).await;
        if let Err(error) = self.release_index().await {
            self.warn(
                "Transcript search teardown is left to search retirement.",
                &error.to_string(),
                [],
            );
        }
        drained
    }

    pub(crate) async fn release_index(&self) -> Result<(), SearchTeardownIncomplete> {
        if self.index_released.get() {
            return Ok(());
        }
        self.seal();
        self.deps.service.close().await?;
        self.index_released.set(true);
        Ok(())
    }

    pub(crate) async fn drain(&self, timeout: std::time::Duration) -> ExecutorResult<()> {
        self.seal();
        let drained = tokio::time::timeout(timeout, self.tasks.wait()).await;
        if drained.is_ok() {
            self.drain_jobs().await;
        }
        drained.map_err(|_| "server: transcript search drain timed out".into())
    }

    fn seal(&self) {
        self.closed.set(true);
        self.enabled.set(false);
        self.cancel_enable();
        self.lifecycle_abort.cancel();
        drop(self.unsubscribe.take());
        self.tasks.close();
    }

    fn cancel_enable(&self) {
        if let Some(enable) = self.enable_abort.take() {
            enable.cancel();
        }
    }

    fn warn(
        &self,
        message: &str,
        code: &str,
        values: impl IntoIterator<Item = (&'static str, Value)>,
    ) {
        self.deps.logger.warn(message, Some(&fields(code, values)));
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

#[cfg(test)]
pub(crate) mod tests;
