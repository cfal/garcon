use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    error::Error,
    rc::{Rc, Weak},
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    errors::{NamedError, abort_error_with_message},
    event_loop_stalls::ActivityTracker,
    log::AgentLogger,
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
use garcon_interface::{
    diagnostics::{error_metadata, is_abort_error},
    domain_error::DomainError,
    resources::ExecutorResult,
};
use garcon_js::{Number, is_integer, json::Opaque};
use garcon_ledger::{
    adoption::TranscriptAdoptionService,
    contracts::{LedgerRow, LedgerRowData, TranscriptView, TranscriptViewId},
    errors::{LedgerError, safe_fence_diagnostic},
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
    store::{
        CurrentViewError, LedgerAdmissionError, LedgerKey, ProbeFailure, TranscriptLedgerStore,
        TranscriptReadSignal, TranscriptWatermark,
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
    pub role: Option<garcon_contract::chat_search::ChatSearchRole>,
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

#[derive(Default)]
enum Admission {
    #[default]
    Disabled,
    Opening {
        attempt: CancellationToken,
        previously_failed: bool,
    },
    Enabled(CancellationToken),
    Failed,
    Closed {
        jobs_drained: bool,
        index_released: bool,
    },
}

impl Admission {
    fn cancel(self) {
        if let Self::Opening { attempt, .. } | Self::Enabled(attempt) = self {
            attempt.cancel();
        }
    }

    fn unavailable(&self) -> bool {
        matches!(
            self,
            Self::Failed
                | Self::Closed { .. }
                | Self::Opening {
                    previously_failed: true,
                    ..
                }
        )
    }
}

#[derive(Default)]
struct SearchState {
    admission: Admission,
    admissions: Admissions,
    unsubscribe: Option<Subscription>,
    resync_tail: Option<Tail>,
    chat_tails: HashMap<String, Tail>,
    dirty: HashSet<String>,
    commit_jobs: HashMap<String, LedgerKey>,
}

pub(crate) struct TranscriptSearchController {
    deps: TranscriptSearchControllerDeps,
    weak: Weak<Self>,
    lifecycle_abort: CancellationToken,
    state: RefCell<SearchState>,
    ingest_pacer: IngestPacer,
    tasks: TaskTracker,
}

impl TranscriptSearchController {
    pub(crate) fn new(deps: TranscriptSearchControllerDeps) -> Rc<Self> {
        let controller = Rc::new_cyclic(|weak| Self {
            deps,
            weak: weak.clone(),
            lifecycle_abort: CancellationToken::new(),
            state: RefCell::default(),
            ingest_pacer: IngestPacer::default(),
            tasks: TaskTracker::new(),
        });
        let weak = controller.weak.clone();
        let subscription = controller.deps.ledger.subscribe(Rc::new(move |event| {
            if let Some(controller) = weak.upgrade() {
                controller.on_commit(&event);
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        controller.state.borrow_mut().unsubscribe = Some(subscription);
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
        let attempt = self.lifecycle_abort.child_token();
        let previous = {
            let admission = &mut self.state.borrow_mut().admission;
            match &*admission {
                Admission::Closed { .. } => {
                    return Err("Transcript search controller is closed".into());
                }
                Admission::Enabled(_) => return Ok(()),
                _ => {}
            }
            let previously_failed = admission.unavailable();
            std::mem::replace(
                admission,
                Admission::Opening {
                    attempt: attempt.clone(),
                    previously_failed,
                },
            )
        };
        previous.cancel();

        let opened = self.deps.service.enable(&attempt).await;
        let previous = {
            let admission = &mut self.state.borrow_mut().admission;
            if !matches!(&*admission, Admission::Opening { attempt: current, .. } if current == &attempt)
            {
                opened?;
                return Err(if matches!(&*admission, Admission::Closed { .. }) {
                    "Transcript search controller is closed"
                } else {
                    "Transcript search admission was superseded"
                }
                .into());
            }
            let next = if opened.is_ok() {
                Admission::Enabled(attempt)
            } else {
                Admission::Failed
            };
            std::mem::replace(admission, next)
        };
        if let Err(error) = opened {
            previous.cancel();
            return Err(error.into());
        }
        drop(previous);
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

    pub(crate) fn enabled(&self) -> bool {
        matches!(&self.state.borrow().admission, Admission::Enabled(_))
    }

    fn enabled_token(&self) -> Option<CancellationToken> {
        match &self.state.borrow().admission {
            Admission::Enabled(token) => Some(token.clone()),
            _ => None,
        }
    }

    async fn drain_jobs(&self) {
        let resync = self.state.borrow().resync_tail.clone();
        if let Some(resync) = resync {
            resync.wait().await;
        }
        let jobs: Vec<_> = self.state.borrow().chat_tails.values().cloned().collect();
        for job in jobs {
            job.wait().await;
        }
        let retired = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::take(&mut state.chat_tails),
                std::mem::take(&mut state.dirty),
                std::mem::take(&mut state.commit_jobs),
                std::mem::take(&mut state.admissions),
            )
        };
        drop(retired);
    }

    pub(crate) async fn disable_and_delete(&self) -> ExecutorResult<()> {
        let previous = {
            let admission = &mut self.state.borrow_mut().admission;
            if matches!(&*admission, Admission::Closed { .. }) {
                return Err("Transcript search controller is closed".into());
            }
            std::mem::replace(admission, Admission::Disabled)
        };
        previous.cancel();
        self.deps.service.stop_maintenance();
        self.drain_jobs().await;
        self.deps
            .service
            .disable_and_delete(&CancellationToken::new())
            .await?;
        Ok(())
    }

    pub(crate) fn index_released(&self) -> bool {
        matches!(
            self.state.borrow().admission,
            Admission::Closed {
                index_released: true,
                ..
            }
        )
    }

    pub(crate) async fn release_index(&self) -> Result<(), SearchTeardownIncomplete> {
        if self.index_released() {
            return Ok(());
        }
        self.seal();
        self.deps.service.close().await?;
        if let Admission::Closed { index_released, .. } = &mut self.state.borrow_mut().admission {
            *index_released = true;
        }
        Ok(())
    }

    pub(crate) async fn drain(&self, timeout: std::time::Duration) -> ExecutorResult<()> {
        if matches!(
            self.state.borrow().admission,
            Admission::Closed {
                jobs_drained: true,
                ..
            }
        ) {
            return Ok(());
        }
        self.seal();
        let drained = tokio::time::timeout(timeout, self.tasks.wait()).await;
        if drained.is_ok() {
            self.drain_jobs().await;
            if let Admission::Closed { jobs_drained, .. } = &mut self.state.borrow_mut().admission {
                *jobs_drained = true;
            }
        }
        drained.map_err(|_| "server: transcript search drain timed out".into())
    }

    fn seal(&self) {
        let previous = {
            let mut state = self.state.borrow_mut();
            if matches!(state.admission, Admission::Closed { .. }) {
                None
            } else {
                Some(std::mem::replace(
                    &mut state.admission,
                    Admission::Closed {
                        jobs_drained: false,
                        index_released: false,
                    },
                ))
            }
        };
        if let Some(previous) = previous {
            previous.cancel();
        }
        self.lifecycle_abort.cancel();
        self.deps.service.stop_maintenance();
        let subscription = self.state.borrow_mut().unsubscribe.take();
        drop(subscription);
        self.tasks.close();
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
