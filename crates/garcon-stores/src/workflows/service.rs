use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    error::Error,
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
    errors::{FaultResult, WorkflowResult, WorkflowStoreError, WorkflowStoreErrorKind},
    journal, receipts,
    records::{
        AbandonRequest, AbandonedRun, Acknowledged, AddItemRequest, AddOperationRequest,
        ArchiveRequest, ArchivedRun, AttemptRecord, AttemptRef, BudgetExtended, BudgetProbe,
        Checkpoint, CheckpointSource, ClaimOutcome, ClaimRequest, CloseIntakeRequest,
        CommitOutcome, ConfirmLinkRequest, Cursor, DecideRequest, Decided, DefinitionSummary,
        DeleteDefinitionRequest, DeletedDefinition, ExtendBudgetRequest, IntakeClosed,
        JournalCommit, JournalPage, LinkedOperation, OpenedJournal, OperationAdded,
        OperationRecord, Page, PendingTimer, PublishRequest, PublishedRevision, Receipt, Receipted,
        ReconcileRequest, RenameRunRequest, RetryAdmitted, RetryRequest, RunDetail, RunFilter,
        RunPageRecord, RunReferences, RunSummary, SettleOutcome, SettleRequest, Settlement,
        SidebarSnapshot, SignalBatchRequest, SignalOutcome, SignalRequest, StartRunRequest,
        StartedRun, StopRequest, StoppedRun, StoredBundle, TimerFireOutcome, TimerPage,
        WorkspaceClaimOutcome, WorkspaceSettlementRequest,
    },
    runs, sidebar,
    store::{Changes, WorkflowCommit, WorkflowStore, WorkflowStoreOptions},
    timers, triggered_starts,
};

const NORMAL_CAPACITY: usize = 32;
const LIFECYCLE_CAPACITY: usize = 16;

mod deletion;
#[cfg(test)]
mod tests;
mod turns;

pub struct WorkflowJournalOptions {
    pub clock: Rc<dyn Clock>,
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
    pub store: WorkflowStoreOptions,
}

type CommitCallback = Rc<dyn Fn(u64, Option<&RunSummary>)>;

#[derive(Default)]
struct Subscribers {
    next_id: u64,
    entries: Vec<(u64, CommitCallback)>,
}

impl Subscribers {
    fn insert(&mut self, callback: CommitCallback) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push((id, callback));
        id
    }

    fn remove(&mut self, id: u64) {
        self.entries.retain(|(entry, _)| *entry != id);
    }

    fn snapshot(&self) -> Vec<CommitCallback> {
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
            subscriber(revision, commit.summary.as_ref());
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

fn retention_conflict(error: Box<dyn Error>) -> WorkflowStoreError {
    WorkflowStoreError::new(WorkflowStoreErrorKind::Conflict, error.to_string())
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

pub struct DefinitionRetirement<'a> {
    journal: &'a WorkflowJournal,
    definition_id: String,
    lease: ReferenceLease,
}

impl DefinitionRetirement<'_> {
    pub async fn commit(
        self,
        receipt: Receipt,
        expected_head: u32,
    ) -> WorkflowResult<DeletedDefinition> {
        let request = DeleteDefinitionRequest {
            receipt,
            definition_id: self.definition_id,
            expected_head,
        };
        self.journal
            .write_retaining(Class::Normal, vec![self.lease], move |db, changes, now| {
                changes.mark_sidebar_details_unchanged();
                definitions::delete_definition(db, &request, now)
            })
            .await
    }
}

pub(super) const PENDING_REPORTS: &str = "SELECT id FROM (
    SELECT id, sequence FROM workflow_runs WHERE origin_kind='chat' AND report_claimed=0
    AND status IN ('completed','failed','stopped','abandoned')
    UNION ALL
    SELECT id, sequence FROM workflow_runs WHERE origin_kind='chat' AND report_claimed=0
    AND status IN ('active','blocked') AND (status='blocked' OR (
        coalesce(json_extract(summary_json,'$.pendingDispatch'),0)=0
        AND json_extract(summary_json,'$.attention.running')=0
        AND (json_extract(summary_json,'$.attention.failed')>0
          OR json_extract(summary_json,'$.attention.unknown')>0
          OR json_extract(summary_json,'$.attention.budgetLimited')>0)))
    ) ORDER BY sequence";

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
        self.subscribe_commit(Rc::new(move |revision, _| callback(revision)))
    }

    pub fn subscribe_run_summary(&self, callback: Rc<dyn Fn(&RunSummary)>) -> RevisionSubscription {
        self.subscribe_commit(Rc::new(move |_, summary| {
            if let Some(summary) = summary {
                callback(summary);
            }
        }))
    }

    fn subscribe_commit(&self, callback: CommitCallback) -> RevisionSubscription {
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

    pub async fn missing_definitions(
        &self,
        definition_ids: Vec<String>,
    ) -> WorkflowResult<Vec<String>> {
        self.read(move |db| definitions::missing(db, &definition_ids))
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

    pub async fn retain_pinned_revision(
        &self,
        definition_id: String,
        revision: u32,
    ) -> WorkflowResult<ReferenceLease> {
        let lease = self.definition_heads.retain(&definition_id)?;
        self.read(
            move |db| match definitions::revision(db, &definition_id, revision)? {
                Some((_, false)) => Ok(()),
                _ => Err(super::errors::conflict(
                    "This workflow was deleted or its pinned revision no longer exists.",
                )),
            },
        )
        .await?;
        Ok(lease)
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
        self.begin_definition_retirement(request.definition_id)?
            .commit(request.receipt, request.expected_head)
            .await
    }

    pub async fn start_run(
        &self,
        request: StartRunRequest,
    ) -> WorkflowResult<Acknowledged<StartedRun>> {
        let leases = self.retain_run_targets(&request)?;
        self.start(request, None, leases).await
    }

    async fn start(
        &self,
        request: StartRunRequest,
        trigger: Option<(WorkflowRunOrigin, CancellationToken)>,
        leases: Vec<ReferenceLease>,
    ) -> WorkflowResult<Acknowledged<StartedRun>> {
        self.call(Class::Normal, leases, move |store, now| {
            let prior = store.read(|db| match (&trigger, &request.source) {
                (
                    Some((origin, _)),
                    super::records::RunSource::Published {
                        definition_id,
                        revision,
                    },
                ) => triggered_starts::recorded_start(
                    db,
                    &request.receipt,
                    definition_id,
                    *revision,
                    origin.clone(),
                ),
                (None, _) => receipts::recorded(db, &request.receipt),
                _ => Ok(None),
            });
            match prior {
                Err(error) => (Err(error), None),
                Ok(Some(result)) => (
                    store.read(|db| {
                        let run = indexed_summary(db, &result.run_id)?;
                        Ok(Acknowledged { run, result })
                    }),
                    None,
                ),
                Ok(None) => store.write_run(&request.run_id, true, |db, changes| {
                    let result = match trigger {
                        Some((origin, signal)) => {
                            triggered_starts::start(db, changes, &request, origin, signal, now)?
                        }
                        None => runs::start_run(db, changes, &request, now)?,
                    };
                    changes.mark_run(&result.run_id);
                    Ok(Acknowledged {
                        run: runs::run_summary(db, &result.run_id)?,
                        result,
                    })
                }),
            }
        })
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
        self.start(request, Some((origin, signal.clone())), leases)
            .await
    }

    fn retain_run_targets(&self, request: &StartRunRequest) -> WorkflowResult<Vec<ReferenceLease>> {
        let targets = &request.snapshot.targets;
        self.retain(Retained {
            executors: request
                .snapshot
                .executor_targets()
                .chain(targets.selections.iter().map(|s| s.executor_id()))
                .cloned()
                .collect(),
            api_providers: targets
                .api_providers
                .iter()
                .chain(targets.selections.iter().filter_map(|s| s.provider_id()))
                .cloned()
                .collect(),
            chats: Vec::new(),
        })
    }

    pub async fn run_summary(&self, run_id: String) -> WorkflowResult<RunSummary> {
        self.read(move |db| indexed_summary(db, &run_id)).await
    }

    pub async fn pending_reports(&self) -> WorkflowResult<Vec<String>> {
        self.read(|db| {
            let mut query = db.prepare_cached(PENDING_REPORTS)?;
            Ok(query
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn pending_report(&self, id: String) -> WorkflowResult<Option<RunDetail>> {
        let run_id = id.clone();
        let detail = self
            .read_run(id.clone(), move |db| {
                let pending: bool = db.query_row(
                    "SELECT origin_kind='chat' AND report_claimed=0
                 FROM execution_state WHERE id=?",
                    [&run_id],
                    |row| row.get(0),
                )?;
                if !pending {
                    return Ok(None);
                }
                Ok(runs::run_detail(db, &run_id)?.filter(|run| {
                    run.summary.status != super::records::RunStatus::Active || run.summary.stalled()
                }))
            })
            .await?;
        if detail.is_none() {
            self.write_run(id.clone(), Class::Normal, Vec::new(), move |db, _, _| {
                db.execute(
                    "UPDATE execution_state SET report_claimed=report_claimed WHERE id=?",
                    [&id],
                )?;
                Ok(())
            })
            .await?;
        }
        Ok(detail)
    }

    pub async fn claim_stall(
        &self,
        id: String,
        version: u64,
        claimed: bool,
    ) -> WorkflowResult<bool> {
        self.write_run(id.clone(), Class::Normal, Vec::new(), move |db, _, _| {
            let summary = runs::run_summary(db, &id)?;
            if claimed && (!summary.stalled() || summary.journal_version != version) {
                return Ok(false);
            }
            Ok(db.execute(
                "UPDATE execution_state SET report_claimed=?1 WHERE id=?2 AND origin_kind='chat'
                 AND report_claimed<>?1 AND status='active'",
                rusqlite::params![claimed, id],
            )? == 1)
        })
        .await
    }

    pub async fn check_chat_retry(&self, id: String, step: String) -> WorkflowResult<()> {
        self.read_run(id.clone(), move |db| {
            journal::check_chat_retry(db, &id, &step)
        })
        .await
    }

    pub async fn attention_steps(
        &self,
        id: String,
    ) -> WorkflowResult<Vec<garcon_contract::script::WorkflowStep>> {
        self.read_run(id.clone(), move |db| journal::attention_steps(db, &id))
            .await
    }

    pub async fn set_report_claimed(&self, id: String, claimed: bool) -> WorkflowResult<bool> {
        self.write_run(id.clone(), Class::Normal, Vec::new(), move |db, _, _| {
            Ok(db.execute(
                "UPDATE execution_state SET report_claimed=?1 WHERE id=?2 AND origin_kind='chat'
                 AND report_claimed<>?1 AND status IN ('completed','failed','blocked','stopped','abandoned')",
                rusqlite::params![claimed, id],
            )? == 1)
        })
        .await
    }

    pub async fn run(&self, run_id: String) -> WorkflowResult<Option<RunDetail>> {
        self.read_optional(run_id.clone(), move |db| runs::run_detail(db, &run_id))
            .await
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
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, _| {
                let outcome = timers::fire(db, &run_id, &operation_id, expected_due_at_ms, now_ms)?;
                changes.mark_run(&run_id);
                Ok(outcome)
            },
        )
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

    pub async fn events(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<JournalPage> {
        self.read_run(run_id.clone(), move |db| {
            journal::events(db, &run_id, after)
        })
        .await
    }

    pub async fn operations(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Page<OperationRecord>> {
        self.read_run(run_id.clone(), move |db| {
            journal::operations(db, &run_id, after)
        })
        .await
    }

    pub async fn attempts(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Page<AttemptRecord>> {
        self.read_run(run_id.clone(), move |db| {
            journal::attempts(db, &run_id, after)
        })
        .await
    }

    pub async fn run_page(
        &self,
        run_id: String,
        after: Option<Cursor>,
    ) -> WorkflowResult<Option<RunPageRecord>> {
        self.read_optional(run_id.clone(), move |db| {
            journal::run_page(db, &run_id, after)
        })
        .await
    }

    pub async fn operation(
        &self,
        run_id: String,
        operation_id: String,
    ) -> WorkflowResult<Option<LinkedOperation>> {
        self.read_optional(run_id.clone(), move |db| {
            journal::operation(db, &run_id, &operation_id)
        })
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
        self.read_optional(run_id.clone(), move |db| {
            journal::checkpoint(db, &run_id, &checkpoint_id)
        })
        .await
    }

    pub async fn checkpoint_source(
        &self,
        run_id: String,
        checkpoint_id: String,
        expected_version: u64,
    ) -> WorkflowResult<Option<CheckpointSource>> {
        self.read_optional(run_id.clone(), move |db| {
            journal::checkpoint_source(db, &run_id, &checkpoint_id, expected_version)
        })
        .await
    }

    pub async fn commit(
        &self,
        run_id: String,
        commit: JournalCommit,
    ) -> WorkflowResult<CommitOutcome> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                let outcome = journal::commit(db, &run_id, &commit, now)?;
                changes.mark_run(&run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn refuse_operation(
        &self,
        run_id: String,
        operation_id: String,
        reason: String,
    ) -> WorkflowResult<()> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                journal::refuse_operation(db, changes, &run_id, &operation_id, reason, now)?;
                changes.mark_run(&run_id);
                Ok(())
            },
        )
        .await
    }

    pub async fn claim(&self, request: ClaimRequest) -> WorkflowResult<ClaimOutcome> {
        self.prepare_claim(request)
            .map_err(retention_conflict)?
            .await
    }

    pub fn prepare_claim(
        &self,
        request: ClaimRequest,
    ) -> Result<impl Future<Output = WorkflowResult<ClaimOutcome>> + '_, Box<dyn Error>> {
        let leases = self.try_retain(Retained {
            executors: vec![request.reservation.executor_id.clone()],
            api_providers: Vec::new(),
            chats: request.reservation.chat_id.iter().cloned().collect(),
        })?;
        Ok(self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, now| {
                let outcome = journal::claim(db, changes, &request, now)?;
                changes.mark_run(&request.run_id);
                Ok(outcome)
            },
        ))
    }

    pub async fn limit_if_exhausted(
        &self,
        run_id: String,
        operation_id: String,
    ) -> WorkflowResult<BudgetProbe> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, _| {
                let outcome = journal::limit_if_exhausted(db, &run_id, &operation_id)?;
                changes.mark_run(&run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn confirm_link(&self, request: ConfirmLinkRequest) -> WorkflowResult<()> {
        let leases = self.retain(Retained {
            chats: vec![request.chat_id.clone()],
            ..Retained::default()
        })?;
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, _| {
                journal::confirm_link(db, changes, &request)?;
                changes.mark_run(&request.run_id);
                Ok(())
            },
        )
        .await
    }

    pub async fn claim_workspace(
        &self,
        run_id: String,
        operation_id: String,
        expected_action_id: &'static str,
    ) -> WorkflowResult<WorkspaceClaimOutcome> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                changes.mark_run(&run_id);
                journal::claim_workspace(db, run_id, operation_id, expected_action_id, now)
            },
        )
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
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, now| {
                let outcome = journal::settle_workspace(db, changes, &request, now)?;
                changes.mark_run(&request.run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn settle(&self, request: SettleRequest) -> WorkflowResult<SettleOutcome> {
        let leases = self.retain(checkpoint_chats(request.outcome.settlement()))?;
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, now| {
                let outcome = journal::settle(db, changes, &request, now)?;
                changes.mark_run(&request.run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn reconcile(&self, request: ReconcileRequest) -> WorkflowResult<SettleOutcome> {
        let leases = self.retain(checkpoint_chats(Some(&request.settlement)))?;
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, now| {
                let outcome = journal::reconcile(db, changes, &request, now)?;
                changes.mark_run(&request.run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn record_signal(&self, request: SignalRequest) -> WorkflowResult<SignalOutcome> {
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                changes.mark_sidebar_details_unchanged();
                journal::record_signal(db, &request, now)
            },
        )
        .await
    }

    pub async fn record_signal_batch(
        &self,
        request: SignalBatchRequest,
    ) -> WorkflowResult<Vec<SignalOutcome>> {
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                changes.mark_sidebar_details_unchanged();
                journal::record_signal_batch(db, &request, now)
            },
        )
        .await
    }

    pub async fn close_intake(&self, request: CloseIntakeRequest) -> WorkflowResult<IntakeClosed> {
        self.write_run(
            request.run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                changes.mark_sidebar_details_unchanged();
                journal::close_intake(db, &request, now)
            },
        )
        .await
    }

    async fn update_run<T: Send + 'static>(
        &self,
        run_id: String,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<Acknowledged<T>> {
        self.write_run(
            run_id.clone(),
            Class::Normal,
            Vec::new(),
            acknowledged(move |_| run_id, write),
        )
        .await
    }

    pub async fn decide(&self, request: DecideRequest) -> WorkflowResult<Acknowledged<Decided>> {
        self.decide_with_signal(request, &CancellationToken::new())
            .await
    }

    pub async fn decide_with_signal(
        &self,
        request: DecideRequest,
        signal: &CancellationToken,
    ) -> WorkflowResult<Acknowledged<Decided>> {
        let leases = self.retain(Retained {
            executors: request
                .selections
                .iter()
                .map(|s| s.executor_id().clone())
                .collect(),
            api_providers: request
                .selections
                .iter()
                .filter_map(|s| s.provider_id().cloned())
                .collect(),
            chats: Vec::new(),
        })?;
        let run_id = request.run_id.clone();
        self.write_help(run_id, leases, signal, move |db, changes, now| {
            journal::decide(db, changes, &request, now)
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
        self.retry_with_signal(request, false, &CancellationToken::new())
            .await
    }

    pub async fn retry_approved_command(
        &self,
        request: RetryRequest,
    ) -> WorkflowResult<Acknowledged<RetryAdmitted>> {
        self.retry_with_signal(request, true, &CancellationToken::new())
            .await
    }

    pub async fn retry_with_signal(
        &self,
        request: RetryRequest,
        approved_command: bool,
        signal: &CancellationToken,
    ) -> WorkflowResult<Acknowledged<RetryAdmitted>> {
        self.write_help(
            request.run_id.clone(),
            Vec::new(),
            signal,
            move |db, _, now| journal::retry(db, &request, approved_command, now),
        )
        .await
    }

    async fn write_help<T: Send + 'static>(
        &self,
        run_id: String,
        leases: Vec<ReferenceLease>,
        signal: &CancellationToken,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<Acknowledged<T>> {
        let admission = signal.clone();
        let id = run_id.clone();
        let apply = acknowledged(move |_| id, write);
        self.call_with_signal(Class::Normal, leases, signal, move |store, now| {
            store.write_run(&run_id, false, |db, changes| {
                changes.require_trigger_admission(admission);
                apply(db, changes, now)
            })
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
        self.archive_branch(request, None).await
    }

    pub async fn pending_archives(&self) -> WorkflowResult<Vec<(String, Vec<String>)>> {
        self.read(|db| {
            super::store::rows(
                db,
                "SELECT json_extract(result_json,'$.pendingArchive') FROM workflow_receipts
                 WHERE json_extract(result_json,'$.pendingArchive') IS NOT NULL",
                [],
                |row| super::store::json_column(row, 0),
            )
        })
        .await
    }

    pub async fn finish_archive(&self, id: String) -> WorkflowResult<()> {
        self.write(Class::Normal, move |db, changes, _| {
            changes.mark_sidebar_details_unchanged();
            db.execute(
                "UPDATE workflow_receipts SET result_json=json_remove(result_json,'$.pendingArchive')
                 WHERE json_extract(result_json,'$.pendingArchive') IS NOT NULL
                   AND json_extract(result_json,'$.pendingArchive[0]')=?",
                [id],
            )?;
            Ok(())
        }).await
    }

    pub async fn archive_branch(
        &self,
        request: ArchiveRequest,
        children: Option<Vec<String>>,
    ) -> WorkflowResult<Acknowledged<ArchivedRun>> {
        self.update_run(request.run_id.clone(), move |db, changes, now| {
            runs::archive(db, changes, &request, children, now)
        })
        .await
    }

    pub async fn rename_run(
        &self,
        receipt: Receipt,
        run_id: String,
        name: String,
    ) -> WorkflowResult<RunSummary> {
        let request = RenameRunRequest {
            receipt,
            run_id: run_id.clone(),
            name,
        };
        self.update_run(run_id, move |db, _, _| runs::rename_run(db, &request))
            .await
            .map(|acknowledged| acknowledged.run)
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
        self.try_retain(retained).map_err(retention_conflict)
    }

    fn try_retain(&self, retained: Retained) -> Result<Vec<ReferenceLease>, Box<dyn Error>> {
        let mut leases = Vec::new();
        for (ids, external) in [
            (&retained.executors, &self.retain_executor_references),
            (&retained.api_providers, &self.retain_provider_references),
        ] {
            if let Some(retain) = external
                && !ids.is_empty()
            {
                leases.push(retain(ids, &[])?);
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

    pub fn begin_definition_retirement(
        &self,
        definition_id: String,
    ) -> WorkflowResult<DefinitionRetirement<'_>> {
        let lease = self.definition_heads.begin_write(&definition_id)?;
        Ok(DefinitionRetirement {
            journal: self,
            definition_id,
            lease,
        })
    }

    pub async fn sidebar_summaries(
        &self,
        signal: &CancellationToken,
    ) -> WorkflowResult<SidebarSnapshot> {
        let worker_signal = signal.clone();
        self.read_cancellable(signal, move |db, cache| {
            sidebar::summaries(db, &worker_signal, cache)
        })
        .await
    }

    async fn read_optional<T: Send + 'static>(
        &self,
        id: String,
        read: impl FnOnce(&Connection) -> FaultResult<Option<T>> + Send + 'static,
    ) -> WorkflowResult<Option<T>> {
        match self.read_run(id, read).await {
            Err(error) if error.kind == WorkflowStoreErrorKind::NotFound => Ok(None),
            result => result,
        }
    }

    async fn read_run<T: Send + 'static>(
        &self,
        id: String,
        read: impl FnOnce(&Connection) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        self.call(Class::Normal, Vec::new(), move |store, _| {
            (store.read_run(&id, read), None)
        })
        .await
    }

    async fn write_run<T: Send + 'static>(
        &self,
        id: String,
        class: Class,
        leases: Vec<ReferenceLease>,
        write: impl FnOnce(&Connection, &mut Changes, &str) -> FaultResult<T> + Send + 'static,
    ) -> WorkflowResult<T> {
        self.call(class, leases, move |store, now| {
            store.write_run(&id, false, |db, changes| write(db, changes, now))
        })
        .await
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
        self.cancellable_job(signal, move |store| store.read_sidebar(read))
            .await
    }

    async fn cancellable_job<T: Send + 'static>(
        &self,
        signal: &CancellationToken,
        job: impl FnOnce(&WorkflowStore) -> WorkflowResult<T> + Send + 'static,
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
                    let outcome = if worker_signal.is_cancelled() {
                        Err(WorkflowStoreError::cancelled())
                    } else {
                        job(store).and_then(|value| {
                            if worker_signal.is_cancelled() {
                                Err(WorkflowStoreError::cancelled())
                            } else {
                                Ok(value)
                            }
                        })
                    };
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

    async fn call<T: Send + 'static>(
        &self,
        class: Class,
        leases: Vec<ReferenceLease>,
        job: impl FnOnce(&WorkflowStore, &str) -> (WorkflowResult<T>, Option<WorkflowCommit>)
        + Send
        + 'static,
    ) -> WorkflowResult<T> {
        self.call_with_signal(class, leases, &CancellationToken::new(), job)
            .await
    }

    async fn call_with_signal<T: Send + 'static>(
        &self,
        class: Class,
        leases: Vec<ReferenceLease>,
        signal: &CancellationToken,
        job: impl FnOnce(&WorkflowStore, &str) -> (WorkflowResult<T>, Option<WorkflowCommit>)
        + Send
        + 'static,
    ) -> WorkflowResult<T> {
        let now = timestamp(self.clock.as_ref())?;
        let permit = self
            .worker
            .reserve(class, signal)
            .await
            .map_err(refused_error)?;
        let reply = permit
            .submit(move |store| job(store, &now), None::<()>)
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

fn indexed_summary(db: &Connection, id: &str) -> FaultResult<RunSummary> {
    use rusqlite::OptionalExtension;
    db.query_row(
        "SELECT summary_json FROM workflow_runs WHERE id=?",
        [id],
        |row| super::store::json_column(row, 0),
    )
    .optional()?
    .ok_or_else(|| super::errors::not_found("The workflow run does not exist."))
}
