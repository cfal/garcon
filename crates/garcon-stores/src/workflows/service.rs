use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::Path,
    rc::Rc,
};

use garcon_base::reference_retention::{ReferenceLease, ReferenceWrites, RetainReferences};
use garcon_contract::workflows::{WorkflowRunOrigin, WorkflowRunOriginKind};
use garcon_js::{Clock, clock::to_iso_string};
use rusqlite::Connection;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::private_sqlite::worker::{Class, Refused, Worker};

use super::{
    definitions,
    errors::{FaultResult, WorkflowResult, WorkflowStoreError, WorkflowStoreErrorKind, cancelled},
    journal, pr_reviews, receipts,
    records::{
        AbandonRequest, AbandonedRun, Acknowledged, AddItemRequest, AddOperationRequest,
        ArchiveRequest, ArchivedRun, AttemptRecord, AttemptRef, BudgetExtended, BudgetProbe,
        Checkpoint, CheckpointSource, ClaimOutcome, ClaimRequest, CloseIntakeRequest,
        CommitOutcome, ConfirmLinkRequest, Cursor, DecideRequest, Decided, DefinitionSummary,
        DeleteDefinitionRequest, DeletedDefinition, ExtendBudgetRequest, IntakeClosed,
        JournalCommit, JournalPage, LinkedOperation, OpenedJournal, OperationAdded,
        OperationRecord, Page, PendingTimer, PublishRequest, PublishedRevision, Receipt, Receipted,
        ReconcileRequest, RetryAdmitted, RetryRequest, RunDetail, RunFilter, RunPageRecord,
        RunReferences, RunSummary, SettleOutcome, SettleRequest, Settlement, SidebarSnapshot,
        SignalBatchRequest, SignalOutcome, SignalRequest, StartRunRequest, StartedRun, StopRequest,
        StoppedRun, StoredBundle, TimerFireOutcome, TimerPage, WorkspaceClaimOutcome,
        WorkspaceSettlementRequest,
    },
    runs, sidebar,
    store::{Changes, WorkflowCommit, WorkflowStore, WorkflowStoreOptions},
    timers, triggered_starts,
};

const NORMAL_CAPACITY: usize = 32;
const LIFECYCLE_CAPACITY: usize = 16;

#[cfg(test)]
mod tests;

#[cfg(test)]
tokio::task_local! {
    pub(super) static WORKER_STARTED: std::sync::Arc<std::sync::OnceLock<std::time::Instant>>;
}

pub struct WorkflowJournalOptions {
    pub clock: Rc<dyn Clock>,
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
    pub store: WorkflowStoreOptions,
}

type RevisionCallback = Rc<dyn Fn(u64)>;

#[derive(Default)]
struct Subscribers {
    next_id: u64,
    entries: Vec<(u64, RevisionCallback)>,
}

impl Subscribers {
    fn insert(&mut self, callback: RevisionCallback) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push((id, callback));
        id
    }

    fn remove(&mut self, id: u64) {
        self.entries.retain(|(entry, _)| *entry != id);
    }

    fn snapshot(&self) -> Vec<RevisionCallback> {
        self.entries
            .iter()
            .map(|(_, callback)| Rc::clone(callback))
            .collect()
    }
}

pub struct RevisionSubscription {
    subscribers: Rc<RefCell<Subscribers>>,
    id: u64,
}

impl Drop for RevisionSubscription {
    fn drop(&mut self) {
        self.subscribers.borrow_mut().remove(self.id);
    }
}

struct Publication {
    references: RefCell<Option<HashMap<String, RunReferences>>>,
    revision: Cell<u64>,
    subscribers: Rc<RefCell<Subscribers>>,
}

impl Publication {
    fn publish(&self, commit: WorkflowCommit) {
        let revision = commit.revision;
        self.revision.set(revision);
        if let Some(runs) = self.references.borrow_mut().as_mut() {
            for (run_id, references) in commit.references {
                match references {
                    Some(references) => {
                        runs.insert(run_id, references);
                    }
                    None => {
                        runs.remove(&run_id);
                    }
                }
            }
        }
        let subscribers = self.subscribers.borrow().snapshot();
        for subscriber in subscribers {
            subscriber(revision);
        }
    }

    fn holds(&self, select: impl Fn(&RunReferences) -> bool) -> bool {
        self.references
            .borrow()
            .as_ref()
            .is_none_or(|runs| runs.values().any(select))
    }
}

#[derive(Default)]
struct PendingWrites {
    executors: ReferenceWrites,
    api_providers: ReferenceWrites,
    chats: ReferenceWrites,
}

#[derive(Default)]
struct DefinitionHeadGuards {
    writing: ReferenceWrites,
    retained: ReferenceWrites,
}

impl DefinitionHeadGuards {
    fn begin_write(&self, definition_id: &str) -> WorkflowResult<ReferenceLease> {
        if self.retained.contains(definition_id) {
            return Err(WorkflowStoreError::new(
                WorkflowStoreErrorKind::Conflict,
                "The workflow definition is retained by a pending automation update.",
            ));
        }
        Ok(self.writing.retain([definition_id.to_owned()]))
    }

    fn retain(&self, definition_id: &str) -> WorkflowResult<ReferenceLease> {
        if self.writing.contains(definition_id) {
            return Err(WorkflowStoreError::new(
                WorkflowStoreErrorKind::Conflict,
                "The workflow definition is being saved or deleted. Refresh and try again.",
            ));
        }
        Ok(self.retained.retain([definition_id.to_owned()]))
    }
}

#[derive(Default)]
struct Retained {
    executors: Vec<String>,
    api_providers: Vec<String>,
    chats: Vec<String>,
}

pub struct WorkflowJournal {
    worker: Worker<WorkflowStore, WorkflowCommit>,
    publication: Rc<Publication>,
    pending: PendingWrites,
    definition_heads: DefinitionHeadGuards,
    clock: Rc<dyn Clock>,
    retain_executor_references: Option<RetainReferences>,
    retain_provider_references: Option<RetainReferences>,
    store_id: String,
    completions: TaskTracker,
}

impl WorkflowJournal {
    pub async fn open(
        workspace_dir: &Path,
        options: WorkflowJournalOptions,
    ) -> WorkflowResult<(Self, OpenedJournal)> {
        let WorkflowJournalOptions {
            clock,
            retain_executor_references,
            retain_provider_references,
            store,
        } = options;
        let now = timestamp(clock.as_ref())?;
        let publication = Rc::new(Publication {
            references: RefCell::new(None),
            revision: Cell::new(0),
            subscribers: Rc::new(RefCell::new(Subscribers::default())),
        });
        let path = workspace_dir.to_owned();
        let (failure, reason) = tokio::sync::oneshot::channel();
        let (worker, opened) = Worker::open(
            "garcon-workflows-db",
            (NORMAL_CAPACITY, LIFECYCLE_CAPACITY),
            move || {
                let store = WorkflowStore::open(&path, store)
                    .map_err(|error| {
                        let _ = failure.send(error);
                    })
                    .ok()?;
                let opened = store.opened(&now).ok()?;
                let store_id = store.store_id().to_owned();
                Some((store, (opened, store_id)))
            },
            WorkflowStore::available,
            {
                let publication = publication.clone();
                move |commit| publication.publish(commit)
            },
        )
        .await
        .map_err(|_| WorkflowStoreError::unavailable())?;
        let Some((opened, store_id)) = opened else {
            worker.close().await;
            return Err(reason
                .await
                .unwrap_or_else(|_| WorkflowStoreError::unavailable()));
        };
        publication.references.replace(Some(opened.references));
        publication.revision.set(opened.journal.revision);
        Ok((
            Self {
                worker,
                publication,
                pending: PendingWrites::default(),
                definition_heads: DefinitionHeadGuards::default(),
                clock,
                retain_executor_references,
                retain_provider_references,
                store_id,
                completions: TaskTracker::new(),
            },
            opened.journal,
        ))
    }

    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub fn is_available(&self) -> bool {
        !self.worker.is_sealed()
    }

    pub fn revision(&self) -> u64 {
        self.publication.revision.get()
    }

    pub fn subscribe_revision(&self, callback: Rc<dyn Fn(u64)>) -> RevisionSubscription {
        let subscribers = Rc::clone(&self.publication.subscribers);
        let id = subscribers.borrow_mut().insert(callback);
        RevisionSubscription { subscribers, id }
    }

    pub async fn close(&self) {
        self.worker.close().await;
        self.completions.close();
        self.completions.wait().await;
    }

    pub fn close_blocking(&self) {
        self.worker.close_blocking();
        self.completions.close();
    }

    pub fn references_executor(&self, id: &str) -> bool {
        self.worker.is_sealed()
            || self.pending.executors.contains(id)
            || self.publication.holds(|run| run.executors.contains(id))
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.worker.is_sealed()
            || self.pending.api_providers.contains(id)
            || self.publication.holds(|run| run.api_providers.contains(id))
    }

    pub fn references_chat(&self, id: &str) -> bool {
        self.worker.is_sealed()
            || self.pending.chats.contains(id)
            || self.publication.holds(|run| run.chats.contains(id))
    }

    pub async fn recorded<T: Receipted + Send + 'static>(
        &self,
        receipt: Receipt,
    ) -> WorkflowResult<Option<T>> {
        self.read(move |db| receipts::recorded(db, &receipt)).await
    }

    pub async fn bundle(&self, digest: String) -> WorkflowResult<Option<StoredBundle>> {
        self.read(move |db| definitions::bundle(db, &digest)).await
    }

    pub async fn definitions(
        &self,
        cursor: Option<Cursor>,
    ) -> WorkflowResult<Page<DefinitionSummary>> {
        self.read(move |db| definitions::definitions(db, cursor))
            .await
    }

    pub async fn revisions(
        &self,
        definition_id: String,
        cursor: Option<Cursor>,
    ) -> WorkflowResult<Page<PublishedRevision>> {
        self.read(move |db| definitions::revisions(db, &definition_id, cursor))
            .await
    }

    pub async fn published_revision(
        &self,
        definition_id: String,
        revision: u32,
    ) -> WorkflowResult<Option<PublishedRevision>> {
        self.read(move |db| {
            Ok(definitions::revision(db, &definition_id, revision)?.map(|(found, _)| found))
        })
        .await
    }

    pub async fn retain_definition_head(
        &self,
        definition_id: String,
        revision: u32,
    ) -> WorkflowResult<ReferenceLease> {
        let lease = self.definition_heads.retain(&definition_id)?;
        self.read(move |db| definitions::retain_head(db, &definition_id, revision))
            .await?;
        Ok(lease)
    }

    pub async fn publish(&self, request: PublishRequest) -> WorkflowResult<PublishedRevision> {
        let lease = self.definition_heads.begin_write(&request.definition_id)?;
        self.write_retaining(Class::Normal, vec![lease], move |db, changes, now| {
            changes.mark_sidebar_details_unchanged();
            definitions::publish(db, &request, now)
        })
        .await
    }

    pub async fn delete_definition(
        &self,
        request: DeleteDefinitionRequest,
    ) -> WorkflowResult<DeletedDefinition> {
        let lease = self.definition_heads.begin_write(&request.definition_id)?;
        self.write_retaining(Class::Normal, vec![lease], move |db, changes, now| {
            changes.mark_sidebar_details_unchanged();
            definitions::delete_definition(db, &request, now)
        })
        .await
    }

    pub async fn start_run(
        &self,
        request: StartRunRequest,
    ) -> WorkflowResult<Acknowledged<StartedRun>> {
        let leases = self.retain_run_targets(&request)?;
        self.write_retaining(
            Class::Normal,
            leases,
            acknowledged(
                |started: &StartedRun| started.run_id.clone(),
                move |db, changes, now| runs::start_run(db, changes, &request, now),
            ),
        )
        .await
    }

    pub async fn recorded_triggered_start(
        &self,
        receipt: Receipt,
        definition_id: String,
        revision: u32,
        origin: WorkflowRunOrigin,
    ) -> WorkflowResult<Option<StartedRun>> {
        self.read(move |db| {
            triggered_starts::recorded_start(db, &receipt, &definition_id, revision, origin)
        })
        .await
    }

    pub async fn close_triggered_start(
        &self,
        receipt: Receipt,
        definition_id: String,
        revision: u32,
        origin: WorkflowRunOrigin,
    ) -> WorkflowResult<Option<StartedRun>> {
        self.write(Class::Normal, move |db, changes, _| {
            changes.mark_sidebar_details_unchanged();
            triggered_starts::close_start(db, &receipt, &definition_id, revision, origin)
        })
        .await
    }

    pub async fn start_triggered_run(
        &self,
        request: StartRunRequest,
        origin: WorkflowRunOrigin,
        signal: &CancellationToken,
    ) -> WorkflowResult<Acknowledged<StartedRun>> {
        if let super::records::RunSource::Published {
            definition_id,
            revision,
        } = &request.source
            && let Some(result) = self
                .recorded_triggered_start(
                    request.receipt.clone(),
                    definition_id.clone(),
                    *revision,
                    origin.clone(),
                )
                .await?
        {
            let run = self.run_summary(result.run_id.clone()).await?;
            return Ok(Acknowledged { result, run });
        }
        let leases = self.retain_run_targets(&request)?;
        let signal = signal.clone();
        self.write_retaining(
            Class::Normal,
            leases,
            acknowledged(
                |started: &StartedRun| started.run_id.clone(),
                move |db, changes, now| {
                    triggered_starts::start(db, changes, &request, origin, signal, now)
                },
            ),
        )
        .await
    }

    fn retain_run_targets(&self, request: &StartRunRequest) -> WorkflowResult<Vec<ReferenceLease>> {
        let targets = &request.snapshot.targets;
        self.retain(Retained {
            executors: targets
                .executors
                .iter()
                .chain([&request.snapshot.target.executor_id])
                .cloned()
                .collect(),
            api_providers: targets.api_providers.iter().cloned().collect(),
            chats: Vec::new(),
        })
    }

    pub async fn run_summary(&self, run_id: String) -> WorkflowResult<RunSummary> {
        self.read(move |db| runs::run_summary(db, &run_id)).await
    }

    pub async fn has_outstanding_pr_turn(&self, run_id: String) -> WorkflowResult<bool> {
        self.read(move |db| pr_reviews::outstanding(db, &run_id))
            .await
    }

    pub async fn blocks_pr_trigger_claim(&self, run_id: String) -> WorkflowResult<bool> {
        self.read(move |db| pr_reviews::blocks_trigger_claim(db, &run_id))
            .await
    }

    pub async fn fail_pr_review_turn(
        &self,
        attempt: AttemptRef,
        failure: pr_reviews::PrReviewFailure,
    ) -> WorkflowResult<()> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            pr_reviews::fail_turn(db, &attempt, failure, now)?;
            changes.mark_run(&attempt.run_id);
            Ok(())
        })
        .await
    }

    pub async fn run(&self, run_id: String) -> WorkflowResult<Option<RunDetail>> {
        self.read(move |db| runs::run_detail(db, &run_id)).await
    }

    pub async fn due_timers(
        &self,
        through_ms: i64,
        after: Option<PendingTimer>,
    ) -> WorkflowResult<TimerPage> {
        self.read(move |db| timers::due(db, through_ms, after.as_ref()))
            .await
    }

    pub async fn next_timer_due(&self) -> WorkflowResult<Option<i64>> {
        self.read(timers::next_due).await
    }

    pub async fn fire_timer(
        &self,
        run_id: String,
        operation_id: String,
        expected_due_at_ms: i64,
        now_ms: i64,
    ) -> WorkflowResult<TimerFireOutcome> {
        self.write(Class::Lifecycle, move |db, changes, _| {
            let outcome = timers::fire(db, &run_id, &operation_id, expected_due_at_ms, now_ms)?;
            changes.mark_run(&run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn runs(
        &self,
        filter: RunFilter,
        cursor: Option<Cursor>,
    ) -> WorkflowResult<Page<RunSummary>> {
        self.runs_by_origin(filter, None, cursor).await
    }

    pub async fn runs_by_origin(
        &self,
        filter: RunFilter,
        origin: Option<WorkflowRunOriginKind>,
        cursor: Option<Cursor>,
    ) -> WorkflowResult<Page<RunSummary>> {
        self.read(move |db| runs::runs(db, filter, origin, cursor))
            .await
    }

    pub async fn sidebar_runs(
        &self,
        signal: &CancellationToken,
    ) -> WorkflowResult<SidebarSnapshot> {
        let worker_signal = signal.clone();
        self.read_cancellable(signal, move |db, cache| {
            sidebar::cached_sidebar_runs(db, &worker_signal, cache)
        })
        .await
    }

    pub async fn events(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<JournalPage> {
        self.read(move |db| journal::events(db, &run_id, after))
            .await
    }

    pub async fn operations(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Page<OperationRecord>> {
        self.read(move |db| journal::operations(db, &run_id, after))
            .await
    }

    pub async fn attempts(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Page<AttemptRecord>> {
        self.read(move |db| journal::attempts(db, &run_id, after))
            .await
    }

    pub async fn run_page(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Option<RunPageRecord>> {
        self.read(move |db| journal::run_page(db, &run_id, after))
            .await
    }

    pub async fn operation(
        &self,
        run_id: String,
        operation_id: String,
    ) -> WorkflowResult<Option<LinkedOperation>> {
        self.read(move |db| journal::operation(db, &run_id, &operation_id))
            .await
    }

    pub async fn outstanding_unknown_attempts(
        &self,
        after: Option<Cursor>,
    ) -> WorkflowResult<Page<AttemptRef>> {
        self.read(move |db| journal::outstanding_unknown_attempts(db, after))
            .await
    }

    pub async fn checkpoint(
        &self,
        run_id: String,
        checkpoint_id: String,
    ) -> WorkflowResult<Option<Checkpoint>> {
        self.read(move |db| journal::checkpoint(db, &run_id, &checkpoint_id))
            .await
    }

    pub async fn checkpoint_source(
        &self,
        run_id: String,
        checkpoint_id: String,
        expected_version: u64,
    ) -> WorkflowResult<Option<CheckpointSource>> {
        self.read(move |db| {
            journal::checkpoint_source(db, &run_id, &checkpoint_id, expected_version)
        })
        .await
    }

    pub async fn commit(
        &self,
        run_id: String,
        commit: JournalCommit,
    ) -> WorkflowResult<CommitOutcome> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            let outcome = journal::commit(db, &run_id, &commit, now)?;
            changes.mark_run(&run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn claim(&self, request: ClaimRequest) -> WorkflowResult<ClaimOutcome> {
        let leases = self.retain(Retained {
            executors: vec![request.reservation.executor_id.clone()],
            api_providers: Vec::new(),
            chats: request.reservation.chat_id.iter().cloned().collect(),
        })?;
        self.write_retaining(Class::Lifecycle, leases, move |db, changes, now| {
            let outcome = journal::claim(db, changes, &request, now)?;
            changes.mark_run(&request.run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn limit_if_exhausted(
        &self,
        run_id: String,
        operation_id: String,
    ) -> WorkflowResult<BudgetProbe> {
        self.write(Class::Lifecycle, move |db, changes, _| {
            let outcome = journal::limit_if_exhausted(db, &run_id, &operation_id)?;
            changes.mark_run(&run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn confirm_link(&self, request: ConfirmLinkRequest) -> WorkflowResult<()> {
        let leases = self.retain(Retained {
            chats: vec![request.chat_id.clone()],
            ..Retained::default()
        })?;
        self.write_retaining(Class::Lifecycle, leases, move |db, changes, _| {
            journal::confirm_link(db, changes, &request)?;
            changes.mark_run(&request.run_id);
            Ok(())
        })
        .await
    }

    pub async fn claim_workspace(
        &self,
        run_id: String,
        operation_id: String,
        expected_action_id: &'static str,
    ) -> WorkflowResult<WorkspaceClaimOutcome> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            changes.mark_run(&run_id);
            journal::claim_workspace(db, run_id, operation_id, expected_action_id, now)
        })
        .await
    }

    pub async fn settle_workspace(
        &self,
        request: WorkspaceSettlementRequest,
    ) -> WorkflowResult<SettleOutcome> {
        let leases = self.retain(request.checkpoint.as_ref().map_or_else(
            Retained::default,
            |capture| Retained {
                executors: vec![capture.executor_id.clone()],
                chats: vec![capture.chat_id.clone()],
                ..Retained::default()
            },
        ))?;
        self.write_retaining(Class::Lifecycle, leases, move |db, changes, now| {
            let outcome = journal::settle_workspace(db, changes, &request, now)?;
            changes.mark_run(&request.run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn settle(&self, request: SettleRequest) -> WorkflowResult<SettleOutcome> {
        let leases = self.retain(checkpoint_chats(request.outcome.settlement()))?;
        self.write_retaining(Class::Lifecycle, leases, move |db, changes, now| {
            let outcome = journal::settle(db, changes, &request, now)?;
            changes.mark_run(&request.run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn reconcile(&self, request: ReconcileRequest) -> WorkflowResult<SettleOutcome> {
        let leases = self.retain(checkpoint_chats(Some(&request.settlement)))?;
        self.write_retaining(Class::Lifecycle, leases, move |db, changes, now| {
            let outcome = journal::reconcile(db, changes, &request, now)?;
            changes.mark_run(&request.run_id);
            Ok(outcome)
        })
        .await
    }

    pub async fn record_signal(&self, request: SignalRequest) -> WorkflowResult<SignalOutcome> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            changes.mark_sidebar_details_unchanged();
            journal::record_signal(db, &request, now)
        })
        .await
    }

    pub async fn record_signal_batch(
        &self,
        request: SignalBatchRequest,
    ) -> WorkflowResult<Vec<SignalOutcome>> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            changes.mark_sidebar_details_unchanged();
            journal::record_signal_batch(db, &request, now)
        })
        .await
    }

    pub async fn close_intake(&self, request: CloseIntakeRequest) -> WorkflowResult<IntakeClosed> {
        self.write(Class::Lifecycle, move |db, changes, now| {
            changes.mark_sidebar_details_unchanged();
            journal::close_intake(db, &request, now)
        })
        .await
    }

    async fn update_run<T: Send + 'static>(
        &self,
        run_id: String,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<Acknowledged<T>> {
        self.write(Class::Normal, acknowledged(move |_| run_id, write))
            .await
    }

    pub async fn decide(&self, request: DecideRequest) -> WorkflowResult<Acknowledged<Decided>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            journal::decide(db, &request, now)
        })
        .await
    }

    pub async fn add_item(
        &self,
        request: AddItemRequest,
    ) -> WorkflowResult<Acknowledged<SignalOutcome>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            journal::add_item(db, &request, now)
        })
        .await
    }

    pub async fn add_operation(
        &self,
        request: AddOperationRequest,
    ) -> WorkflowResult<Acknowledged<OperationAdded>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            journal::add_operation(db, &request, now)
        })
        .await
    }

    pub async fn retry(
        &self,
        request: RetryRequest,
    ) -> WorkflowResult<Acknowledged<RetryAdmitted>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            journal::retry(db, &request, now)
        })
        .await
    }

    pub async fn stop(&self, request: StopRequest) -> WorkflowResult<Acknowledged<StoppedRun>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            runs::stop(db, &request, now)
        })
        .await
    }

    pub async fn abandon(
        &self,
        request: AbandonRequest,
    ) -> WorkflowResult<Acknowledged<AbandonedRun>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            runs::abandon(db, &request, now)
        })
        .await
    }

    pub async fn archive(
        &self,
        request: ArchiveRequest,
    ) -> WorkflowResult<Acknowledged<ArchivedRun>> {
        self.update_run(request.run_id.clone(), move |db, changes, now| {
            runs::archive(db, changes, &request, now)
        })
        .await
    }

    pub async fn extend_budget(
        &self,
        request: ExtendBudgetRequest,
    ) -> WorkflowResult<Acknowledged<BudgetExtended>> {
        self.update_run(request.run_id.clone(), move |db, _, now| {
            runs::extend_budget(db, &request, now)
        })
        .await
    }

    fn retain(&self, retained: Retained) -> WorkflowResult<Vec<ReferenceLease>> {
        let mut leases = Vec::new();
        for (ids, external) in [
            (&retained.executors, &self.retain_executor_references),
            (&retained.api_providers, &self.retain_provider_references),
        ] {
            if let Some(retain) = external
                && !ids.is_empty()
            {
                leases.push(retain(ids, &[]).map_err(|error| {
                    WorkflowStoreError::new(WorkflowStoreErrorKind::Conflict, error.to_string())
                })?);
            }
        }
        for (ids, pending) in [
            (retained.executors, &self.pending.executors),
            (retained.api_providers, &self.pending.api_providers),
            (retained.chats, &self.pending.chats),
        ] {
            if !ids.is_empty() {
                leases.push(pending.retain(ids));
            }
        }
        Ok(leases)
    }

    async fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Connection) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        self.call(Class::Normal, Vec::new(), move |store, _| {
            (store.read(read), None)
        })
        .await
    }

    async fn read_cancellable<T: Send + 'static>(
        &self,
        signal: &CancellationToken,
        read: impl FnOnce(&Connection, &mut sidebar::SidebarCache) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        let permit = self
            .worker
            .reserve(Class::Normal, signal)
            .await
            .map_err(refused_error)?;
        if signal.is_cancelled() {
            return Err(WorkflowStoreError::cancelled());
        }
        let worker_signal = signal.clone();
        let reply = permit
            .submit(
                move |store| {
                    let outcome = store.read_sidebar(move |db, cache| {
                        if worker_signal.is_cancelled() {
                            return Err(cancelled());
                        }
                        let value = read(db, cache)?;
                        if worker_signal.is_cancelled() {
                            return Err(cancelled());
                        }
                        Ok(value)
                    });
                    (outcome, None::<WorkflowCommit>)
                },
                None::<()>,
            )
            .map_err(refused_error)?;
        reply.await.map_err(|_| WorkflowStoreError::unavailable())?
    }

    async fn write<T: Send + 'static>(
        &self,
        class: Class,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        self.write_retaining(class, Vec::new(), write).await
    }

    async fn write_retaining<T: Send + 'static>(
        &self,
        class: Class,
        leases: Vec<ReferenceLease>,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        self.call(class, leases, move |store, now| {
            store.write(|db, changes| write(db, changes, now))
        })
        .await
    }

    #[cfg(test)]
    pub(super) async fn trace_sidebar_scans(
        &self,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        self.call(Class::Normal, Vec::new(), |store, _| {
            (Ok(store.trace_sidebar_scans()), None)
        })
        .await
        .unwrap()
    }

    async fn call<T: Send + 'static>(
        &self,
        class: Class,
        leases: Vec<ReferenceLease>,
        job: impl FnOnce(&WorkflowStore, &str) -> (WorkflowResult<T>, Option<WorkflowCommit>)
        + Send
        + 'static,
    ) -> WorkflowResult<T> {
        let now = timestamp(self.clock.as_ref())?;
        let permit = self
            .worker
            .reserve(class, &CancellationToken::new())
            .await
            .map_err(|_| WorkflowStoreError::unavailable())?;
        #[cfg(test)]
        let started = WORKER_STARTED.try_with(std::sync::Arc::clone).ok();
        let reply = permit
            .submit(
                move |store| {
                    #[cfg(test)]
                    if let Some(started) = started {
                        started.set(std::time::Instant::now()).unwrap();
                    }
                    job(store, &now)
                },
                None::<()>,
            )
            .map_err(|_| WorkflowStoreError::unavailable())?;
        let outcome = if leases.is_empty() {
            reply.await
        } else {
            self.completions
                .spawn_local(async move {
                    let outcome = reply.await;
                    drop(leases);
                    outcome
                })
                .await
                .map_err(|_| WorkflowStoreError::unavailable())?
        };
        outcome.map_err(|_| WorkflowStoreError::unavailable())?
    }
}

fn checkpoint_chats(settlement: Option<&Settlement>) -> Retained {
    let chats = match settlement {
        Some(Settlement::Succeeded {
            checkpoint: Some(checkpoint),
            ..
        }) => vec![checkpoint.chat_id.clone()],
        _ => Vec::new(),
    };
    Retained {
        chats,
        ..Retained::default()
    }
}

fn timestamp(clock: &dyn Clock) -> WorkflowResult<String> {
    to_iso_string(clock.now_ms()).map_err(|_| {
        WorkflowStoreError::new(
            WorkflowStoreErrorKind::Invalid,
            "The controller clock is out of range.",
        )
    })
}

fn refused_error(refused: Refused) -> WorkflowStoreError {
    match refused {
        Refused::Cancelled => WorkflowStoreError::cancelled(),
        Refused::Closed => WorkflowStoreError::unavailable(),
    }
}

fn acknowledged<T>(
    run_of: impl FnOnce(&T) -> String + Send + 'static,
    write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
) -> impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<Acknowledged<T>> + Send + 'static {
    move |db, changes, now| {
        let result = write(db, changes, now)?;
        let run_id = run_of(&result);
        changes.mark_run(&run_id);
        let run = runs::run_summary(db, &run_id)?;
        Ok(Acknowledged { result, run })
    }
}
