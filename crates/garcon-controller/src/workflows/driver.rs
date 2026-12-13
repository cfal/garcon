mod attempt;
mod command;
pub(crate) mod dispatch;
mod evaluation;
mod observe;
mod pass;
pub(crate) mod ports;
mod pr_permissions;
mod recovery;
mod script_readiness;
mod signal_scripts;
mod snapshot;
mod timers;
pub(super) mod workspace;
pub(crate) use workspace::{WorkspaceWorkflowAdapter, WorkspaceWorkflowOperations};

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::future::join_all;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_chats::chat_id_allocator::AllocationError;
use garcon_contract::{
    chat_id::ChatId,
    workflows::{WorkflowDiagnostic, WorkflowSeverity},
};
use garcon_execution::managed_operation::ManagedTurnKey;
use garcon_js::Clock;
use garcon_stores::workflows::{
    WorkflowJournal,
    errors::{WorkflowStoreError, WorkflowStoreErrorKind},
    limits::MAX_REASON_BYTES,
    records::{AttemptRef, AttemptReservation, JournalCommit, RunTerminal},
};
use tokio::sync::{Notify, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::evaluation_worker::{EvaluationBudget, EvaluationWorker};
use attempt::LiveAttempt;
use evaluation::{LiveJob, LiveReply, evaluate_live};
use ports::{LaunchAdmission, ManagedExecution};

pub(crate) const LIVE_EVALUATION_BUDGET: EvaluationBudget = EvaluationBudget {
    queue_wait: Duration::from_secs(17),
    deadline: Duration::from_secs(15),
    grace: Duration::from_secs(2),
    queued: 2,
};
const DISPATCH_DRAIN_GRACE: Duration = Duration::from_secs(5);
const WORKSPACE_CONCURRENCY: usize = 4;

pub(crate) struct DriverDeps {
    pub(crate) journal: Rc<WorkflowJournal>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) workspace: Rc<dyn WorkspaceWorkflowOperations>,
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
    deferred: RefCell<HashMap<String, Deferred>>,
    probing: Cell<bool>,
    probe_cancelled: Arc<AtomicBool>,
    probing_executors: Cell<bool>,
    evaluating: RefCell<HashMap<String, CancellationToken>>,
    passes: RefCell<HashMap<String, Rc<Cell<bool>>>>,
    attempts: RefCell<HashMap<AttemptKey, Rc<LiveAttempt>>>,
    workspace_calls: RefCell<HashMap<AttemptKey, Weak<CancellationToken>>>,
    fences: RefCell<HashMap<String, Rc<Fence>>>,
    timer_changed: Notify,
    timer_started: Cell<bool>,
    sealed: Cell<bool>,
    tasks: TaskTracker,
    workspace_gate: Semaphore,
    cancel: CancellationToken,
    logger: ScopedLogger,
}

struct Deferred {
    version: u64,
    diagnostic: WorkflowDiagnostic,
    retry: Retry,
}
#[derive(PartialEq, Eq)]
enum Retry {
    Plan(std::collections::BTreeSet<String>),
    Executors(std::collections::BTreeSet<String>),
    Probe,
    Ready,
    Paused,
}
enum PassEnd {
    Deferred,
    Done,
    Again,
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
            deferred: RefCell::default(),
            probing: Cell::new(false),
            probe_cancelled: Arc::default(),
            probing_executors: Cell::new(false),
            evaluating: RefCell::default(),
            passes: RefCell::default(),
            attempts: RefCell::default(),
            workspace_calls: RefCell::default(),
            fences: RefCell::default(),
            timer_changed: Notify::new(),
            timer_started: Cell::new(false),
            sealed: Cell::new(false),
            tasks: TaskTracker::new(),
            workspace_gate: Semaphore::new(WORKSPACE_CONCURRENCY),
            cancel: CancellationToken::new(),
            logger: create_logger("workflows:driver"),
        })
    }

    pub(super) fn deferred_diagnostic(&self, id: &str, version: u64) -> Option<WorkflowDiagnostic> {
        self.deferred
            .borrow()
            .get(id)
            .filter(|d| d.version == version)
            .map(|d| d.diagnostic.clone())
    }

    pub(super) fn clear_deferred(&self, id: &str) {
        self.deferred.borrow_mut().remove(id);
    }

    fn defer(&self, id: &str, version: u64, deadline: bool) -> PassEnd {
        let repeated = self
            .deferred
            .borrow()
            .get(id)
            .is_some_and(|d| d.version == version && d.retry == Retry::Ready);
        let (retry, reason) = if deadline {
            (
                Retry::Paused,
                diagnostic(
                    "workflow-evaluation-deadline",
                    "Workflow evaluation exceeded its deadline. Automatic replay is paused.",
                ),
            )
        } else if repeated {
            (
                Retry::Paused,
                diagnostic(
                    "evaluator-unavailable",
                    "Workflow evaluation failed again after recovery. Automatic replay is paused.",
                ),
            )
        } else {
            (
                Retry::Probe,
                diagnostic(
                    "evaluator-unavailable",
                    "Workflow evaluation is unavailable. Waiting for recovery.",
                ),
            )
        };
        let needs_probe = retry == Retry::Probe;
        self.deferred.borrow_mut().insert(
            id.to_owned(),
            Deferred {
                version,
                diagnostic: reason,
                retry,
            },
        );
        if needs_probe
            && !self.probing.replace(true)
            && let Some(driver) = self.this.upgrade()
        {
            self.tasks.spawn_local(async move {
                driver.probe_until_ready().await;
            });
        }
        PassEnd::Deferred
    }

    async fn probe_evaluator(
        &self,
        probe: impl FnOnce(Arc<AtomicBool>) -> bool + Send + 'static,
    ) -> bool {
        let cancelled = self.probe_cancelled.clone();
        tokio::task::spawn_blocking(move || probe(cancelled))
            .await
            .unwrap_or(false)
    }

    async fn probe_until_ready(&self) {
        while !self.sealed.get()
            && self
                .deferred
                .borrow()
                .values()
                .any(|d| d.retry == Retry::Probe)
        {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }

            if !self.worker.wait_available(&self.cancel).await {
                break;
            }
            let pending: Vec<_> = self
                .deferred
                .borrow()
                .iter()
                .filter(|(_, d)| d.retry == Retry::Probe)
                .map(|(id, d)| (id.clone(), d.version))
                .collect();
            if pending.is_empty() {
                break;
            }
            if !self
                .probe_evaluator(garcon_eval_client::probe_with_cancel)
                .await
            {
                continue;
            }
            if !self.worker.wait_available(&self.cancel).await {
                break;
            }
            for (id, version) in pending {
                if let Some(d) = self.deferred.borrow_mut().get_mut(&id)
                    && d.version == version
                    && d.retry == Retry::Probe
                {
                    d.retry = Retry::Ready;
                    self.wake(&id);
                }
            }
        }
        self.probing.set(false);
    }

    pub(super) fn retire_evaluation(&self, id: &str) {
        self.clear_deferred(id);
        if let Some(token) = self.evaluating.borrow().get(id) {
            token.cancel();
        }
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
                    || (matches!(end, PassEnd::Done | PassEnd::Deferred) && !dirty.get())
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
            self.timer_changed.notify_one();
        }
    }

    fn is_fenced(&self, run_id: &str) -> bool {
        self.fences.borrow().contains_key(run_id)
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
        let mut turns: Vec<ManagedTurnKey> = Vec::new();
        for attempt in &claimed {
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
                _ => reserved_turn(&attempt.reservation),
            };
            if let Some(turn) = turn
                && !turns.contains(&turn)
            {
                turns.push(turn);
            }
        }
        join_all(turns.iter().map(|turn| self.stop_turn(turn))).await;
    }

    pub(crate) fn cancel_workspace_call(&self, run_id: &str) {
        self.workspace_calls
            .borrow_mut()
            .retain(|(owner, _), call| {
                let Some(call) = call.upgrade() else {
                    return false;
                };
                if owner == run_id {
                    call.cancel();
                }
                true
            });
    }

    pub(crate) fn seal(&self) {
        self.sealed.set(true);
        self.probe_cancelled.store(true, Ordering::Release);
        self.deferred.borrow_mut().clear();
        for fence in self.fences.borrow().values() {
            fence.released.notify_waiters();
        }
    }

    pub(crate) async fn drain(&self) {
        self.seal();
        for live in self.attempts.borrow().values() {
            live.close_fence();
        }
        self.cancel.cancel();
        self.tasks.close();
        self.tasks.wait().await;
        self.worker.close_and_join().await;
    }

    async fn block(&self, run_id: &str, version: u64, diagnostic: WorkflowDiagnostic) -> PassEnd {
        let commit = JournalCommit {
            expected_version: version,
            operations: Vec::new(),
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: Some(RunTerminal::Blocked {
                diagnostic: WorkflowDiagnostic {
                    message: bounded(&diagnostic.message),
                    ..diagnostic
                },
            }),
        };
        match self.deps.journal.commit(run_id.to_owned(), commit).await {
            Ok(_) => PassEnd::Done,
            Err(error) => self.store_failure(run_id, &error),
        }
    }

    async fn commit_refused(
        &self,
        run_id: &str,
        version: u64,
        error: &WorkflowStoreError,
    ) -> PassEnd {
        match error.kind {
            WorkflowStoreErrorKind::Invalid
            | WorkflowStoreErrorKind::LimitReached
            | WorkflowStoreErrorKind::NotFound
            | WorkflowStoreErrorKind::Conflict => {
                self.block(
                    run_id,
                    version,
                    diagnostic("workflow-commit-refused", &error.message),
                )
                .await
            }
            _ => self.store_failure(run_id, error),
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

fn reserved_turn(reservation: &AttemptReservation) -> Option<ManagedTurnKey> {
    let chat_id = ChatId::parse_str(reservation.chat_id.as_deref()?).ok()?;
    Some(ManagedTurnKey {
        chat_id,
        turn_id: reservation.turn_id.clone(),
    })
}

fn bounded(message: &str) -> String {
    if message.len() <= MAX_REASON_BYTES {
        return message.to_owned();
    }
    let mut end = MAX_REASON_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_owned()
}

fn diagnostic(code: &str, message: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: code.into(),
        message: bounded(message),
        source: None,
    }
}

fn blocked(message: &str) -> WorkflowDiagnostic {
    diagnostic("workflow-run-blocked", message)
}

#[cfg(test)]
mod tests;
