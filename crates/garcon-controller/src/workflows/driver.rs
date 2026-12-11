mod attempt;
mod command;
#[cfg_attr(
    test,
    expect(dead_code, reason = "the live run service composes the adapter next")
)]
pub(crate) mod dispatch;
mod evaluation;
pub(crate) mod ports;
mod snapshot;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_chats::chat_id_allocator::AllocationError;
use garcon_contract::{
    chat_id::ChatId,
    workflows::{WorkflowDiagnostic, WorkflowOperationKind, WorkflowOperationStatus},
};
use garcon_execution::managed_operation::ManagedTurnKey;
use garcon_stores::workflows::{
    WorkflowJournal,
    errors::{WorkflowStoreError, WorkflowStoreErrorKind},
    records::{
        AttemptRecord, AttemptRef, AttemptStatus, Checkpoint, CloseIntakeRequest, CommitOutcome,
        JournalCommit, NewOperation, OpenedJournal, OperationRecord, RunFilter, RunSnapshot,
        RunStatus, RunTerminal,
    },
};
use garcon_workflows::Domain;
use tokio::sync::{Notify, Semaphore, SemaphorePermit};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::evaluation_worker::{EvaluationBudget, EvaluationWorker};
use attempt::{LiveAttempt, Prepared};
use evaluation::{Frontier, LiveJob, LiveReply, evaluate_live};
use snapshot::{Loaded, LoadedRun, load};

use ports::{LaunchAdmission, LaunchCheck, ManagedExecution};

pub(crate) const LIVE_EVALUATION_BUDGET: EvaluationBudget = EvaluationBudget {
    deadline: Duration::from_secs(15),
    grace: Duration::from_secs(2),
    queued: 2,
};
const DISPATCH_DRAIN_GRACE: Duration = Duration::from_secs(5);
const LOAD_ATTEMPTS: usize = 3;

pub(crate) struct DriverDeps {
    pub(crate) journal: Rc<WorkflowJournal>,
    pub(crate) managed: Rc<dyn ManagedExecution>,
    pub(crate) admission: Rc<dyn LaunchAdmission>,
    pub(crate) allocate_chat_id: Rc<dyn Fn() -> Result<ChatId, AllocationError>>,
    pub(crate) new_id: Rc<dyn Fn() -> String>,
}

struct Fence {
    holders: Cell<usize>,
    released: Notify,
}

pub(crate) struct RunFence {
    driver: Weak<WorkflowDriver>,
    run_id: String,
}

impl Drop for RunFence {
    fn drop(&mut self) {
        if let Some(driver) = self.driver.upgrade() {
            driver.release_fence(&self.run_id);
        }
    }
}

type AttemptKey = (String, String);

pub(crate) struct WorkflowDriver {
    this: Weak<WorkflowDriver>,
    deps: DriverDeps,
    worker: EvaluationWorker<LiveJob, LiveReply>,
    gate: Semaphore,
    passes: RefCell<HashMap<String, Rc<Cell<bool>>>>,
    attempts: RefCell<HashMap<AttemptKey, Rc<LiveAttempt>>>,
    fences: RefCell<HashMap<String, Rc<Fence>>>,
    sealed: Cell<bool>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    logger: ScopedLogger,
}

enum PassEnd {
    Done,
    Again,
}

struct RunContext {
    run_id: String,
    snapshot: RunSnapshot,
    version: u64,
    attempts: Vec<AttemptRecord>,
}

impl WorkflowDriver {
    pub(crate) fn new(deps: DriverDeps) -> Rc<Self> {
        Self::with_budget(deps, LIVE_EVALUATION_BUDGET)
    }

    fn with_budget(deps: DriverDeps, budget: EvaluationBudget) -> Rc<Self> {
        Rc::new_cyclic(|this| Self {
            this: this.clone(),
            deps,
            worker: EvaluationWorker::new(
                "workflow-live",
                "Workflow live evaluation",
                budget,
                evaluate_live,
            ),
            gate: Semaphore::new(budget.queued),
            passes: RefCell::default(),
            attempts: RefCell::default(),
            fences: RefCell::default(),
            sealed: Cell::new(false),
            tasks: TaskTracker::new(),
            cancel: CancellationToken::new(),
            logger: create_logger("workflows:driver"),
        })
    }

    pub(crate) fn wake(&self, run_id: &str) {
        if self.sealed.get() {
            return;
        }
        if let Some(dirty) = self.passes.borrow().get(run_id) {
            dirty.set(true);
            return;
        }
        let Some(driver) = self.this.upgrade() else {
            return;
        };
        let dirty = Rc::new(Cell::new(false));
        self.passes
            .borrow_mut()
            .insert(run_id.to_owned(), dirty.clone());
        let run_id = run_id.to_owned();
        self.tasks.spawn_local(async move {
            loop {
                dirty.set(false);
                let end = driver.pass(&run_id).await;
                if driver.cancel.is_cancelled()
                    || (matches!(end, PassEnd::Done) && !dirty.get())
                {
                    break;
                }
            }
            driver.passes.borrow_mut().remove(&run_id);
        });
    }

    pub(crate) fn fence(&self, run_id: &str) -> RunFence {
        let fence = self
            .fences
            .borrow_mut()
            .entry(run_id.to_owned())
            .or_insert_with(|| {
                Rc::new(Fence {
                    holders: Cell::new(0),
                    released: Notify::new(),
                })
            })
            .clone();
        fence.holders.set(fence.holders.get() + 1);
        RunFence {
            driver: self.this.clone(),
            run_id: run_id.to_owned(),
        }
    }

    fn release_fence(&self, run_id: &str) {
        let mut fences = self.fences.borrow_mut();
        let Some(fence) = fences.get(run_id).cloned() else {
            return;
        };
        fence.holders.set(fence.holders.get().saturating_sub(1));
        if fence.holders.get() == 0 {
            fences.remove(run_id);
            drop(fences);
            fence.released.notify_waiters();
        }
    }

    async fn wait_unfenced(&self, run_id: &str) -> bool {
        loop {
            let Some(fence) = self.fences.borrow().get(run_id).cloned() else {
                return true;
            };
            let released = fence.released.notified();
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return false,
                () = released => {}
            }
        }
    }

    pub(crate) async fn cancel_claimed(&self, claimed: Vec<AttemptRef>) {
        for attempt in claimed {
            let live = self
                .attempts
                .borrow()
                .get(&(attempt.run_id.clone(), attempt.operation_id.clone()))
                .cloned();
            let turn = match live {
                Some(live) if live.is(attempt.number) => {
                    live.cancel();
                    live.dispatched_turn()
                }
                _ => reserved_turn(&attempt),
            };
            if let Some(turn) = turn {
                self.stop_turn(&turn).await;
            }
        }
    }

    pub(crate) async fn recover(&self, opened: &OpenedJournal) {
        if !opened.recovered.is_empty() {
            self.logger.info(&format!(
                "{} workflow attempts were claimed before restart and are now unknown",
                opened.recovered.len()
            ));
        }
        let mut cursor = None;
        loop {
            match self
                .deps
                .journal
                .runs(RunFilter::Unarchived, cursor)
                .await
            {
                Ok(page) => {
                    for run in page.items {
                        if run.status == RunStatus::Active {
                            self.wake(&run.id);
                        }
                    }
                    match page.next_cursor {
                        Some(next) => cursor = Some(next),
                        None => return,
                    }
                }
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow recovery could not list runs: {}",
                        error.message
                    ));
                    return;
                }
            }
        }
    }

    pub(crate) fn seal(&self) {
        self.sealed.set(true);
    }

    pub(crate) async fn drain(&self) {
        self.seal();
        self.cancel.cancel();
        self.tasks.close();
        self.tasks.wait().await;
        self.worker.close_and_join().await;
    }

    async fn admit_evaluation(&self) -> Option<SemaphorePermit<'_>> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            permit = self.gate.acquire() => permit.ok(),
        }
    }

    async fn load_stable(&self, run_id: &str) -> Option<LoadedRun> {
        for _ in 0..LOAD_ATTEMPTS {
            match load(&self.deps.journal, run_id).await {
                Ok(Loaded::Ready(run)) => return Some(*run),
                Ok(Loaded::Inactive) => return None,
                Ok(Loaded::Moved) => {}
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} could not be read: {}",
                        error.message
                    ));
                    return None;
                }
            }
        }
        self.logger.warn(&format!(
            "Workflow run {run_id} kept changing while it was read; waiting for the next wake"
        ));
        None
    }

    async fn pass(&self, run_id: &str) -> PassEnd {
        if self.sealed.get() {
            return PassEnd::Done;
        }
        let Some(permit) = self.admit_evaluation().await else {
            return PassEnd::Done;
        };
        let Some(loaded) = self.load_stable(run_id).await else {
            return PassEnd::Done;
        };
        let LoadedRun {
            detail,
            bundle,
            operations,
            events,
            attempts,
        } = loaded;
        let version = detail.summary.journal_version;
        let pending: Vec<OperationRecord> = operations
            .iter()
            .filter(|operation| {
                operation.status == WorkflowOperationStatus::Pending
                    && operation.kind != WorkflowOperationKind::UserDecision
            })
            .cloned()
            .collect();
        let attempt_counts: HashMap<String, u32> = operations
            .iter()
            .map(|operation| (operation.id.clone(), operation.attempts))
            .collect();
        let job = LiveJob {
            domain: live_domain(run_id, &detail.snapshot),
            evaluator_version: detail.snapshot.evaluator_version.clone(),
            version,
            bundle_digest: detail.summary.bundle_digest.clone(),
            pinned_digest: detail.snapshot.bundle_digest.clone(),
            bundle,
            inputs: detail.snapshot.inputs.clone(),
            operations,
            events,
        };
        let reply = self.worker.run(job, &self.cancel).await;
        drop(permit);
        let mut frontier = match reply {
            Ok(LiveReply::Frontier(frontier)) => frontier,
            Ok(LiveReply::Blocked(diagnostic)) => {
                return self.block(run_id, version, diagnostic).await;
            }
            Ok(LiveReply::Interrupted) => {
                self.logger.warn(&format!(
                    "Workflow run {run_id} evaluation was interrupted; waiting for the next wake"
                ));
                return PassEnd::Done;
            }
            Err(error) => {
                if !self.cancel.is_cancelled() {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} could not be evaluated: {error}"
                    ));
                }
                return PassEnd::Done;
            }
        };
        let mut version = version;
        let mut admitted = Vec::new();
        if let Some(commit) = frontier.commit.take() {
            let proposed = commit.operations.clone();
            match self.deps.journal.commit(run_id.to_owned(), commit).await {
                Ok(CommitOutcome::Committed {
                    version: committed,
                    admitted: ids,
                }) => {
                    version = committed;
                    let ids: HashSet<String> = ids.into_iter().collect();
                    admitted = proposed
                        .into_iter()
                        .filter(|operation| ids.contains(&operation.id))
                        .collect();
                }
                Ok(CommitOutcome::Mismatch { operation_id, .. }) => {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} is blocked: {operation_id} no longer matches its recorded call"
                    ));
                    return PassEnd::Done;
                }
                Err(error) => return self.store_failure(run_id, &error),
            }
        }
        if self
            .close_intakes(run_id, &frontier, &attempt_counts)
            .await
        {
            return PassEnd::Again;
        }
        if self.sealed.get() {
            return PassEnd::Done;
        }
        let run = Rc::new(RunContext {
            run_id: run_id.to_owned(),
            snapshot: detail.snapshot,
            version,
            attempts,
        });
        let candidates = pending
            .into_iter()
            .map(Candidate::from_record)
            .chain(admitted.into_iter().filter_map(Candidate::from_admitted))
            .filter(|candidate| {
                !self
                    .attempts
                    .borrow()
                    .contains_key(&(run.run_id.clone(), candidate.operation_id.clone()))
            })
            .collect();
        self.admit(run, candidates, &frontier.signals).await
    }

    async fn close_intakes(
        &self,
        run_id: &str,
        frontier: &Frontier,
        attempt_counts: &HashMap<String, u32>,
    ) -> bool {
        let mut closed = false;
        for producer in &frontier.closable {
            let (Some(attempt), Some(signal)) = (
                attempt_counts.get(producer).copied(),
                frontier.signals.get(producer).cloned(),
            ) else {
                continue;
            };
            match self
                .deps
                .journal
                .close_intake(CloseIntakeRequest {
                    run_id: run_id.to_owned(),
                    producer_operation_id: producer.clone(),
                    attempt,
                    signal_id: signal,
                })
                .await
            {
                Ok(_) => closed = true,
                Err(error) => self.logger.warn(&format!(
                    "Workflow run {run_id} could not close the intake of {producer}: {}",
                    error.message
                )),
            }
        }
        closed
    }

    async fn admit(
        &self,
        run: Rc<RunContext>,
        candidates: Vec<Candidate>,
        signals: &BTreeMap<String, String>,
    ) -> PassEnd {
        let mut prepared = Vec::new();
        for candidate in candidates {
            match self.prepare(&run, candidate, signals).await {
                Ok(Some(ready)) => prepared.push(ready),
                Ok(None) => return PassEnd::Done,
                Err(diagnostic) => return self.block(&run.run_id, run.version, diagnostic).await,
            }
        }
        if self.sealed.get() {
            return PassEnd::Done;
        }
        for ready in prepared {
            self.spawn_attempt(run.clone(), ready);
        }
        PassEnd::Done
    }

    async fn prepare(
        &self,
        run: &RunContext,
        candidate: Candidate,
        signals: &BTreeMap<String, String>,
    ) -> Result<Option<Prepared>, WorkflowDiagnostic> {
        let action = run
            .snapshot
            .program
            .actions
            .iter()
            .find(|action| action.id == candidate.action_id)
            .cloned()
            .ok_or_else(|| blocked("A recorded operation names an undeclared action."))?;
        let source = match &candidate.fork_source {
            None if candidate.kind == WorkflowOperationKind::Fork => {
                return Err(blocked("A fork operation has no checkpoint source."));
            }
            None => None,
            Some(reference) => {
                let checkpoint = match self
                    .deps
                    .journal
                    .checkpoint(run.run_id.clone(), reference.clone())
                    .await
                {
                    Ok(checkpoint) => checkpoint,
                    Err(error) => {
                        self.logger.warn(&format!(
                            "Workflow run {} could not read a fork checkpoint: {}",
                            run.run_id, error.message
                        ));
                        return Ok(None);
                    }
                };
                Some(confirmed_source(run, checkpoint)?)
            }
        };
        let launch = self
            .deps
            .admission
            .recheck(&LaunchCheck {
                run_id: &run.run_id,
                snapshot: &run.snapshot,
                action: &action,
                fork_source: source.as_ref().map(|checkpoint| &checkpoint.capture),
            })
            .map_err(|error| refused(&error.message))?;
        if let Some(source) = &source
            && source.capture.executor_id != launch.executor_id
        {
            return Err(blocked(
                "A point fork must run on the executor that produced its checkpoint.",
            ));
        }
        Ok(Some(Prepared {
            signal: signals.get(&candidate.operation_id).cloned(),
            operation_id: candidate.operation_id,
            kind: candidate.kind,
            data: candidate.data,
            action,
            source: source.map(|checkpoint| checkpoint.capture),
            launch,
        }))
    }

    async fn block(&self, run_id: &str, version: u64, diagnostic: WorkflowDiagnostic) -> PassEnd {
        let commit = JournalCommit {
            expected_version: version,
            operations: Vec::new(),
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: Some(RunTerminal::Blocked { diagnostic }),
        };
        match self.deps.journal.commit(run_id.to_owned(), commit).await {
            Ok(_) => PassEnd::Done,
            Err(error) => self.store_failure(run_id, &error),
        }
    }

    fn store_failure(&self, run_id: &str, error: &WorkflowStoreError) -> PassEnd {
        if error.kind == WorkflowStoreErrorKind::StaleVersion {
            return PassEnd::Again;
        }
        self.logger.warn(&format!(
            "Workflow run {run_id} could not be advanced: {}",
            error.message
        ));
        PassEnd::Done
    }

    async fn stop_turn(&self, turn: &ManagedTurnKey) {
        if let Err(error) = self.deps.managed.stop(turn).await {
            self.logger.warn(&format!(
                "Stopping workflow turn {} in chat {} failed: {error}",
                turn.turn_id, turn.chat_id
            ));
        }
    }
}

struct Candidate {
    operation_id: String,
    action_id: String,
    kind: WorkflowOperationKind,
    data: garcon_contract::workflows::WorkflowData,
    fork_source: Option<String>,
}

impl Candidate {
    fn from_record(record: OperationRecord) -> Self {
        Self {
            operation_id: record.id,
            action_id: record.action_id,
            kind: record.kind,
            data: record.data,
            fork_source: record.fork_source,
        }
    }

    fn from_admitted(operation: NewOperation) -> Option<Self> {
        (operation.kind != WorkflowOperationKind::UserDecision).then(|| Self {
            operation_id: operation.id,
            action_id: operation.action_id,
            kind: operation.kind,
            data: operation.data,
            fork_source: operation.fork_source,
        })
    }
}

fn live_domain(run_id: &str, snapshot: &RunSnapshot) -> Domain {
    Domain::Live {
        run_id: run_id.to_owned(),
        launch_digest: snapshot.consent.preview_digest.clone(),
    }
}

fn confirmed_source(
    run: &RunContext,
    checkpoint: Option<Checkpoint>,
) -> Result<Checkpoint, WorkflowDiagnostic> {
    let checkpoint =
        checkpoint.ok_or_else(|| blocked("The fork checkpoint is not recorded in this run."))?;
    let capture = &checkpoint.capture;
    let confirmed = checkpoint.run_id == run.run_id
        && run.attempts.iter().any(|attempt| {
            attempt.operation_id == checkpoint.operation_id
                && attempt.number == checkpoint.attempt
                && attempt.status == AttemptStatus::Succeeded
                && attempt.chat_confirmed
                && attempt.reservation.executor_id == capture.executor_id
                && attempt.reservation.chat_id.as_deref() == Some(capture.chat_id.as_str())
                && attempt.reservation.turn_id == capture.source_turn_id
        });
    if !confirmed {
        return Err(blocked(
            "The fork checkpoint is not linked to a confirmed successful turn of this run.",
        ));
    }
    Ok(checkpoint)
}

fn reserved_turn(attempt: &AttemptRef) -> Option<ManagedTurnKey> {
    let chat_id = ChatId::parse_str(attempt.reservation.chat_id.as_deref()?).ok()?;
    Some(ManagedTurnKey {
        chat_id,
        turn_id: attempt.reservation.turn_id.clone(),
    })
}

fn blocked(message: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: garcon_contract::workflows::WorkflowSeverity::Error,
        code: "workflow-run-blocked".into(),
        message: message.into(),
        source: None,
    }
}

fn refused(message: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: garcon_contract::workflows::WorkflowSeverity::Error,
        code: "workflow-admission-refused".into(),
        message: message.into(),
        source: None,
    }
}

#[cfg(test)]
mod tests;
