use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    log::{Logger, create_logger},
    reference_retention::RetainReferences,
    tracked_tasks::TrackedTasks,
};
use garcon_chats::store::PreparedRemoval;
use garcon_contract::pull_request_reviews::{
    PullRequestReviewRecoveryResponse, PullRequestReviewRepository, PullRequestReviewRun,
    PullRequestReviewRunDetail, PullRequestReviewRunsResponse, PullRequestReviewsSnapshot,
};
use garcon_execution::command_ledger::CommandLedger;
use garcon_http::routes::pull_request_reviews_worker::{ReviewReadback, ReviewRequest};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, Number};
use garcon_ledger::service::TranscriptCommitEvent;
use garcon_stores::error::StoreResult;
use garcon_stores::pull_request_reviews::{
    database::NormalPayload,
    errors::{review_not_found, review_storage_unavailable},
    store::{PullRequestReviewStore, ReviewRunCursor},
};
use serde_json::Value;

use super::{
    GhServiceSource,
    commands::ReviewCommands,
    host::ReviewRepositoryHost,
    poster_worker::{PostAuthority, PullRequestReviewPoster},
    review_removal::prepare_review_removal,
    runner_worker::{ReviewRunner, RunnerDeps},
    scanner_worker::{
        ArchiveReviewChat, ObservePullRequestScan, PullRequestReviewScanner,
        PullRequestReviewScannerDeps,
    },
    service_worker::{PullRequestReviewRepositories, PullRequestReviewRepositoriesDeps},
    storage::ReviewStorage,
};

pub struct PullRequestReviewsDeps {
    pub executors: Rc<dyn GhServiceSource>,
    pub host: Rc<dyn ReviewRepositoryHost>,
    pub commands: Rc<dyn ReviewCommands>,
    pub turns: Rc<CommandLedger>,
    pub archive: Rc<dyn ArchiveReviewChat>,
    pub retain_executor_references: Option<RetainReferences>,
    pub on_invalidated: Rc<dyn Fn(u64) -> ExecutorResult<()>>,
    pub clock: Rc<dyn Clock>,
}

pub struct PreparedPullRequestReviews(Option<Rc<ReviewStorage>>);

pub async fn prepare_reviews(workspace: &Path, now_ms: i64) -> PreparedPullRequestReviews {
    prepared_reviews(ReviewStorage::open(workspace, now_ms).await)
}

#[cfg(any(test, feature = "test-support"))]
pub async fn prepare_reviews_with_test_options(
    workspace: &Path,
    now_ms: i64,
    options: garcon_stores::pull_request_reviews::store::ReviewStoreTestOptions,
) -> PreparedPullRequestReviews {
    prepared_reviews(ReviewStorage::open_with_test_options(workspace, now_ms, options).await)
}

fn prepared_reviews(opened: ExecutorResult<Rc<ReviewStorage>>) -> PreparedPullRequestReviews {
    let store = match opened {
        Ok(store) => Some(store),
        Err(error) => {
            create_logger("pull-request-reviews").warn(&format!(
                "Pull request review storage could not open; reviews remain unavailable until restart: {error}"
            ));
            None
        }
    };
    PreparedPullRequestReviews(store)
}

pub struct PullRequestReviewsRuntime {
    service: Option<PullRequestReviews>,
    tasks: TrackedTasks,
}

struct PullRequestReviews {
    store: Rc<ReviewStorage>,
    repositories: PullRequestReviewRepositories,
    scanner: Rc<PullRequestReviewScanner>,
    runner: Rc<ReviewRunner>,
    poster: Rc<PullRequestReviewPoster>,
}

impl PullRequestReviewsRuntime {
    pub fn bind(prepared: PreparedPullRequestReviews, deps: PullRequestReviewsDeps) -> Self {
        let tasks = TrackedTasks::default();
        let service = prepared
            .0
            .map(|store| PullRequestReviews::new(store, deps, &tasks));
        Self { service, tasks }
    }

    fn service(&self) -> ExecutorResult<&PullRequestReviews> {
        self.service
            .as_ref()
            .ok_or_else(|| review_storage_unavailable().into())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn check_database(&self) -> ExecutorResult<()> {
        if self.service()?.store.db().is_sealed() {
            return Err(review_storage_unavailable().into());
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn seal_observer_for_test(&self) -> tokio_util::sync::CancellationToken {
        self.service().unwrap().store.db().seal_observer_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_observer_for_test(&self) -> tokio_util::sync::CancellationToken {
        self.service().unwrap().store.db().public_shutdown().clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn db_for_test(&self) -> &Rc<garcon_stores::pull_request_reviews::database::ReviewDb> {
        self.service().unwrap().store.db()
    }

    #[cfg(test)]
    pub(super) fn permission_timer_armed_for_test(&self, run: &str) -> bool {
        self.service().unwrap().runner.timer_armed_for_test(run)
    }

    pub fn start(&self) -> ExecutorResult<()> {
        if let Some(service) = &self.service {
            if service.store.db().is_sealed() {
                return Err(review_storage_unavailable().into());
            }
            service.runner.start();
            service.scanner.start();
        }
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(service) = &self.service {
            service.store.db().stop_public();
            service.scanner.stop();
            service.runner.stop();
        }
    }

    pub async fn close(&self) {
        self.stop();
        self.tasks.cancel();
        if let Some(service) = &self.service {
            service.poster.stop_io();
            service.store.close().await;
        }
    }

    pub fn close_blocking(&self) {
        self.stop();
        self.tasks.cancel();
        if let Some(service) = &self.service {
            service.poster.stop_io();
            service.store.close_blocking();
        }
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.service
            .as_ref()
            .is_none_or(|service| service.store.references_provider(id))
    }

    pub fn references_browser_executor(&self, id: &str) -> bool {
        self.service
            .as_ref()
            .is_none_or(|service| service.store.references_browser_executor(id))
    }

    pub fn bind_workflow_scan_observer(&self, observer: Rc<dyn ObservePullRequestScan>) {
        if let Some(service) = &self.service {
            service.scanner.bind_browser_observer(observer);
        }
    }

    pub fn workflow_trigger_database(
        &self,
    ) -> ExecutorResult<Rc<garcon_stores::pull_request_reviews::database::ReviewDb>> {
        Ok(self.service()?.store.db().clone())
    }

    pub fn request_workflow_baseline(&self, connection_id: &str) {
        if let Some(service) = &self.service {
            service.scanner.request_repository_scan(connection_id);
        }
    }

    pub async fn workflow_review_target(
        &self,
        connection: &garcon_contract::pull_request_browser::PullRequestConnection,
        number: u32,
        signal: &tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<garcon_contract::gh::PullRequestReviewTarget> {
        self.service()?
            .poster
            .workflow_target(connection, number, signal)
            .await
    }

    pub async fn post_workflow_review(
        &self,
        connection: &garcon_contract::pull_request_browser::PullRequestConnection,
        event: &garcon_stores::pull_request_reviews::trigger_policy::EligiblePull,
        actor: garcon_contract::gh::GhActorIdentity,
        review: &str,
        signal: &tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<garcon_contract::gh::PullRequestCommentRef> {
        self.service()?
            .poster
            .post_workflow_review(connection, event, actor, review, signal)
            .await
    }

    pub fn handle_transcript_commit(&self, event: &TranscriptCommitEvent) -> ExecutorResult<()> {
        if let Some(service) = &self.service {
            service.runner.handle_transcript_commit(event);
        }
        Ok(())
    }

    pub async fn prepare_chat_removal(&self, id: String) -> Option<PreparedRemoval> {
        let service = self.service.as_ref()?;
        prepare_review_removal(service.store.db(), service.store.settlements(), id).await
    }
}

impl PullRequestReviews {
    fn new(store: Rc<ReviewStorage>, deps: PullRequestReviewsDeps, tasks: &TrackedTasks) -> Self {
        store.bind_invalidation(deps.on_invalidated);
        let poster = Rc::new(PullRequestReviewPoster::new(
            store.clone(),
            deps.executors.clone(),
            deps.clock.clone(),
        ));
        let runner = ReviewRunner::new(RunnerDeps {
            storage: store.clone(),
            poster: poster.clone(),
            commands: deps.commands,
            turns: deps.turns,
            clock: deps.clock.clone(),
            tasks: tasks.clone(),
        });
        let scanner = Rc::new(PullRequestReviewScanner::new(
            PullRequestReviewScannerDeps {
                store: store.clone(),
                executors: deps.executors.clone(),
                pump: Rc::new({
                    let runner = Rc::downgrade(&runner);
                    move || {
                        if let Some(runner) = runner.upgrade() {
                            runner.request_pump();
                        }
                    }
                }),
                archive: deps.archive,
                clock: deps.clock.clone(),
                tasks: tasks.clone(),
            },
        ));
        store.bind_repository_changes(Rc::new({
            let scanner = Rc::downgrade(&scanner);
            move |id, removed| {
                if let Some(scanner) = scanner.upgrade() {
                    if removed {
                        scanner.forget(id);
                    } else {
                        scanner.request_repository_scan(id);
                    }
                }
            }
        }));
        let repositories = PullRequestReviewRepositories::new(PullRequestReviewRepositoriesDeps {
            store: store.clone(),
            executors: deps.executors,
            host: deps.host,
            scanner: scanner.clone(),
            poster: poster.clone(),
            retain_executor_references: deps.retain_executor_references,
            clock: deps.clock,
        });
        Self {
            store,
            repositories,
            scanner,
            runner,
            poster,
        }
    }
}

#[async_trait(?Send)]
impl garcon_http::routes::pull_request_reviews_worker::PullRequestReviewRoutes
    for PullRequestReviewsRuntime
{
    async fn snapshot(
        &self,
        request: &ReviewRequest,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        let service = self.service()?;
        let rows = read(
            &service.store,
            request,
            NormalPayload::Snapshot,
            PullRequestReviewStore::snapshot_rows,
        )
        .await?;
        Ok(service.repositories.project_snapshot(rows))
    }

    async fn connect(
        &self,
        request: &ReviewRequest,
        raw: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>> {
        let service = self.service()?;
        let (repository, rows) = service
            .repositories
            .connect(&authority(request), raw)
            .await?;
        Ok((repository, service.repositories.project_snapshot(rows)))
    }

    async fn update(
        &self,
        request: &ReviewRequest,
        id: &str,
        raw: &Value,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRepository>> {
        let service = self.service()?;
        let (repository, rows) = service
            .repositories
            .update(&authority(request), id, raw)
            .await?;
        Ok((repository, service.repositories.project_snapshot(rows)))
    }

    async fn remove(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        let service = self.service()?;
        let rows = service.repositories.remove(&authority(request), id).await?;
        Ok(service.repositories.project_snapshot(rows))
    }

    async fn scan(&self, request: &ReviewRequest, id: Option<&str>) -> ExecutorResult<()> {
        self.service()?
            .scanner
            .request_scan(request.signal(), || request.assert_current(), id)
            .await
    }

    async fn runs(
        &self,
        request: &ReviewRequest,
        id: &str,
        number: Number,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRunsResponse> {
        let service = self.service()?;
        let id = id.to_owned();
        let cursor = cursor.cloned();
        let (page, revision) = read(
            &service.store,
            request,
            NormalPayload::Small,
            move |store| {
                store.require_repository(&id)?;
                Ok((
                    store.runs_for_pull(&id, number, cursor.as_ref())?,
                    store.pull_runs_revision(&id, number)?,
                ))
            },
        )
        .await?;
        Ok(PullRequestReviewRunsResponse {
            runs: page
                .runs
                .into_iter()
                .map(|run| service.repositories.project_run(run))
                .collect(),
            next_cursor: page.next_cursor,
            revision,
        })
    }

    async fn run_detail(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewRunDetail> {
        let service = self.service()?;
        let id = id.to_owned();
        let run = read(
            &service.store,
            request,
            NormalPayload::Small,
            move |store| {
                store
                    .get_run(&id)?
                    .ok_or_else(|| review_not_found("Review").into())
            },
        )
        .await?;
        Ok(service.repositories.project_run_detail(run))
    }

    async fn recovery_runs(
        &self,
        request: &ReviewRequest,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRecoveryResponse> {
        let service = self.service()?;
        let cursor = cursor.cloned();
        let page = read(
            &service.store,
            request,
            NormalPayload::Small,
            move |store| store.recovery_runs(cursor.as_ref()),
        )
        .await?;
        Ok(PullRequestReviewRecoveryResponse {
            runs: page
                .runs
                .into_iter()
                .map(|run| service.repositories.project_run(run))
                .collect(),
            next_cursor: page.next_cursor,
        })
    }

    async fn review(
        &self,
        request: &ReviewRequest,
        id: &str,
        number: Number,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        let service = self.service()?;
        let (run, rows) = service
            .runner
            .review(
                request.signal(),
                || request.assert_current(),
                id.to_owned(),
                number,
            )
            .await?;
        Ok((
            service.repositories.project_run(run),
            service.repositories.project_snapshot(rows),
        ))
    }

    async fn stop_run(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<PullRequestReviewsSnapshot> {
        let service = self.service()?;
        let rows = service
            .runner
            .stop_run(request.signal(), || request.assert_current(), id.to_owned())
            .await?;
        Ok(service.repositories.project_snapshot(rows))
    }

    async fn post_run(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        let service = self.service()?;
        let (run, rows) = service.poster.post(Some(&authority(request)), id).await?;
        Ok((
            service.repositories.project_run(run),
            service.repositories.project_snapshot(rows),
        ))
    }

    async fn abandon_post(
        &self,
        request: &ReviewRequest,
        id: &str,
    ) -> ExecutorResult<ReviewReadback<PullRequestReviewRun>> {
        let service = self.service()?;
        let (run, rows) = service.poster.abandon(&authority(request), id).await?;
        Ok((
            service.repositories.project_run(run),
            service.repositories.project_snapshot(rows),
        ))
    }
}

fn authority(request: &ReviewRequest) -> PostAuthority {
    let request = request.clone();
    PostAuthority {
        signal: request.signal().clone(),
        assert_current: Rc::new(move || request.assert_current()),
    }
}

async fn read<T: Send + 'static>(
    store: &ReviewStorage,
    request: &ReviewRequest,
    payload: NormalPayload,
    command: impl FnOnce(&PullRequestReviewStore) -> StoreResult<T> + Send + 'static,
) -> ExecutorResult<T> {
    let permit = store.db().reserve_public(payload, request.signal()).await?;
    request.assert_current()?;
    Ok(permit.read(command)?.await?)
}

#[cfg(test)]
mod tests;

mod browser;

#[cfg(test)]
mod scenario_tests;

#[cfg(test)]
mod service_tests;
