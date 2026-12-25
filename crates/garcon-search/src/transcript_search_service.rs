mod ingest;
mod lifecycle;
mod readers;
mod status;

#[cfg(test)]
mod tests;

use std::{
    cell::RefCell,
    collections::HashMap,
    error::Error,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    time::Duration,
};

use garcon_base::log::AgentLogger;
use garcon_contract::chat_search::{TranscriptSearchPhase, TranscriptSearchQueryStatsV1};
use garcon_js::{Clock, SystemClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::{sync::Mutex, time::Instant};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    indexer::{IndexerSlot, indexer_slot},
    query_latency_stats::QueryLatencyStats,
    schema::remove_search_database,
    worker_protocol::WorkerFailure,
    worker_supervisor::{WorkerError, WorkerSlotError},
};

pub use ingest::{
    SearchFrameSource, SearchIndexGeneration, TranscriptSearchSyncFrame,
    TranscriptSearchSyncRequest,
};
pub use readers::TranscriptSearchRequest;
pub use status::{SearchStatusListener, TranscriptSearchResyncScope};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const SEARCH_TEARDOWN_INCOMPLETE: &str = "SEARCH_TEARDOWN_INCOMPLETE";

pub type SearchResult<T> = Result<T, SearchServiceError>;
pub type ResyncHandler = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = SearchResult<()>>>>>;

#[derive(Debug, thiserror::Error)]
#[error("{}", SEARCH_TEARDOWN_INCOMPLETE)]
pub struct SearchTeardownIncomplete;

#[derive(Debug, thiserror::Error)]
pub enum SearchServiceError {
    #[error("Transcript search service is closed")]
    Closed,
    #[error("SEARCH_INDEX_UNAVAILABLE")]
    Unavailable,
    #[error("SEARCH_INDEX_BUSY")]
    Busy,
    #[error("SEARCH_TIMEOUT")]
    Timeout,
    #[error("Aborted")]
    Aborted,
    #[error("SEARCH_JOB_CONFLICT")]
    JobConflict,
    #[error("SEARCH_INDEX_INVALID_RESPONSE")]
    InvalidResponse,
    #[error("SEARCH_INDEX_GAP")]
    Gap,
    #[error("SEARCH_RESYNC_INVARIANT")]
    ResyncInvariant,
    #[error(transparent)]
    Failure(#[from] WorkerFailure),
    #[error(transparent)]
    Worker(#[from] WorkerError),
    #[error(transparent)]
    Slot(#[from] WorkerSlotError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Source(Box<dyn Error>),
}

impl SearchServiceError {
    fn failure_code(&self) -> Option<&str> {
        match self {
            Self::Failure(failure)
            | Self::Worker(WorkerError::Failure(failure))
            | Self::Slot(WorkerSlotError::Worker(WorkerError::Failure(failure))) => {
                Some(&failure.code)
            }
            _ => None,
        }
    }
}

pub struct TranscriptSearchServiceOptions {
    pub workspace_directory: PathBuf,
    pub logger: Rc<dyn AgentLogger>,
    pub reader_request_timeout: Option<Duration>,
}

#[derive(Default)]
enum Teardown {
    #[default]
    Open,
    Closing(CancellationToken),
    Complete,
}

#[derive(Default)]
struct ServiceState {
    lifetime: CancellationToken,
    enabled: bool,
    phase_override: Option<TranscriptSearchPhase>,
    ingest: ingest::Ingest,
    status: status::Status,
    latency: QueryLatencyStats,
    last_log: HashMap<&'static str, Instant>,
    resync_handler: Option<ResyncHandler>,
    teardown: Teardown,
    recreation_pending: bool,
}

pub struct TranscriptSearchService {
    state: RefCell<ServiceState>,
    search_directory: PathBuf,
    db_path: PathBuf,
    logger: Rc<dyn AgentLogger>,
    clock: Rc<dyn Clock>,
    reader_request_timeout: Duration,
    reader_cancellation_grace: Duration,
    lifecycle: Mutex<()>,
    sealed: CancellationToken,
    indexer: IndexerSlot,
    readers: readers::Readers,
    close_tasks: TaskTracker,
    deletions: TaskTracker,
    filesystem: TaskTracker,
    recreations: TaskTracker,
    index_removal: fn(&Path) -> std::io::Result<()>,
}

impl TranscriptSearchService {
    pub fn new(options: TranscriptSearchServiceOptions) -> Rc<Self> {
        Self::with_clock(options, Rc::new(SystemClock))
    }

    pub fn with_clock(options: TranscriptSearchServiceOptions, clock: Rc<dyn Clock>) -> Rc<Self> {
        let search_directory = options.workspace_directory.join("transcript-search");
        Rc::new(Self {
            state: RefCell::default(),
            db_path: search_directory.join("index.sqlite"),
            search_directory,
            logger: options.logger,
            clock,
            reader_request_timeout: options.reader_request_timeout.unwrap_or(REQUEST_TIMEOUT),
            reader_cancellation_grace: Duration::from_secs(1),
            lifecycle: Mutex::new(()),
            sealed: CancellationToken::new(),
            indexer: indexer_slot(),
            readers: readers::Readers::new(),
            close_tasks: TaskTracker::new(),
            deletions: TaskTracker::new(),
            filesystem: TaskTracker::new(),
            recreations: TaskTracker::new(),
            index_removal: remove_search_database,
        })
    }

    pub fn set_resync_handler(&self, handler: ResyncHandler) {
        let previous = self.state.borrow_mut().resync_handler.replace(handler);
        drop(previous);
    }

    pub fn stop_maintenance(&self) {
        if let Some(worker) = self.indexer.current_worker() {
            worker.stop_maintenance();
        }
    }

    pub fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        self.state.borrow().latency.snapshot()
    }

    fn torn_down(&self) -> bool {
        matches!(self.state.borrow().teardown, Teardown::Complete)
    }

    fn renew_lifetime(&self, next: CancellationToken) {
        let previous = std::mem::replace(&mut self.state.borrow_mut().lifetime, next);
        previous.cancel();
    }

    fn running(&self) -> bool {
        self.state.borrow().enabled && !self.sealed.is_cancelled()
    }

    fn lifecycle_token(&self) -> CancellationToken {
        self.state.borrow().lifetime.clone()
    }

    fn log_fields(
        code: &'static str,
        fields: impl IntoIterator<Item = (&'static str, Value)>,
    ) -> IndexMap<String, Opaque> {
        [("code", Value::String(code.into()))]
            .into_iter()
            .chain(fields)
            .map(|(key, value)| (key.into(), Opaque::from_value(value)))
            .collect()
    }

    fn log_allowed(&self, code: &'static str) -> bool {
        let now = Instant::now();
        let last = &mut self.state.borrow_mut().last_log;
        if last
            .get(code)
            .is_some_and(|previous| now - *previous < Duration::from_secs(10))
        {
            return false;
        }
        last.insert(code, now);
        true
    }

    fn warn(
        &self,
        message: &str,
        code: &'static str,
        fields: impl IntoIterator<Item = (&'static str, Value)>,
    ) {
        if self.log_allowed(code) {
            self.logger
                .warn(message, Some(&Self::log_fields(code, fields)));
        }
    }
}

impl Drop for TranscriptSearchService {
    fn drop(&mut self) {
        self.state.get_mut().lifetime.cancel();
        self.indexer.retire();
        for reader in &self.readers.slots {
            reader.worker.retire();
        }
    }
}

fn cancelled(signal: &CancellationToken) -> SearchResult<()> {
    if signal.is_cancelled() {
        Err(SearchServiceError::Aborted)
    } else {
        Ok(())
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}
