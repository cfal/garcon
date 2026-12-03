//! Ports `server/legacy/server/controller/pull-request-reviews/scanner.ts`.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    domain_error::as_domain_error,
    errors::{ErrorInput, error_message},
    event_loop::{EventLoopSteps, microtask_hop},
    executor_disconnect::as_agent_call_error,
    log::{Logger, create_logger},
    panic_containment::{PanicReport, ScopeGuard, contain_future, contain_sync, defer},
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    error_codes::ErrorCode,
    gh::{ListPullRequestsRequest, PullRequestSummary},
    gh_identity::{gh_repository_identity, same_gh_repository},
    git_execution::GH_DETAIL_TIMEOUT_MS,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_SCAN_INTERVAL_MINUTES, PullRequestAutoReviewStatus,
        PullRequestReviewRepository, PullRequestReviewScan, PullRequestReviewScanStatus,
    },
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::{Clock, Number, clock::to_iso_string};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, REVIEW_HISTORY_BATCH_SIZE, StoredRepository,
};
use indexmap::IndexMap;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::{
    GhServiceSource,
    selection::{AutoReviewDecision, AutoReviewInput, ReviewEligibilityInput, decide_auto_review},
};

#[cfg(test)]
mod tests;

const TICK: Duration = Duration::from_secs(30);
const SCAN_INTERVAL_MS: i64 = PULL_REQUEST_REVIEW_SCAN_INTERVAL_MINUTES as i64 * 60_000;
const MAX_CONCURRENT_SCANS: usize = 4;
pub(super) const DAY_MS: i64 = 24 * 60 * 60_000;
const CLOSED_RUN_RETENTION_MS: i64 = 30 * DAY_MS;

pub trait ReviewScanRunner {
    fn enqueue_automatic(
        &self,
        repository_id: &str,
        pull: &PullRequestSummary,
    ) -> ExecutorResult<()>;
    fn pump(self: Rc<Self>) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
pub trait ArchiveReviewChat {
    async fn archive_chat(&self, chat_id: &str) -> ExecutorResult<()>;
}

pub struct PullRequestReviewScannerDeps {
    pub store: Rc<PullRequestReviewStore>,
    pub executors: Rc<dyn GhServiceSource>,
    pub runner: Rc<dyn ReviewScanRunner>,
    pub archive: Rc<dyn ArchiveReviewChat>,
    pub changed: Rc<dyn Fn()>,
    pub clock: Rc<dyn Clock>,
    pub(crate) tasks: TrackedTasks,
}

#[derive(Default)]
struct State {
    timer: Option<CancellationToken>,
    scanning: HashSet<String>,
    forced: HashSet<String>,
    last_attempt: HashMap<String, i64>,
    head_observed: HashMap<(String, String), (String, i64)>,
    status: HashMap<String, IndexMap<String, PullRequestAutoReviewStatus>>,
    maintaining: HashSet<String>,
    maintenance_requested: HashMap<String, String>,
}

pub struct PullRequestReviewScanner {
    deps: PullRequestReviewScannerDeps,
    state: RefCell<State>,
}

impl PullRequestReviewScanner {
    pub fn new(deps: PullRequestReviewScannerDeps) -> Self {
        Self {
            deps,
            state: RefCell::default(),
        }
    }

    pub fn start(self: &Rc<Self>) {
        let timer = CancellationToken::new();
        if let Some(previous) = self.state.borrow_mut().timer.replace(timer.clone()) {
            previous.cancel();
        }
        let scanner = Rc::downgrade(self);
        self.deps.tasks.spawn_local(async move {
            let mut ticks = time::interval_at(Instant::now() + TICK, TICK);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! { biased;
                    () = timer.cancelled() => return,
                    _ = ticks.tick() => {
                        let Some(scanner) = scanner.upgrade() else { return; };
                        scanner.scan_due();
                    }
                }
            }
        });
        self.scan_due();
    }

    pub fn stop(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(timer) = state.timer.take() {
            timer.cancel();
        }
        state.maintenance_requested.clear();
    }

    pub fn auto_review_status(
        &self,
        id: &str,
        number: Number,
    ) -> Option<PullRequestAutoReviewStatus> {
        self.state
            .borrow()
            .status
            .get(id)?
            .get(&number.to_js_string())
            .copied()
    }

    pub fn request_scan(self: &Rc<Self>, repository: Option<&str>) -> ExecutorResult<()> {
        let repositories = match repository {
            Some(id) if !id.is_empty() => vec![id.to_owned()],
            _ => self
                .deps
                .store
                .list_repositories()?
                .into_iter()
                .map(|repository| repository.id)
                .collect(),
        };
        self.state.borrow_mut().forced.extend(repositories);
        self.scan_due();
        Ok(())
    }

    pub fn forget(&self, id: &str) {
        let mut state = self.state.borrow_mut();
        state.status.remove(id);
        state.last_attempt.remove(id);
        state.forced.remove(id);
        state
            .head_observed
            .retain(|(repository, _), _| id != repository);
    }

    fn running(&self) -> bool {
        self.state.borrow().timer.is_some()
    }

    pub fn scan_due(self: &Rc<Self>) {
        if let Err(report) = contain_sync("pull_request_reviews.scan_due", || self.dispatch_due()) {
            log_panic(&report, "Pull request review scan stopped");
        }
    }

    fn dispatch_due(self: &Rc<Self>) {
        if !self.running() || !self.deps.store.available() {
            return;
        }
        let mut repositories = match self.deps.store.list_repositories() {
            Ok(repositories) => repositories,
            Err(error) => return warn("Pull request review scan stopped.", error.as_ref()),
        };
        let now = self.deps.clock.now_ms();
        repositories.sort_by_key(|repository| !self.state.borrow().forced.contains(&repository.id));
        for repository in repositories {
            let mut state = self.state.borrow_mut();
            if state.scanning.len() >= MAX_CONCURRENT_SCANS {
                break;
            }
            if state.scanning.contains(&repository.id) {
                continue;
            }
            if !state.forced.contains(&repository.id)
                && state
                    .last_attempt
                    .get(&repository.id)
                    .is_some_and(|last| now.saturating_sub(*last) < SCAN_INTERVAL_MS)
            {
                continue;
            }
            let attempted_at = self.deps.clock.now_ms();
            state.forced.remove(&repository.id);
            state
                .last_attempt
                .insert(repository.id.clone(), attempted_at);
            state.scanning.insert(repository.id.clone());
            let release_scan = self.release_claim(|state| &mut state.scanning, &repository.id);
            drop(state);
            let scanner = self.clone();
            self.deps.tasks.spawn_started(async move {
                match contain_future("pull_request_reviews.scan", scanner.scan(&repository)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => warn("Pull request review scan stopped.", error.as_ref()),
                    Err(report) => log_panic(&report, "Pull request review scan stopped"),
                }
                // A ready scan must not recursively dispatch more scans in the eager poll.
                microtask_hop().await;
                release_scan.run_now();
                scanner.scan_due();
            });
        }
    }

    fn current(
        &self,
        repository: &PullRequestReviewRepository,
    ) -> ExecutorResult<Option<PullRequestReviewRepository>> {
        if !self.running() || !self.deps.store.available() {
            return Ok(None);
        }
        Ok(self
            .deps
            .store
            .get_repository(&repository.id)?
            .filter(|current| current.updated_at == repository.updated_at))
    }

    async fn scan(self: &Rc<Self>, repository: &PullRequestReviewRepository) -> ExecutorResult<()> {
        let outcome = self.read_scan(repository).await;
        match outcome {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => {
                if self.current(repository)?.is_none() {
                    return Ok(());
                }
                let unavailable = as_domain_error(error.as_ref())
                    .is_some_and(|error| error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
                    || as_agent_call_error(error.as_ref()).is_some();
                let (status, message) = if unavailable {
                    (
                        PullRequestReviewScanStatus::ExecutorUnavailable,
                        "The executor is offline. Reviews resume when it reconnects.".into(),
                    )
                } else {
                    (
                        PullRequestReviewScanStatus::Failed,
                        error_message(
                            ErrorInput::Error(error.as_ref()),
                            Some("The pull requests could not be read."),
                        ),
                    )
                };
                self.record_failed(repository, status, message.into_owned())?;
                return Ok(());
            }
        }
        let current = self.deps.store.get_repository(&repository.id)?;
        self.evaluate(current.as_ref().unwrap_or(repository))
            .await?;
        (self.deps.changed)();
        self.deps.runner.clone().pump()
    }

    async fn read_scan(&self, repository: &PullRequestReviewRepository) -> ExecutorResult<bool> {
        let before = self.deps.store.runs_revision(&repository.id);
        let expected = gh_repository_identity(&repository.name_with_owner, &repository.url)
            .ok_or("The connected GitHub repository identity is invalid.")?;
        let stored = StoredRepository::from_repository(repository.clone());
        let gh = self.deps.executors.gh(&stored.executor_id()).await?;
        if self.current(repository)?.is_none() {
            return Ok(false);
        }
        let list = gh
            .list_pull_requests(
                ListPullRequestsRequest {
                    project_path: stored.target().project_path.clone(),
                    repository: Some(expected.clone()),
                },
                Some(ExecutorCallOptions {
                    timeout_ms: Some(GH_DETAIL_TIMEOUT_MS as f64),
                    ..ExecutorCallOptions::default()
                }),
            )
            .await?
            .result;
        let Some(current) = self.current(repository)? else {
            return Ok(false);
        };
        if self.deps.store.runs_revision(&repository.id) != before {
            self.repeat(&repository.id);
            return Ok(false);
        }
        let checkout = list.repo.filter(|repo| {
            gh_repository_identity(&repo.name_with_owner, &repo.url)
                .is_some_and(|actual| same_gh_repository(&expected, &actual))
        });
        let Some(checkout) = checkout else {
            self.record_failed(
                repository,
                PullRequestReviewScanStatus::Failed,
                format!(
                    "The folder is no longer a checkout of {}.",
                    repository.name_with_owner
                ),
            )?;
            return Ok(false);
        };
        if checkout.name_with_owner != current.name_with_owner
            || checkout.url != current.url
            || list.viewer_login != current.viewer_login
        {
            self.deps.store.update_repository(&StoredRepository {
                name_with_owner: checkout.name_with_owner,
                url: checkout.url,
                viewer_login: list.viewer_login,
                ..StoredRepository::from_repository(current)
            })?;
        }
        self.deps.store.record_scan(
            &repository.id,
            &PullRequestReviewScan {
                status: PullRequestReviewScanStatus::Ok,
                scanned_at: Some(to_iso_string(self.deps.clock.now_ms())?),
                message: None,
            },
            Some(&list.pulls),
        )
    }

    fn record_failed(
        &self,
        repository: &PullRequestReviewRepository,
        status: PullRequestReviewScanStatus,
        message: String,
    ) -> ExecutorResult<()> {
        if self.deps.store.record_scan(
            &repository.id,
            &PullRequestReviewScan {
                status,
                message: Some(message),
                scanned_at: repository.scan.scanned_at.clone(),
            },
            None,
        )? {
            (self.deps.changed)();
        }
        Ok(())
    }

    fn repeat(&self, repository: &str) {
        self.state.borrow_mut().forced.insert(repository.to_owned());
    }

    async fn evaluate(
        self: &Rc<Self>,
        repository: &PullRequestReviewRepository,
    ) -> ExecutorResult<()> {
        let store = &self.deps.store;
        let id = &repository.id;
        let now = self.deps.clock.now_ms();
        let pulls = store.pulls(id)?;
        let mut steps = EventLoopSteps::new("pull-request-review-evaluate");
        let mut statuses = IndexMap::new();
        let mut started = store
            .automatic_runs_since(id, &to_iso_string(now.saturating_sub(DAY_MS))?)?
            + store.queued_automatic_run_count(id)?;
        let open: HashSet<_> = pulls
            .iter()
            .map(|pull| pull.number.to_js_string())
            .collect();
        for pull in pulls {
            let number = pull.number.to_js_string();
            let at = {
                let mut state = self.state.borrow_mut();
                let observed = state
                    .head_observed
                    .entry((id.clone(), number.clone()))
                    .or_insert_with(|| (pull.head_ref_oid.clone(), now));
                if observed.0 != pull.head_ref_oid {
                    *observed = (pull.head_ref_oid.clone(), now);
                }
                observed.1
            };
            loop {
                let outdated = store.mark_outdated(id, pull.number, &pull.head_ref_oid)?;
                if steps.due() {
                    let revision = store.runs_revision(id);
                    steps.next().await;
                    if self.current(repository)?.is_none() || store.runs_revision(id) != revision {
                        self.repeat(id);
                        return Ok(());
                    }
                }
                if outdated != REVIEW_HISTORY_BATCH_SIZE {
                    break;
                }
            }
            if !repository.input.settings.auto_review {
                statuses.insert(number, PullRequestAutoReviewStatus::Off);
                continue;
            }
            let decision = decide_auto_review(&AutoReviewInput {
                eligibility: ReviewEligibilityInput {
                    settings: &repository.input.settings,
                    pull: &pull,
                    history: store.selection_history(id, pull.number, &pull.head_ref_oid)?,
                    started_in_last_day: started,
                },
                head_observed_at: at,
                now,
            });
            let status = match decision {
                AutoReviewDecision::Skip { reason } => {
                    PullRequestAutoReviewStatus::Skipped { reason }
                }
                _ => PullRequestAutoReviewStatus::Eligible,
            };
            statuses.insert(number, status);
            if decision == AutoReviewDecision::Review {
                self.deps.runner.enqueue_automatic(id, &pull)?;
                started += 1;
            }
        }
        {
            let mut state = self.state.borrow_mut();
            state
                .head_observed
                .retain(|(repository, number), _| repository != id || open.contains(number));
            state.status.insert(id.clone(), statuses);
        }
        self.request_maintenance(
            id,
            to_iso_string(now.saturating_sub(CLOSED_RUN_RETENTION_MS))?,
        );
        Ok(())
    }

    fn request_maintenance(self: &Rc<Self>, id: &str, before: String) {
        let mut state = self.state.borrow_mut();
        state.maintenance_requested.insert(id.to_owned(), before);
        if !state.maintaining.insert(id.to_owned()) {
            return;
        }
        let release_maintenance = self.release_claim(|state| &mut state.maintaining, id);
        drop(state);
        let (scanner, id) = (self.clone(), id.to_owned());
        self.deps.tasks.spawn_started(async move {
            while scanner.running() {
                let before = scanner.state.borrow_mut().maintenance_requested.remove(&id);
                let Some(before) = before else {
                    break;
                };
                let maintenance = scanner.maintain_closed(&id, &before);
                match contain_future("pull_request_reviews.maintenance", maintenance).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        warn("Review history maintenance failed.", error.as_ref());
                        break;
                    }
                    Err(report) => {
                        log_panic(&report, "Review history maintenance failed");
                        break;
                    }
                }
            }
            release_maintenance.run_now();
        });
    }

    /// Releases a repository claim when its task finishes, unwinds or is dropped.
    fn release_claim(
        self: &Rc<Self>,
        claims: fn(&mut State) -> &mut HashSet<String>,
        id: &str,
    ) -> ScopeGuard<impl FnOnce() + use<>> {
        let (scanner, id) = (Rc::downgrade(self), id.to_owned());
        defer(move || {
            if let Some(scanner) = scanner.upgrade()
                && let Ok(mut state) = scanner.state.try_borrow_mut()
            {
                claims(&mut state).remove(&id);
            }
        })
    }

    async fn maintain_closed(&self, id: &str, before: &str) -> ExecutorResult<()> {
        let store = &self.deps.store;
        let mut steps = EventLoopSteps::new("pull-request-review-history-maintenance");
        let mut number = Number(0.0);
        let active = || self.running() && store.available();
        while active() {
            let closed = store.closed_pulls(id, number)?;
            let count = closed.len();
            for pull in closed {
                number = pull;
                let mut sequence = 0;
                while active() {
                    let runs = store.runs_to_archive(id, number, sequence)?;
                    let count = runs.len();
                    for (run, order) in runs {
                        if !active() {
                            return Ok(());
                        }
                        sequence = order;
                        if let Some(chat) = run.payload.chat_id
                            && let Err(error) = self.archive_run(&run.id, &chat).await
                        {
                            warn("Could not archive a review chat.", error.as_ref());
                        }
                        if steps.due() {
                            steps.next().await;
                        }
                    }
                    if count < REVIEW_HISTORY_BATCH_SIZE {
                        break;
                    }
                }
                if steps.due() {
                    steps.next().await;
                }
            }
            if count < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        while active() {
            let removed = store.prune_closed_runs(id, before)?;
            if removed != 0 {
                (self.deps.changed)();
            }
            if steps.due() {
                steps.next().await;
            }
            if removed < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        while active() {
            let removed = store.prune_closed_pulls(id, before)?;
            if removed != 0 {
                (self.deps.changed)();
            }
            if steps.due() {
                steps.next().await;
            }
            if removed < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        Ok(())
    }

    async fn archive_run(&self, run: &str, chat: &str) -> ExecutorResult<()> {
        let store = &self.deps.store;
        if !store.is_run_pending_archival(run, chat)? {
            return Ok(());
        }
        self.deps.archive.archive_chat(chat).await?;
        if !self.running() || !store.available() {
            return Ok(());
        }
        if store
            .update_run(
                run,
                |mut current| {
                    current.payload.chat_archived = true;
                    Some(current)
                },
                None,
            )?
            .is_some()
        {
            (self.deps.changed)();
        }
        Ok(())
    }
}

fn log_panic(report: &PanicReport, context: &str) {
    report.log(&create_logger("pull-request-review-scanner"), context);
}

fn warn(message: &str, error: &(dyn std::error::Error + 'static)) {
    create_logger("pull-request-review-scanner").warn(&format!(
        "{message} {{ error: {} }}",
        error_message(ErrorInput::Error(error), None)
    ));
}
