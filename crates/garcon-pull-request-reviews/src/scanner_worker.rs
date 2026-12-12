use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    domain_error::as_domain_error,
    errors::{ErrorInput, error_message},
    executor_disconnect::as_agent_call_error,
    log::{Logger, create_logger},
    panic_containment::{PanicReport, ScopeGuard, contain_future, defer},
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    error_codes::ErrorCode,
    gh::{
        GhRepositoryIdentity, ListPullRequestsRequest, PullRequestListResult, PullRequestSummary,
    },
    gh_identity::gh_repository_identity,
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::GH_DETAIL_TIMEOUT_MS,
    pull_request_browser::PullRequestConnection,
    pull_request_reviews::{
        PULL_REQUEST_REVIEW_SCAN_INTERVAL_MINUTES, PullRequestAutoReviewStatus,
        PullRequestReviewRepository, PullRequestReviewScanStatus,
    },
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};

use garcon_js::{
    Clock, Number,
    clock::{parse_iso_timestamp, to_iso_string},
};
use garcon_stores::error::StoreResult;
use garcon_stores::pull_request_reviews::{
    database::NormalPayload,
    scan_commands::{EvaluatePull, PullEvaluation, ScanCheckpoint, ScanOutcome},
    store::{PullRequestReviewStore, REVIEW_HISTORY_BATCH_SIZE, StoredRepository},
    triggers::PullRequestTriggerGeneration,
};
use indexmap::IndexMap;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::{GhServiceSource, storage::ReviewStorage};

#[cfg(test)]
mod tests;

const TICK: Duration = Duration::from_secs(30);
const SCAN_INTERVAL_MS: i64 = PULL_REQUEST_REVIEW_SCAN_INTERVAL_MINUTES as i64 * 60_000;
const MAX_CONCURRENT_SCANS: usize = 4;
const DAY_MS: i64 = 24 * 60 * 60_000;
const CLOSED_RUN_RETENTION_MS: i64 = 30 * DAY_MS;

#[async_trait(?Send)]
pub trait ArchiveReviewChat {
    async fn archive_chat(&self, chat_id: &str) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
pub trait ObservePullRequestScan {
    async fn observe_scan(
        &self,
        connection_id: &str,
        trigger: PullRequestTriggerGeneration,
        scanned_at: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;
}

pub(crate) struct PullRequestReviewScannerDeps {
    pub(crate) store: Rc<ReviewStorage>,
    pub(crate) executors: Rc<dyn GhServiceSource>,
    pub(crate) pump: Rc<dyn Fn()>,
    pub(crate) archive: Rc<dyn ArchiveReviewChat>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) tasks: TrackedTasks,
}

#[derive(Default)]
struct State {
    timer: Option<CancellationToken>,
    scanning: HashSet<String>,
    scan_generation: HashMap<String, u64>,
    forced: HashSet<String>,
    last_attempt: HashMap<String, i64>,
    head_observed: HashMap<(String, String), (String, i64)>,
    status: HashMap<String, IndexMap<String, PullRequestAutoReviewStatus>>,
    maintaining: HashSet<String>,
    maintenance_requested: HashMap<String, String>,
    generation: u64,
}

#[cfg(test)]
struct EvaluationHold {
    entered: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

pub(crate) struct PullRequestReviewScanner {
    deps: PullRequestReviewScannerDeps,
    state: RefCell<State>,
    dispatching: Cell<bool>,
    dispatch_pending: Cell<bool>,
    observe_browser: OnceCell<Rc<dyn ObservePullRequestScan>>,
    #[cfg(test)]
    before_evaluation: Cell<Option<EvaluationHold>>,
}

enum ScanRepository {
    Legacy(PullRequestReviewRepository),
    Browser(PullRequestConnection),
}

impl ScanRepository {
    fn id(&self) -> &str {
        match self {
            Self::Legacy(repository) => &repository.id,
            Self::Browser(connection) => &connection.id,
        }
    }

    fn initial_attempt(&self) -> Option<i64> {
        match self {
            Self::Legacy(_) => None,
            Self::Browser(connection) => connection
                .scan
                .scanned_at
                .as_deref()
                .and_then(parse_iso_timestamp),
        }
    }
}

pub(crate) async fn scan_repository_pulls(
    executors: &dyn GhServiceSource,
    executor: &str,
    project: String,
    repository: Option<GhRepositoryIdentity>,
    signal: Option<CancellationToken>,
) -> ExecutorResult<PullRequestListResult> {
    let gh = executors.gh(executor).await?;
    Ok(gh
        .list_pull_requests(
            ListPullRequestsRequest {
                project_path: project,
                repository,
            },
            Some(ExecutorCallOptions {
                signal,
                timeout_ms: Some(GH_DETAIL_TIMEOUT_MS as f64),
                ..Default::default()
            }),
        )
        .await?
        .result)
}

impl PullRequestReviewScanner {
    pub(crate) fn new(deps: PullRequestReviewScannerDeps) -> Self {
        Self {
            deps,
            state: RefCell::default(),
            dispatching: Cell::new(false),
            dispatch_pending: Cell::new(false),
            observe_browser: OnceCell::new(),
            #[cfg(test)]
            before_evaluation: Cell::new(None),
        }
    }

    pub(crate) fn bind_browser_observer(&self, observer: Rc<dyn ObservePullRequestScan>) {
        assert!(self.observe_browser.set(observer).is_ok());
    }

    #[cfg(test)]
    pub(super) fn hold_before_evaluation(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        assert!(
            self.before_evaluation
                .replace(Some(EvaluationHold {
                    entered,
                    release: wait
                }))
                .is_none()
        );
        (observed, release)
    }

    #[cfg(test)]
    pub(super) fn is_idle_for_test(&self) -> bool {
        let state = self.state.borrow();
        !self.dispatching.get() && state.scanning.is_empty() && state.maintaining.is_empty()
    }

    pub(crate) fn start(self: &Rc<Self>) {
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

    pub(crate) fn stop(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(timer) = state.timer.take() {
            timer.cancel();
        }
        state.maintenance_requested.clear();
    }

    pub(crate) fn auto_review_status(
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

    pub(crate) async fn request_scan(
        self: &Rc<Self>,
        signal: &CancellationToken,
        assert_authority: impl Fn() -> ExecutorResult<()>,
        repository: Option<&str>,
    ) -> ExecutorResult<()> {
        let requested = repository.map(str::to_owned);
        loop {
            let generation = self.state.borrow().generation;
            let requested = requested.clone();
            let permit = self
                .deps
                .store
                .db()
                .reserve_public(NormalPayload::Small, signal)
                .await?;
            assert_authority()?;
            let ids = permit
                .read(move |store| match requested {
                    Some(id) => {
                        store.require_repository(&id)?;
                        Ok(vec![id])
                    }
                    None => Ok(store
                        .list_repositories()?
                        .into_iter()
                        .map(|repo| repo.id)
                        .collect()),
                })?
                .await?;
            assert_authority()?;
            let mut state = self.state.borrow_mut();
            if state.generation == generation {
                state.forced.extend(ids);
                break;
            }
        }
        self.scan_due();
        Ok(())
    }

    pub(crate) fn request_repository_scan(self: &Rc<Self>, id: &str) {
        let mut state = self.state.borrow_mut();
        state.generation += 1;
        state.scan_generation.remove(id);
        state.forced.insert(id.to_owned());
        drop(state);
        self.scan_due();
    }

    pub(crate) fn refresh_connection(self: &Rc<Self>, id: String) {
        let mut state = self.state.borrow_mut();
        if !state.scanning.contains(&id) {
            state.forced.insert(id);
        }
        drop(state);
        self.scan_due();
    }

    pub(crate) fn forget(&self, id: &str) {
        let mut state = self.state.borrow_mut();
        state.generation += 1;
        state.scan_generation.remove(id);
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

    pub(crate) fn scan_due(self: &Rc<Self>) {
        self.dispatch_pending.set(true);
        if self.dispatching.replace(true) {
            return;
        }
        let scanner = self.clone();
        let release = defer({
            let scanner = self.clone();
            move || scanner.dispatching.set(false)
        });
        self.deps.tasks.spawn_local(async move {
            let _release = release;
            while scanner.dispatch_pending.replace(false) && scanner.running() {
                match contain_future("pull_request_reviews.scan_due", scanner.dispatch_due()).await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => warn("Pull request review scan stopped.", error.as_ref()),
                    Err(report) => log_panic(&report, "Pull request review scan stopped"),
                }
            }
        });
    }

    async fn dispatch_due(self: &Rc<Self>) -> ExecutorResult<()> {
        let generation = self.state.borrow().generation;
        let mut repositories = self
            .read(|store| {
                let legacy = store.list_repositories()?;
                let browser = store.browser_connections()?;
                Ok(legacy
                    .into_iter()
                    .filter(|repository| {
                        !browser
                            .iter()
                            .any(|connection| connection.id == repository.id)
                    })
                    .map(ScanRepository::Legacy)
                    .chain(browser.iter().cloned().map(ScanRepository::Browser))
                    .collect::<Vec<_>>())
            })
            .await?;
        if self.state.borrow().generation != generation || !self.running() {
            self.dispatch_pending.set(true);
            return Ok(());
        }
        let now = self.deps.clock.now_ms();
        repositories
            .sort_by_key(|repository| !self.state.borrow().forced.contains(repository.id()));
        for repository in repositories {
            let id = repository.id().to_owned();
            let mut state = self.state.borrow_mut();
            if state.scanning.len() >= MAX_CONCURRENT_SCANS {
                break;
            }
            if state.scanning.contains(&id) {
                continue;
            }
            if !state.forced.contains(&id)
                && state
                    .last_attempt
                    .get(&id)
                    .copied()
                    .or_else(|| repository.initial_attempt())
                    .is_some_and(|last| now.saturating_sub(last) < SCAN_INTERVAL_MS)
            {
                continue;
            }
            let attempted_at = self.deps.clock.now_ms();
            state.forced.remove(&id);
            state.last_attempt.insert(id.clone(), attempted_at);
            state.scanning.insert(id.clone());
            state.scan_generation.insert(id.clone(), generation);
            let release_scan = self.release_claim(|state| &mut state.scanning, &id);
            drop(state);
            let scanner = self.clone();
            self.deps.tasks.spawn_local(async move {
                match contain_future("pull_request_reviews.scan", async {
                    match repository {
                        ScanRepository::Legacy(repository) => {
                            scanner.scan(&repository, generation).await
                        }
                        ScanRepository::Browser(connection) => {
                            scanner.scan_browser(connection, generation).await
                        }
                    }
                })
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => warn("Pull request review scan stopped.", error.as_ref()),
                    Err(report) => log_panic(&report, "Pull request review scan stopped"),
                }
                scanner.state.borrow_mut().scan_generation.remove(&id);
                release_scan.run_now();
                scanner.scan_due();
            });
        }
        Ok(())
    }

    async fn scan_browser(
        &self,
        connection: PullRequestConnection,
        generation: u64,
    ) -> ExecutorResult<()> {
        let Some(stop) = self.state.borrow().timer.clone() else {
            return Ok(());
        };
        let captured = if self.observe_browser.get().is_some() {
            let id = connection.id.clone();
            let permit = self
                .deps
                .store
                .db()
                .reserve_public(NormalPayload::Small, &stop)
                .await?;
            permit
                .read(move |store| store.pull_request_trigger_for_connection(&id))?
                .await?
                .map(|trigger| PullRequestTriggerGeneration::from(&trigger))
        } else {
            None
        };
        if stop.is_cancelled() || !self.generation_is_current(&connection.id, generation) {
            return Ok(());
        }
        let result = scan_repository_pulls(
            self.deps.executors.as_ref(),
            &connection.executor_id,
            connection.project_path.clone(),
            Some(connection.repository.clone()),
            Some(stop.clone()),
        )
        .await;
        if stop.is_cancelled() || !self.generation_is_current(&connection.id, generation) {
            return Ok(());
        }
        match result {
            Ok(list) => {
                let now = self.deps.clock.now_ms();
                let payload = NormalPayload::Large(pull_bytes(&list.pulls));
                let permit = self.deps.store.db().reserve_public(payload, &stop).await?;
                if self.generation_is_current(&connection.id, generation) {
                    let id = connection.id.clone();
                    let scanned_at = permit
                        .write(move |store| store.apply_browser_scan(connection, list, now))?
                        .await?;
                    if !stop.is_cancelled()
                        && self.generation_is_current(&id, generation)
                        && let Some(((observer, trigger), scanned_at)) =
                            self.observe_browser.get().zip(captured).zip(scanned_at)
                    {
                        observer
                            .observe_scan(&id, trigger, &scanned_at, &stop)
                            .await?;
                    }
                }
            }
            Err(error) => {
                let checkout_changed = error
                    .downcast_ref::<GitServiceError>()
                    .is_some_and(|error| error.code == GitServiceErrorCode::GIT_CONFLICT);
                let (status, message) = scan_failure(error.as_ref());
                let permit = self
                    .deps
                    .store
                    .db()
                    .reserve_public(NormalPayload::Small, &stop)
                    .await?;
                if self.generation_is_current(&connection.id, generation) {
                    permit
                        .write(move |store| {
                            if checkout_changed {
                                store.fail_browser_checkout(connection, message)
                            } else {
                                store.fail_browser_scan(connection, status, message)
                            }
                        })?
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn scan(
        self: &Rc<Self>,
        repository: &PullRequestReviewRepository,
        generation: u64,
    ) -> ExecutorResult<()> {
        let outcome = self.read_scan(repository).await;
        let (repository, pulls, checkpoint) = match outcome {
            Ok(ScanOutcome::Applied {
                repository,
                pulls,
                checkpoint,
            }) => (repository, pulls, checkpoint),
            Ok(ScanOutcome::Repeat) => {
                if self.generation_is_current(&repository.id, generation) {
                    self.state.borrow_mut().forced.insert(repository.id.clone());
                }
                return Ok(());
            }
            Ok(ScanOutcome::RecordedFailure) => {
                self.deps.store.scan_projection_installed();
                return Ok(());
            }
            Ok(ScanOutcome::Stale) => return Ok(()),
            Err(error) => {
                if !self.running() || self.deps.store.db().is_sealed() {
                    return Ok(());
                }
                let (status, message) = scan_failure(error.as_ref());
                self.record_failed(repository, status, message).await?;
                return Ok(());
            }
        };
        #[cfg(test)]
        if let Some(EvaluationHold { entered, release }) = self.before_evaluation.take() {
            let _ = entered.send(());
            let _ = release.await;
        }
        self.evaluate(&repository, pulls, checkpoint, generation)
            .await?;
        (self.deps.pump)();
        Ok(())
    }

    async fn read_scan(
        &self,
        repository: &PullRequestReviewRepository,
    ) -> ExecutorResult<ScanOutcome> {
        let (id, expected_at) = (repository.id.clone(), repository.updated_at.clone());
        let checkpoint = self
            .read(move |store| store.prepare_scan(&id, expected_at))
            .await?;
        let Some(checkpoint) = checkpoint else {
            return Ok(ScanOutcome::Stale);
        };
        let expected = gh_repository_identity(&repository.name_with_owner, &repository.url)
            .ok_or("The connected GitHub repository identity is invalid.")?;
        let stored = StoredRepository::from_repository(repository.clone());
        let Some(stop) = self.state.borrow().timer.clone() else {
            return Ok(ScanOutcome::Stale);
        };
        let list = scan_repository_pulls(
            self.deps.executors.as_ref(),
            &stored.executor_id(),
            stored.target().project_path.clone(),
            Some(expected.clone()),
            Some(stop.clone()),
        )
        .await?;
        if !self.running() {
            return Ok(ScanOutcome::Stale);
        }
        let now = self.deps.clock.now_ms();
        let payload = NormalPayload::Large(pull_bytes(&list.pulls));
        Ok(self
            .deps
            .store
            .db()
            .reserve_public(payload, &stop)
            .await?
            .write_scan(move |store| store.apply_scan(checkpoint, expected, list, now))?
            .await?)
    }

    async fn record_failed(
        &self,
        repository: &PullRequestReviewRepository,
        status: PullRequestReviewScanStatus,
        message: String,
    ) -> ExecutorResult<()> {
        let id = repository.id.clone();
        let version = repository.updated_at.clone();
        self.write(move |store| store.record_scan_failure(&id, &version, status, message))
            .await?;
        Ok(())
    }

    async fn evaluate(
        self: &Rc<Self>,
        repository: &PullRequestReviewRepository,
        pulls: Vec<PullRequestSummary>,
        mut checkpoint: ScanCheckpoint,
        generation: u64,
    ) -> ExecutorResult<()> {
        let id = &repository.id;
        let now = self.deps.clock.now_ms();
        let mut statuses = IndexMap::new();
        let checkpoint_for_count = checkpoint.clone();
        let started = self
            .read(move |store| {
                if !store.scan_is_current(&checkpoint_for_count)? {
                    return Ok(None);
                }
                let id = &checkpoint_for_count.repository;
                let today = to_iso_string(now.saturating_sub(DAY_MS))?;
                Ok(Some(
                    store.automatic_runs_since(id, &today)?
                        + store.queued_automatic_run_count(id)?,
                ))
            })
            .await?;
        let Some(mut started) = started else {
            if self.generation_is_current(id, generation) {
                self.state.borrow_mut().forced.insert(id.clone());
            }
            return Ok(());
        };
        let mut observed_now = HashMap::new();
        for pull in pulls {
            if !self.generation_is_current(id, generation) {
                return Ok(());
            }
            let number = pull.number.to_js_string();
            let key = (id.clone(), number.clone());
            let at = {
                let state = self.state.borrow();
                state
                    .head_observed
                    .get(&key)
                    .filter(|(head, _)| *head == pull.head_ref_oid)
                    .map_or(now, |(_, at)| *at)
            };
            observed_now.insert(key, (pull.head_ref_oid.clone(), at));
            loop {
                let expected = checkpoint.clone();
                let pull = pull.clone();
                let settings = repository.input.settings.clone();
                let result = self
                    .deps
                    .store
                    .db()
                    .reserve_public(NormalPayload::Small, &CancellationToken::new())
                    .await?
                    .write_scan(move |store| {
                        store.evaluate_pull(
                            &expected,
                            EvaluatePull {
                                pull,
                                settings,
                                now,
                                head_observed_at: at,
                                started_in_last_day: started,
                            },
                        )
                    })?
                    .await?;
                if !self.generation_is_current(id, generation) {
                    return Ok(());
                }
                match result {
                    PullEvaluation::Stale => {
                        self.state.borrow_mut().forced.insert(id.clone());
                        return Ok(());
                    }
                    PullEvaluation::More(revision) => checkpoint.runs_revision = revision,
                    PullEvaluation::Ready {
                        status,
                        revision,
                        queued,
                    } => {
                        checkpoint.runs_revision = revision;
                        started += u64::from(queued);
                        statuses.insert(number, status);
                        break;
                    }
                }
            }
        }
        let current = loop {
            if !self.generation_is_current(id, generation) {
                break false;
            }
            let expected = checkpoint.clone();
            let Some(revision) = self
                .read(move |store| {
                    if store.scan_is_current(&expected)? {
                        Ok(Some(store.revision()?))
                    } else {
                        Ok(None)
                    }
                })
                .await?
            else {
                break false;
            };
            if self.deps.store.scan_validation_is_current(revision) {
                break true;
            }
        };
        if !current || !self.generation_is_current(id, generation) {
            if self.generation_is_current(id, generation) {
                self.state.borrow_mut().forced.insert(id.clone());
            }
            return Ok(());
        }
        {
            let mut state = self.state.borrow_mut();
            state
                .head_observed
                .retain(|(repository, _), _| repository != id);
            state.head_observed.extend(observed_now);
            state.status.insert(id.clone(), statuses);
        }
        self.deps.store.scan_projection_installed();
        self.request_maintenance(
            id,
            to_iso_string(now.saturating_sub(CLOSED_RUN_RETENTION_MS))?,
        );
        Ok(())
    }

    fn generation_is_current(&self, id: &str, generation: u64) -> bool {
        let state = self.state.borrow();
        state.scan_generation.get(id) == Some(&generation) && state.timer.is_some()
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
        let mut number = Number(0.0);
        let active = || self.running() && !self.deps.store.db().is_sealed();
        while active() {
            let key = id.to_owned();
            let closed = self
                .read(move |store| store.closed_pulls(&key, number))
                .await?;
            let count = closed.len();
            for pull in closed {
                number = pull;
                let mut sequence = 0;
                while active() {
                    let key = id.to_owned();
                    let runs = self
                        .read(move |store| store.runs_to_archive(&key, number, sequence))
                        .await?;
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
                    }
                    if count < REVIEW_HISTORY_BATCH_SIZE {
                        break;
                    }
                }
            }
            if count < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        while active() {
            let (key, before) = (id.to_owned(), before.to_owned());
            let removed = self
                .write(move |store| store.prune_closed_runs(&key, &before))
                .await?;
            if removed < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        while active() {
            let (key, before) = (id.to_owned(), before.to_owned());
            let removed = self
                .write(move |store| store.prune_closed_pulls(&key, &before))
                .await?;
            if removed < REVIEW_HISTORY_BATCH_SIZE {
                break;
            }
        }
        Ok(())
    }

    async fn archive_run(&self, run: &str, chat: &str) -> ExecutorResult<()> {
        let (run, chat) = (run.to_owned(), chat.to_owned());
        let (key, source) = (run.clone(), chat.clone());
        if !self
            .read(move |store| store.is_run_pending_archival(&key, &source))
            .await?
        {
            return Ok(());
        }
        self.deps.archive.archive_chat(&chat).await?;
        if !self.running() || self.deps.store.db().is_sealed() {
            return Ok(());
        }
        self.write(move |store| {
            store.update_run(
                &run,
                |mut current| {
                    if current.payload.chat_id.as_deref() == Some(chat.as_str())
                        && !current.payload.chat_archived
                    {
                        current.payload.chat_archived = true;
                        Some(current)
                    } else {
                        None
                    }
                },
                None,
            )?;
            Ok(())
        })
        .await
    }
    async fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&PullRequestReviewStore) -> StoreResult<T> + Send + 'static,
    ) -> ExecutorResult<T> {
        Ok(self
            .deps
            .store
            .db()
            .reserve_public(NormalPayload::Small, &CancellationToken::new())
            .await?
            .read(read)?
            .await?)
    }

    async fn write<T: Send + 'static>(
        &self,
        write: impl FnOnce(&PullRequestReviewStore) -> StoreResult<T> + Send + 'static,
    ) -> ExecutorResult<T> {
        Ok(self
            .deps
            .store
            .db()
            .reserve_public(NormalPayload::Small, &CancellationToken::new())
            .await?
            .write(write)?
            .await?)
    }
}

fn scan_failure(
    error: &(dyn std::error::Error + 'static),
) -> (PullRequestReviewScanStatus, String) {
    let unavailable = as_domain_error(error)
        .is_some_and(|error| error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
        || as_agent_call_error(error).is_some();
    if unavailable {
        (
            PullRequestReviewScanStatus::ExecutorUnavailable,
            "The executor is offline. Reviews resume when it reconnects.".into(),
        )
    } else {
        (
            PullRequestReviewScanStatus::Failed,
            error_message(
                ErrorInput::Error(error),
                Some("The pull requests could not be read."),
            )
            .into_owned(),
        )
    }
}

pub(crate) fn pull_bytes(pulls: &Vec<PullRequestSummary>) -> usize {
    let mut bytes = pulls
        .capacity()
        .saturating_mul(std::mem::size_of::<PullRequestSummary>());
    for pull in pulls {
        if bytes >= 32 * 1024 * 1024 {
            break;
        }
        bytes = bytes.saturating_add(
            [
                &pull.title,
                &pull.author,
                &pull.head_ref_name,
                &pull.base_ref_name,
                &pull.created_at,
                &pull.updated_at,
                &pull.url,
                &pull.head_ref_oid,
            ]
            .into_iter()
            .map(String::capacity)
            .sum(),
        );
        bytes = bytes.saturating_add(
            pull.labels
                .capacity()
                .saturating_mul(std::mem::size_of::<String>()),
        );
        bytes = bytes.saturating_add(pull.labels.iter().map(String::capacity).sum());
    }
    bytes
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
