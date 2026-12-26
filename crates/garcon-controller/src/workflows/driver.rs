mod attempt;
mod command;
pub(super) use command::canonical_input;
pub(crate) mod dispatch;
mod evaluation;
mod observe;
mod pass;
pub(crate) mod ports;
mod recovery;
mod resume;
pub(crate) mod rights;
mod sessions;
mod signal_scripts;
pub(crate) use sessions::SessionSlots;
mod snapshot;
mod timers;
mod turn;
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
use recovery::Deferred;

pub(crate) const LIVE_EVALUATION_BUDGET: EvaluationBudget = EvaluationBudget {
    queue_wait: Duration::from_secs(17),
    deadline: Duration::from_secs(15),
    grace: Duration::from_secs(2),
    queued: 2,
};
const DISPATCH_DRAIN_GRACE: Duration = Duration::from_secs(5);
const WORKSPACE_CONCURRENCY: usize = 4;

pub(crate) struct DriverDeps {
    pub(crate) sessions: SessionSlots,
    pub(crate) journal: Rc<WorkflowJournal>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) workspace: Rc<dyn WorkspaceWorkflowOperations>,
    pub(crate) managed: Rc<dyn ManagedExecution>,
    pub(crate) admission: Rc<dyn LaunchAdmission>,
    pub(crate) registry: Rc<garcon_chats::store::ChatRegistry>,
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

#[derive(Default, PartialEq, Eq)]
enum DriverPhase {
    #[default]
    TimersNotStarted,
    TimersStarted,
    Sealed,
}

#[derive(Default)]
struct DriverState {
    phase: DriverPhase,
    deferred: HashMap<String, Deferred>,
    probing_evaluator: bool,
    probing_executors: bool,
    evaluating: HashMap<String, CancellationToken>,
    passes: HashMap<String, Rc<Cell<bool>>>,
    attempts: HashMap<AttemptKey, Rc<LiveAttempt>>,
    workspace_calls: HashMap<AttemptKey, Weak<CancellationToken>>,
    fences: HashMap<String, Rc<Fence>>,
}

pub(crate) struct WorkflowDriver {
    this: Weak<WorkflowDriver>,
    _chat_changes: garcon_base::subscription::Subscription,
    deps: DriverDeps,
    worker: EvaluationWorker<LiveJob, LiveReply>,
    gate: Semaphore,
    state: RefCell<DriverState>,
    probe_cancelled: Arc<AtomicBool>,
    timer_changed: Notify,
    policy_changed: Notify,
    tasks: TaskTracker,
    workspace_gate: Semaphore,
    cancel: CancellationToken,
    logger: ScopedLogger,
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
            _chat_changes: deps.registry.subscribe(Rc::new({
                let driver = this.clone();
                move |event| {
                    use garcon_chats::store::RegistryEvent::*;
                    if !matches!(
                        event,
                        ChatReadUpdated(..) | ChatTagsUpdated(_) | ChatParentUpdated(_)
                    ) && let Some(driver) = driver.upgrade()
                    {
                        driver.rights_changed();
                    }
                    Ok(())
                }
            })),
            deps,
            worker: EvaluationWorker::new(
                "workflow-live",
                "Workflow live evaluation",
                budget,
                evaluate_live,
            ),
            gate: Semaphore::new(budget.queued),
            state: RefCell::default(),
            probe_cancelled: Arc::default(),
            timer_changed: Notify::new(),
            policy_changed: Notify::new(),
            tasks: TaskTracker::new(),
            workspace_gate: Semaphore::new(WORKSPACE_CONCURRENCY),
            cancel: CancellationToken::new(),
            logger: create_logger("workflows:driver"),
        })
    }

    pub(super) fn retire_evaluation(&self, id: &str) {
        self.clear_deferred(id);
        let token = self.state.borrow().evaluating.get(id).cloned();
        if let Some(token) = token {
            token.cancel();
        }
    }

    pub(super) fn allocate_run_id(&self) -> Result<ChatId, AllocationError> {
        (self.deps.allocate_chat_id)()
    }

    pub(crate) fn wake(&self, run_id: &str) {
        if self.sealed() {
            return;
        }
        if let Some(dirty) = self.state.borrow().passes.get(run_id) {
            dirty.set(true);
            return;
        }
        let Some(driver) = self.this.upgrade() else {
            return;
        };
        let dirty = Rc::new(Cell::new(false));
        self.state
            .borrow_mut()
            .passes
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
            driver.state.borrow_mut().passes.remove(&run_id);
        });
    }

    pub(crate) fn fence(&self, run_id: &str) -> RunFence {
        let fence = self
            .state
            .borrow_mut()
            .fences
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
        let mut state = self.state.borrow_mut();
        let Some(fence) = state.fences.get(run_id).cloned() else {
            return;
        };
        fence.holders.set(fence.holders.get().saturating_sub(1));
        if fence.holders.get() == 0 {
            state.fences.remove(run_id);
            drop(state);
            fence.released.notify_waiters();
            self.timer_changed.notify_one();
        }
    }

    fn is_fenced(&self, run_id: &str) -> bool {
        self.state.borrow().fences.contains_key(run_id)
    }

    async fn wait_unfenced(&self, run_id: &str) -> bool {
        loop {
            let Some(fence) = self.state.borrow().fences.get(run_id).cloned() else {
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

    fn retire_waiters(&self, run_id: &str) {
        for ((owner, _), live) in &self.state.borrow().attempts {
            if owner == run_id && live.number.get().is_none() {
                live.retired.cancel();
            }
        }
    }

    fn retire_observers(&self, run_id: &str) {
        for ((owner, _), live) in &self.state.borrow().attempts {
            if owner == run_id {
                live.retired.cancel();
            }
        }
    }

    pub(crate) async fn abandon_run(&self, run_id: &str, claimed: Vec<AttemptRef>) {
        self.cancel_run(run_id, claimed).await;
        self.retire_observers(run_id);
    }

    pub(crate) async fn cancel_run(&self, run_id: &str, claimed: Vec<AttemptRef>) {
        let active: Vec<_> = self
            .state
            .borrow()
            .attempts
            .iter()
            .filter(|((owner, _), _)| owner == run_id)
            .map(|(_, live)| live.clone())
            .collect();
        let mut turns: Vec<ManagedTurnKey> = Vec::new();
        for live in active {
            live.cancel();
            if let Some(turn) = live.dispatched_turn() {
                turns.push(turn);
            }
        }
        for attempt in &claimed {
            let live = self
                .state
                .borrow()
                .attempts
                .get(&(attempt.run_id.clone(), attempt.operation_id.clone()))
                .cloned();
            let turn = match live {
                Some(live) if live.is(attempt.number) => continue,
                _ => reserved_turn(&attempt.reservation),
            };
            if let Some(turn) = turn
                && !turns.contains(&turn)
            {
                turns.push(turn);
            }
        }
        match self
            .deps
            .journal
            .cancellation_targets(run_id.to_owned())
            .await
        {
            Ok(receipts) => {
                for receipt in receipts {
                    if receipt.delivery == garcon_contract::workflows::WorkflowDelivery::Started
                        && let Ok(chat_id) = ChatId::parse_str(&receipt.chat_id)
                    {
                        let turn = ManagedTurnKey {
                            chat_id,
                            turn_id: receipt.turn_id,
                        };
                        if !turns.contains(&turn) {
                            turns.push(turn);
                        }
                    }
                }
            }
            Err(error) => self.logger.warn(&format!(
                "Workflow run {run_id} could not load outstanding turn receipts: {}",
                error.message
            )),
        }
        join_all(turns.iter().map(|turn| self.stop_turn(turn))).await;
    }

    pub(crate) fn cancel_workspace_call(&self, run_id: &str) {
        let mut cancelled = Vec::new();
        self.state
            .borrow_mut()
            .workspace_calls
            .retain(|(owner, _), call| {
                if call.strong_count() == 0 {
                    return false;
                }
                if owner == run_id
                    && let Some(token) = call.upgrade()
                {
                    cancelled.push(token);
                }
                true
            });
        for token in cancelled {
            token.cancel();
        }
    }

    fn sealed(&self) -> bool {
        self.state.borrow().phase == DriverPhase::Sealed
    }

    pub(crate) fn seal(&self) {
        let (deferred, fences) = {
            let mut state = self.state.borrow_mut();
            state.phase = DriverPhase::Sealed;
            self.probe_cancelled.store(true, Ordering::Release);
            (
                std::mem::take(&mut state.deferred),
                state.fences.values().cloned().collect::<Vec<_>>(),
            )
        };
        drop(deferred);
        for fence in fences {
            fence.released.notify_waiters();
        }
    }

    pub(crate) async fn drain(&self) {
        self.seal();
        for live in self.state.borrow().attempts.values() {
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
            terminal: Some(RunTerminal::Failed {
                diagnostic: WorkflowDiagnostic {
                    message: bounded(&diagnostic.message),
                    ..diagnostic
                },
            }),
        };
        match self.deps.journal.commit(run_id.to_owned(), commit).await {
            Ok(_) => {
                self.retire_waiters(run_id);
                PassEnd::Done
            }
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

pub(super) fn bounded(message: &str) -> String {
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
pub(super) mod tests;
