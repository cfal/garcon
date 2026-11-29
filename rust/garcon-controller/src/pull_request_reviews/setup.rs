//! Ports `server/controller/pull-request-reviews/setup.ts`.

use std::{
    cell::{Cell, OnceCell},
    path::Path,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::pull_request_reviews::{
    PullRequestReviewRecoveryResponse, PullRequestReviewRepository, PullRequestReviewRun,
    PullRequestReviewRunDetail, PullRequestReviewRunsResponse, PullRequestReviewTrigger,
    PullRequestReviewsSnapshot,
};
use garcon_execution::{command_ledger::CommandLedger, reference_writes::RetainExecutorReferences};
use garcon_http::routes::pull_request_reviews::PullRequestReviewRoutes;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, Number, clock::to_iso_string};
use garcon_ledger::service::TranscriptCommitEvent;
use garcon_stores::pull_request_reviews::{
    errors::{review_conflict, review_not_found, review_storage_unavailable},
    store::{PullRequestReviewStore, ReviewRunCursor},
};
use serde_json::Value;
use tokio::task::spawn_local;

use super::{
    GhServiceSource,
    poster::PullRequestReviewPoster,
    runner::{PullRequestReviewRunner, PullRequestReviewRunnerDeps, ReviewCommands},
    scanner::{ArchiveReviewChat, PullRequestReviewScanner, PullRequestReviewScannerDeps},
    service::{
        PullRequestReviewRepositories, PullRequestReviewRepositoriesDeps, ReviewRepositoryHost,
    },
};

pub struct PullRequestReviewsDeps {
    pub executors: Rc<dyn GhServiceSource>,
    pub host: Rc<dyn ReviewRepositoryHost>,
    pub commands: Rc<dyn ReviewCommands>,
    pub turns: Rc<CommandLedger>,
    pub archive: Rc<dyn ArchiveReviewChat>,
    pub retain_executor_references: Option<RetainExecutorReferences>,
    pub on_invalidated: Rc<dyn Fn(u64) -> ExecutorResult<()>>,
    pub clock: Rc<dyn Clock>,
}

/// The review service as the rest of the controller holds it. The shell hands
/// the handle out before the service is composed; unbound, as with unreadable
/// storage, it reports every provider as referenced.
#[derive(Clone, Default)]
pub struct PullRequestReviewHandle(Rc<OnceCell<Rc<PullRequestReviewsRuntime>>>);

impl PullRequestReviewHandle {
    pub fn bind(&self, reviews: Rc<PullRequestReviewsRuntime>) -> bool {
        self.0.set(reviews).is_ok()
    }

    pub fn get(&self) -> Option<Rc<PullRequestReviewsRuntime>> {
        self.0.get().cloned()
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.0
            .get()
            .is_none_or(|reviews| reviews.references_api_provider(id).unwrap_or(true))
    }
}

pub struct PullRequestReviewsRuntime {
    service: Option<PullRequestReviews>,
}

struct PullRequestReviews {
    store: Rc<PullRequestReviewStore>,
    repositories: PullRequestReviewRepositories,
    scanner: Rc<PullRequestReviewScanner>,
    runner: Rc<PullRequestReviewRunner>,
    poster: Rc<PullRequestReviewPoster>,
    changed: Rc<dyn Fn()>,
}

impl PullRequestReviewsRuntime {
    pub fn initialize(workspace: &Path, deps: PullRequestReviewsDeps) -> Self {
        let service = PullRequestReviewStore::open(workspace)
            .and_then(|store| PullRequestReviews::new(Rc::new(store), deps));
        let service = match service {
            Ok(service) => Some(service),
            Err(_) => {
                create_logger("pull-request-reviews").warn("Pull request review storage could not open; reviews remain unavailable until restart.");
                None
            }
        };
        Self { service }
    }

    fn service(&self) -> ExecutorResult<&PullRequestReviews> {
        self.service
            .as_ref()
            .ok_or_else(|| review_storage_unavailable().into())
    }

    pub fn start(&self) -> ExecutorResult<()> {
        if let Some(service) = &self.service {
            service.runner.start()?;
            service.scanner.start();
        }
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(service) = &self.service {
            service.scanner.stop();
            service.runner.stop();
        }
    }

    pub fn close(&self) {
        if let Some(service) = &self.service {
            service.store.close();
        }
    }

    pub fn references_api_provider(&self, id: &str) -> ExecutorResult<bool> {
        self.service.as_ref().map_or(Ok(true), |service| {
            service.repositories.references_api_provider(id)
        })
    }

    pub fn handle_transcript_commit(&self, event: &TranscriptCommitEvent) -> ExecutorResult<()> {
        if let Some(service) = &self.service {
            service.runner.handle_transcript_commit(event)?;
        }
        Ok(())
    }

    pub fn handle_chat_removed(&self, id: &str) -> ExecutorResult<()> {
        if let Some(service) = &self.service
            && service.store.available()
            && service.store.mark_chat_removed(id)?
        {
            (service.changed)();
        }
        Ok(())
    }
}

impl PullRequestReviews {
    fn new(
        store: Rc<PullRequestReviewStore>,
        deps: PullRequestReviewsDeps,
    ) -> ExecutorResult<Self> {
        store.interrupt_active_runs(&to_iso_string(deps.clock.now_ms())?)?;
        let changed = invalidation(&store, deps.on_invalidated);
        let poster = Rc::new(PullRequestReviewPoster::new(
            store.clone(),
            deps.executors.clone(),
            changed.clone(),
            deps.clock.clone(),
        ));
        let runner = Rc::new(PullRequestReviewRunner::new(PullRequestReviewRunnerDeps {
            store: store.clone(),
            poster: poster.clone(),
            commands: deps.commands,
            turns: deps.turns,
            changed: changed.clone(),
            clock: deps.clock.clone(),
        }));
        let scanner = Rc::new(PullRequestReviewScanner::new(
            PullRequestReviewScannerDeps {
                store: store.clone(),
                executors: deps.executors.clone(),
                runner: runner.clone(),
                archive: deps.archive,
                changed: changed.clone(),
                clock: deps.clock.clone(),
            },
        ));
        let repositories = PullRequestReviewRepositories::new(PullRequestReviewRepositoriesDeps {
            store: store.clone(),
            executors: deps.executors,
            host: deps.host,
            scanner: scanner.clone(),
            poster: poster.clone(),
            runner: runner.clone(),
            retain_executor_references: deps.retain_executor_references,
            changed: changed.clone(),
            clock: deps.clock,
        });
        Ok(Self {
            store,
            repositories,
            scanner,
            runner,
            poster,
            changed,
        })
    }
}

type Invalidate = dyn Fn(u64) -> ExecutorResult<()>;

fn invalidation(store: &Rc<PullRequestReviewStore>, invalidate: Rc<Invalidate>) -> Rc<dyn Fn()> {
    let store = Rc::downgrade(store);
    let scheduled = Rc::new(Cell::new(false));
    Rc::new(move || {
        if scheduled.replace(true) {
            return;
        }
        let (scheduled, store, invalidate) = (scheduled.clone(), store.clone(), invalidate.clone());
        spawn_local(async move {
            scheduled.set(false);
            if let Some(store) = store.upgrade()
                && store.available()
                && let Err(error) = store.revision().and_then(|revision| invalidate(revision))
            {
                create_logger("pull-request-reviews")
                    .warn(&format!("Review invalidation failed. {{ error: {error} }}"));
            }
        });
    })
}

#[async_trait(?Send)]
impl PullRequestReviewRoutes for PullRequestReviewsRuntime {
    fn snapshot(&self) -> ExecutorResult<PullRequestReviewsSnapshot> {
        self.service()?.repositories.snapshot()
    }

    async fn connect(&self, raw: &Value) -> ExecutorResult<PullRequestReviewRepository> {
        let service = self.service()?;
        let repository = service.repositories.connect(raw).await?;
        service.scanner.request_scan(Some(&repository.id))?;
        Ok(repository)
    }

    async fn update(&self, id: &str, raw: &Value) -> ExecutorResult<PullRequestReviewRepository> {
        let service = self.service()?;
        let repository = service.repositories.update(id, raw).await?;
        service.scanner.request_scan(Some(id))?;
        Ok(repository)
    }

    fn remove(&self, id: &str) -> ExecutorResult<()> {
        let service = self.service()?;
        service.repositories.remove(id)?;
        service.scanner.forget(id);
        Ok(())
    }

    fn scan(&self, id: Option<&str>) -> ExecutorResult<()> {
        let service = self.service()?;
        if let Some(id) = id {
            service.repositories.require(id)?;
        }
        service.scanner.request_scan(id)
    }

    fn runs(
        &self,
        id: &str,
        number: Number,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRunsResponse> {
        let service = self.service()?;
        service.repositories.require(id)?;
        let page = service.store.runs_for_pull(id, number, cursor)?;
        Ok(PullRequestReviewRunsResponse {
            runs: page
                .runs
                .into_iter()
                .map(|run| service.repositories.project_run(run))
                .collect(),
            next_cursor: page.next_cursor,
            revision: service.store.pull_runs_revision(id, number)?,
        })
    }

    fn run_detail(&self, id: &str) -> ExecutorResult<PullRequestReviewRunDetail> {
        let service = self.service()?;
        let run = service
            .store
            .get_run(id)?
            .ok_or_else(|| review_not_found("Review"))?;
        Ok(service.repositories.project_run_detail(run))
    }

    fn recovery_runs(
        &self,
        cursor: Option<&ReviewRunCursor>,
    ) -> ExecutorResult<PullRequestReviewRecoveryResponse> {
        let service = self.service()?;
        let page = service.store.recovery_runs(cursor)?;
        Ok(PullRequestReviewRecoveryResponse {
            runs: page
                .runs
                .into_iter()
                .map(|run| service.repositories.project_run(run))
                .collect(),
            next_cursor: page.next_cursor,
        })
    }

    fn review(&self, id: &str, number: Number) -> ExecutorResult<PullRequestReviewRun> {
        let service = self.service()?;
        service.repositories.require(id)?;
        let pull = service.repositories.require_pull(id, number)?;
        let run = service
            .runner
            .enqueue(id, &pull, PullRequestReviewTrigger::Manual)?;
        service.runner.pump()?;
        let run = service
            .store
            .get_run(&run.id)?
            .map_or(run, |detail| detail.run);
        Ok(service.repositories.project_run(run))
    }

    async fn stop_run(&self, id: &str) -> ExecutorResult<()> {
        self.service()?.runner.stop_run(id).await
    }

    async fn post_run(&self, id: &str) -> ExecutorResult<PullRequestReviewRun> {
        let service = self.service()?;
        service.poster.post(id).await?;
        let run = service
            .store
            .get_run(id)?
            .ok_or_else(|| review_conflict("The review no longer exists."))?;
        Ok(service.repositories.project_run(run.run))
    }

    fn abandon_post(&self, id: &str) -> ExecutorResult<PullRequestReviewRun> {
        let service = self.service()?;
        service.poster.abandon(id)?;
        let run = service
            .store
            .get_run(id)?
            .ok_or_else(|| review_not_found("Review"))?;
        Ok(service.repositories.project_run(run.run))
    }
}

#[cfg(test)]
mod tests;
