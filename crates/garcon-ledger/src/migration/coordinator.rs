use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    io,
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_base::log::Logger;
use tokio::{
    sync::{Notify, oneshot},
    time::Instant,
};
use tokio_util::task::TaskTracker;

use crate::{
    sqlite_operations::LedgerResult,
    store::{
        CustodyWork, LedgerKey, LegacyLedgerUpgrade, MigrationCustodyEffect, TranscriptLedgerStore,
        legacy_ledger_unavailable_for_chat,
    },
};

use super::{
    CustodyPhase, LOGGER, LedgerMigrationOptions, LedgerMigrationPorts,
    builder::BuildRequest,
    control::BuildControl,
    cutover::{CutoverInput, CutoverOutcome, cut_over},
    failure::{FailureKind, MigrationFailure},
    files::{ChatFiles, remove_database},
    prepare::{PreparedSource, prepare_source},
    progress::{MigratedChat, MigrationProgress, large_on_demand},
    recovery::{RecoveryOutcome, recover_under_custody},
    scan::{ScannedChat, ScannedKind, scan_ledger_root},
    worker::{Job, MigrationWorker, VerifiedLedger, WorkerSteps},
};

const CHECKOUT_WAIT: Duration = Duration::from_secs(10);
const CHECKOUT_POLL: Duration = Duration::from_millis(20);
const LIVE_TURN_POLL: Duration = Duration::from_millis(200);
const ADMIT_BATCH: usize = 256;
const BUSY_WALK_BATCH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ItemKind {
    Migrate,
    Recover,
}

#[derive(Debug, Clone)]
pub(super) struct Item {
    pub(super) chat_id: String,
    pub(super) kind: ItemKind,
    pub(super) urgent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Placement {
    Front,
    Back,
}

#[derive(Default)]
pub(super) struct Queue {
    items: VecDeque<Item>,
    ids: HashSet<String>,
    migrations: u64,
}

impl Queue {
    pub(super) fn insert(&mut self, mut item: Item, placement: Placement) {
        if let Some(existing) = self.take(&item.chat_id) {
            item.urgent |= existing.urgent;
        }
        let urgent_end = self.items.iter().take_while(|queued| queued.urgent).count();
        let at = match (item.urgent, placement) {
            (true, Placement::Front) => 0,
            (true, Placement::Back) | (false, Placement::Front) => urgent_end,
            (false, Placement::Back) => self.items.len(),
        };
        if item.kind == ItemKind::Migrate {
            self.migrations += 1;
        }
        self.ids.insert(item.chat_id.clone());
        self.items.insert(at, item);
    }

    pub(super) fn take(&mut self, chat_id: &str) -> Option<Item> {
        if !self.ids.contains(chat_id) {
            return None;
        }
        let index = self.items.iter().position(|item| item.chat_id == chat_id)?;
        let item = self.items.remove(index)?;
        self.forget(&item);
        Some(item)
    }

    pub(super) fn pop_front(&mut self) -> Option<Item> {
        let item = self.items.pop_front()?;
        self.forget(&item);
        Some(item)
    }

    fn forget(&mut self, item: &Item) {
        self.ids.remove(&item.chat_id);
        if item.kind == ItemKind::Migrate {
            self.migrations = self.migrations.saturating_sub(1);
        }
    }

    fn front_is_urgent(&self) -> bool {
        self.items.front().is_some_and(|item| item.urgent)
    }

    fn contains(&self, chat_id: &str) -> bool {
        self.ids.contains(chat_id)
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn clear(&mut self) {
        self.items.clear();
        self.ids.clear();
        self.migrations = 0;
    }
}

struct Current {
    chat_id: String,
    urgent: bool,
    control: Arc<BuildControl>,
    source_bytes: Option<u64>,
}

#[derive(Debug)]
enum ChatResult {
    Migrated {
        rows: u64,
        before_bytes: u64,
        after_bytes: u64,
        legacy_retired: bool,
    },
    NothingToDo,
    Recovered(RecoveryOutcome),
    Busy,
    Failed(MigrationFailure),
}

type MigrationResult = Result<(), FailureKind>;
type Waiter = oneshot::Sender<MigrationResult>;

#[derive(Default)]
struct State {
    closed: bool,
    halted: bool,
    scanned: bool,
    queue: Queue,
    current: Option<Current>,
    waiters: HashMap<String, Vec<Waiter>>,
    releases: HashMap<String, Vec<oneshot::Sender<()>>>,
    busy_walked: usize,
    skipped: HashSet<String>,
    exhausted: HashSet<String>,
    retried: HashSet<String>,
    released: HashSet<String>,
    recovery_queued: HashSet<String>,
    counted: HashSet<String>,
    unretired: HashMap<String, u64>,
    paused_until: Option<Instant>,
    worker: Option<MigrationWorker>,
    progress: MigrationProgress,
}

impl State {
    fn resolve(&mut self, chat_id: &str, result: MigrationResult) {
        for waiter in self.waiters.remove(chat_id).into_iter().flatten() {
            let _ = waiter.send(result);
        }
    }

    fn resolve_all(&mut self, failure: FailureKind) {
        for waiter in std::mem::take(&mut self.waiters).into_values().flatten() {
            let _ = waiter.send(Err(failure));
        }
    }

    fn finish_release(&mut self, chat_id: &str) {
        for release in self.releases.remove(chat_id).into_iter().flatten() {
            let _ = release.send(());
        }
    }

    fn finish_all_releases(&mut self) {
        for release in std::mem::take(&mut self.releases).into_values().flatten() {
            let _ = release.send(());
        }
    }

    fn count(&mut self, chat_id: &str, kind: ItemKind) {
        if kind == ItemKind::Migrate && self.counted.insert(chat_id.to_owned()) {
            self.progress.total += 1;
        }
    }

    fn uncount(&mut self, chat_id: &str) {
        if self.counted.remove(chat_id) {
            self.progress.total = self.progress.total.saturating_sub(1);
        }
    }

    fn report_failure(&mut self, item: &Item, failure: &MigrationFailure, left: u64) {
        if self.counted.remove(&item.chat_id) {
            self.progress.failed(&item.chat_id, &failure.code, left);
        } else {
            LOGGER.error(&format!(
                "Ledger recovery failed for chat {} ({}); left both ledgers untouched",
                item.chat_id, failure.code
            ));
        }
    }

    fn is_current(&self, chat_id: &str) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.chat_id == chat_id)
    }
}

pub struct LedgerMigration {
    store: Weak<TranscriptLedgerStore>,
    ports: LedgerMigrationPorts,
    options: LedgerMigrationOptions,
    steps: WorkerSteps,
    state: RefCell<State>,
    wake: Notify,
    tasks: TaskTracker,
    worker_starts: Cell<u64>,
}

impl LedgerMigration {
    pub fn start(
        store: &Rc<TranscriptLedgerStore>,
        ports: LedgerMigrationPorts,
        options: LedgerMigrationOptions,
    ) -> Rc<Self> {
        let steps = WorkerSteps {
            builder: options.builder.clone(),
            verifier: options.verifier.clone(),
            free_space: options.free_space.clone(),
        };
        let migration = Rc::new(Self {
            store: Rc::downgrade(store),
            ports,
            options,
            steps,
            state: RefCell::default(),
            wake: Notify::new(),
            tasks: TaskTracker::new(),
            worker_starts: Cell::new(0),
        });
        store.install_legacy_upgrade(migration.clone());
        let driver = migration.clone();
        migration
            .tasks
            .spawn_local(async move { driver.drive().await });
        migration
    }

    pub async fn close(&self) {
        let control = {
            let mut state = self.state.borrow_mut();
            state.closed = true;
            state.queue.clear();
            state.resolve_all(FailureKind::Cancelled);
            state
                .current
                .as_ref()
                .map(|current| current.control.clone())
        };
        if let Some(control) = control {
            control.cancel();
        }
        self.wake.notify_one();
        self.tasks.close();
        self.tasks.wait().await;
        let worker = self.state.borrow_mut().worker.take();
        if let Some(worker) = worker {
            worker.join().await;
        }
        self.state.borrow_mut().finish_all_releases();
    }

    pub fn progress(&self) -> MigrationProgress {
        self.state.borrow().progress.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.state.borrow().closed
    }

    pub fn is_halted(&self) -> bool {
        self.state.borrow().halted
    }

    pub fn is_paused(&self) -> bool {
        self.state.borrow().paused_until.is_some()
    }

    pub fn is_queued(&self, chat_id: &str) -> bool {
        self.state.borrow().queue.contains(chat_id)
    }

    pub fn is_urgent(&self, chat_id: &str) -> bool {
        let state = self.state.borrow();
        state
            .current
            .as_ref()
            .filter(|current| current.chat_id == chat_id)
            .map(|current| current.urgent)
            .or_else(|| {
                state
                    .queue
                    .items
                    .iter()
                    .find(|item| item.chat_id == chat_id)
                    .map(|item| item.urgent)
            })
            .unwrap_or(false)
    }

    pub fn is_exhausted(&self, chat_id: &str) -> bool {
        self.state.borrow().exhausted.contains(chat_id)
    }

    pub fn worker_starts(&self) -> u64 {
        self.worker_starts.get()
    }

    pub fn is_worker_running(&self) -> bool {
        self.state.borrow().worker.is_some()
    }

    pub fn is_idle(&self) -> bool {
        let state = self.state.borrow();
        state.scanned && state.queue.is_empty() && state.current.is_none() && state.worker.is_none()
    }

    pub async fn ensure_migrated(&self, chat_id: &str) -> LedgerResult<()> {
        let refused =
            |failure: FailureKind| legacy_ledger_unavailable_for_chat(chat_id, failure.retryable());
        let receiver = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            if state.closed || state.released.contains(chat_id) {
                return Err(refused(FailureKind::Cancelled));
            }
            if state.halted {
                return Err(refused(FailureKind::ParityMismatch));
            }
            if state.skipped.contains(chat_id) {
                return Err(refused(FailureKind::SourceCorrupt));
            }
            state.exhausted.remove(chat_id);
            state.retried.remove(chat_id);
            let (sender, receiver) = oneshot::channel();
            state
                .waiters
                .entry(chat_id.to_owned())
                .or_default()
                .push(sender);
            match &mut state.current {
                Some(current) if current.chat_id == chat_id => {
                    if !current.urgent
                        && let Some(notice) = current
                            .source_bytes
                            .and_then(|bytes| large_on_demand(chat_id, bytes))
                    {
                        LOGGER.info(&notice);
                    }
                    current.urgent = true;
                    current.control.hurry();
                }
                current => {
                    if let Some(current) = current
                        && !current.urgent
                    {
                        current.control.cancel();
                    }
                    let kind = state
                        .queue
                        .take(chat_id)
                        .map_or(ItemKind::Migrate, |item| item.kind);
                    state.count(chat_id, kind);
                    state.queue.insert(
                        Item {
                            chat_id: chat_id.into(),
                            kind,
                            urgent: true,
                        },
                        Placement::Front,
                    );
                }
            }
            receiver
        };
        self.wake.notify_one();
        receiver
            .await
            .unwrap_or(Err(FailureKind::Cancelled))
            .map_err(refused)
    }

    pub async fn release_chat(&self, chat_id: &str) {
        let receiver = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            if state
                .queue
                .take(chat_id)
                .is_some_and(|item| item.kind == ItemKind::Migrate)
            {
                state.counted.remove(chat_id);
                state.progress.skipped();
            }
            let current = state
                .current
                .as_ref()
                .filter(|current| current.chat_id == chat_id)
                .map(|current| current.control.clone());
            match current {
                Some(control) => {
                    state.released.insert(chat_id.to_owned());
                    control.cancel();
                    let (sender, receiver) = oneshot::channel();
                    state
                        .releases
                        .entry(chat_id.to_owned())
                        .or_default()
                        .push(sender);
                    Some(receiver)
                }
                None => {
                    state.resolve(chat_id, Err(FailureKind::Cancelled));
                    None
                }
            }
        };
        if let Some(receiver) = receiver {
            let _ = receiver.await;
        }
    }

    pub fn prioritize_chat(&self, chat_id: &str) {
        {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            if state.closed
                || state.halted
                || state.skipped.contains(chat_id)
                || state.exhausted.contains(chat_id)
                || state.is_current(chat_id)
            {
                return;
            }
            let item = state.queue.take(chat_id).unwrap_or_else(|| Item {
                chat_id: chat_id.into(),
                kind: ItemKind::Migrate,
                urgent: false,
            });
            state.count(chat_id, item.kind);
            state.queue.insert(item, Placement::Front);
        }
        self.wake.notify_one();
    }

    async fn drive(self: Rc<Self>) {
        let started = Instant::now();
        let scan_at = started
            .checked_add(self.options.startup_delay)
            .unwrap_or(started);
        loop {
            if self.state.borrow().closed {
                break;
            }
            let scan_due = !self.state.borrow().scanned && Instant::now() >= scan_at;
            if scan_due {
                self.scan().await;
                continue;
            }
            match self.next_item() {
                Next::Run(item) => self.run_item(item).await,
                Next::Yield => tokio::task::yield_now().await,
                Next::Wait(until) => {
                    self.settle_idle().await;
                    let scan_until = (!self.state.borrow().scanned).then_some(scan_at);
                    let deadline = [until, scan_until].into_iter().flatten().min();
                    match deadline {
                        Some(deadline) => {
                            tokio::select! {
                                () = self.wake.notified() => {}
                                () = tokio::time::sleep_until(deadline) => {}
                            }
                        }
                        None => self.wake.notified().await,
                    }
                }
            }
        }
        let worker = self.state.borrow_mut().worker.take();
        if let Some(worker) = worker {
            worker.join().await;
        }
    }

    async fn settle_idle(&self) {
        let (worker, complete) = {
            let mut state = self.state.borrow_mut();
            let drained = state.queue.is_empty() && state.current.is_none();
            let worker = if drained || state.halted || state.paused_until.is_some() {
                state.worker.take()
            } else {
                None
            };
            (worker, drained && state.scanned)
        };
        if complete {
            self.state.borrow_mut().progress.complete();
        }
        if let Some(worker) = worker {
            worker.join().await;
        }
    }

    fn next_item(&self) -> Next {
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        if state.queue.front_is_urgent()
            && let Some(item) = state.queue.pop_front()
        {
            return Next::Run(item);
        }
        if state.halted || state.queue.is_empty() {
            return Next::Wait(None);
        }
        let now = Instant::now();
        if let Some(until) = state.paused_until {
            if now < until {
                return Next::Wait(Some(until));
            }
            state.paused_until = None;
        }
        if (self.ports.has_live_turns)() {
            return Next::Wait(Some(now + self.options.live_turn_backoff));
        }
        let Some(store) = self.store.upgrade() else {
            return Next::Wait(None);
        };
        let remaining = state.queue.len().saturating_sub(state.busy_walked);
        for _ in 0..remaining.min(BUSY_WALK_BATCH) {
            let Some(item) = state.queue.pop_front() else {
                break;
            };
            let idle = store
                .capture_chat_key(&item.chat_id)
                .map_or(true, |key| store.is_chat_idle_for_migration(&key));
            if idle && !(self.ports.chat_busy)(&item.chat_id) {
                state.busy_walked = 0;
                return Next::Run(item);
            }
            state.queue.insert(item, Placement::Back);
            state.busy_walked += 1;
        }
        if state.busy_walked < state.queue.len() {
            return Next::Yield;
        }
        state.busy_walked = 0;
        Next::Wait(Some(now + self.options.busy_backoff))
    }

    async fn scan(&self) {
        let Some(root) = self
            .store
            .upgrade()
            .map(|store| store.ledger_root_directory())
        else {
            self.state.borrow_mut().scanned = true;
            return;
        };
        let scanned = tokio::task::spawn_blocking(move || scan_ledger_root(&root))
            .await
            .map_err(io::Error::other)
            .and_then(|result| result);
        let chats = match scanned {
            Ok(chats) => chats,
            Err(error) => {
                LOGGER.warn(&format!("Ledger migration scan failed: {error}"));
                Vec::new()
            }
        };
        for batch in chats.chunks(ADMIT_BATCH) {
            self.admit(batch);
            tokio::task::yield_now().await;
        }
        let mut state = self.state.borrow_mut();
        state.scanned = true;
        let remaining = state.queue.migrations;
        state.progress.start(remaining);
    }

    fn admit(&self, batch: &[ScannedChat]) {
        let store = self.store.upgrade();
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        if state.closed || state.halted {
            return;
        }
        for ScannedChat { chat_id, kind, .. } in batch {
            let registered = store
                .as_ref()
                .is_some_and(|store| store.capture_chat_key(chat_id).is_ok())
                && (self.ports.chat_exists)(chat_id);
            if !registered
                || state.skipped.contains(chat_id)
                || state.exhausted.contains(chat_id)
                || state.queue.contains(chat_id)
                || state.is_current(chat_id)
            {
                continue;
            }
            let kind = match kind {
                ScannedKind::Recover => ItemKind::Recover,
                ScannedKind::Migrate => ItemKind::Migrate,
            };
            state.count(chat_id, kind);
            state.queue.insert(
                Item {
                    chat_id: chat_id.clone(),
                    kind,
                    urgent: false,
                },
                Placement::Back,
            );
        }
    }

    async fn run_item(&self, item: Item) {
        let control = Arc::new(BuildControl::new(if item.urgent {
            100
        } else {
            self.options.duty_cycle_percent
        }));
        if item.urgent {
            control.hurry();
        }
        self.state.borrow_mut().current = Some(Current {
            chat_id: item.chat_id.clone(),
            urgent: item.urgent,
            control: control.clone(),
            source_bytes: None,
        });
        let result = match item.kind {
            ItemKind::Migrate => self.migrate(&item.chat_id, &control).await,
            ItemKind::Recover => self.recover(&item.chat_id, &control).await,
        };
        let urgent = {
            let mut state = self.state.borrow_mut();
            state.current.take().is_some_and(|current| current.urgent)
                || state.waiters.contains_key(&item.chat_id)
        };
        self.settle(Item { urgent, ..item }, result);
    }

    fn record_source_bytes(&self, chat_id: &str, source_bytes: u64) {
        let mut state = self.state.borrow_mut();
        let Some(current) = state
            .current
            .as_mut()
            .filter(|current| current.chat_id == chat_id)
        else {
            return;
        };
        current.source_bytes = Some(source_bytes);
        if current.urgent
            && let Some(notice) = large_on_demand(chat_id, source_bytes)
        {
            LOGGER.info(&notice);
        }
    }

    fn current_urgent(&self) -> bool {
        self.state
            .borrow()
            .current
            .as_ref()
            .is_some_and(|current| current.urgent)
    }

    fn settle(&self, item: Item, result: ChatResult) {
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        let chat_id = item.chat_id.as_str();
        let released = state.released.remove(chat_id);
        let left = state.queue.migrations;
        if released || state.closed {
            let migrated = matches!(result, ChatResult::Migrated { .. });
            if let ChatResult::Migrated {
                rows,
                before_bytes,
                after_bytes,
                legacy_retired,
            } = result
            {
                state.progress.migrated(
                    MigratedChat {
                        chat_id,
                        rows,
                        before_bytes,
                        after_bytes,
                        legacy_retired,
                    },
                    left,
                );
            }
            if migrated {
                state.counted.remove(chat_id);
            } else {
                state.uncount(chat_id);
            }
            state.resolve(
                chat_id,
                if migrated {
                    Ok(())
                } else {
                    Err(FailureKind::Cancelled)
                },
            );
            state.finish_release(chat_id);
            return;
        }
        if item.kind == ItemKind::Migrate && matches!(result, ChatResult::Recovered(_)) {
            state.uncount(chat_id);
        }
        match result {
            ChatResult::Migrated {
                rows,
                before_bytes,
                after_bytes,
                legacy_retired,
            } => {
                state.progress.migrated(
                    MigratedChat {
                        chat_id,
                        rows,
                        before_bytes,
                        after_bytes,
                        legacy_retired,
                    },
                    left,
                );
                if !legacy_retired {
                    state
                        .unretired
                        .insert(chat_id.to_owned(), before_bytes.saturating_sub(after_bytes));
                    if state.recovery_queued.insert(chat_id.to_owned()) {
                        state.queue.insert(
                            Item {
                                chat_id: chat_id.into(),
                                kind: ItemKind::Recover,
                                urgent: false,
                            },
                            Placement::Back,
                        );
                    }
                }
                state.counted.remove(chat_id);
                state.resolve(chat_id, Ok(()));
            }
            ChatResult::NothingToDo => {
                if item.kind == ItemKind::Migrate {
                    state.counted.remove(chat_id);
                    state.progress.skipped();
                }
                state.resolve(chat_id, Ok(()));
            }
            ChatResult::Recovered(RecoveryOutcome::RemovedLegacy { bytes }) => {
                let freed = state.unretired.remove(chat_id).unwrap_or(bytes);
                state.progress.credit(freed);
                LOGGER.info(&format!(
                    "Recovered chat {chat_id}: removed the legacy ledger after proving it redundant"
                ));
                state.resolve(chat_id, Ok(()));
            }
            ChatResult::Recovered(RecoveryOutcome::NotDualFile) => {
                state.count(chat_id, ItemKind::Migrate);
                state.queue.insert(
                    Item {
                        kind: ItemKind::Migrate,
                        ..item
                    },
                    Placement::Front,
                );
            }
            ChatResult::Recovered(RecoveryOutcome::Kept(reason)) => {
                LOGGER.error(&format!(
                    "Ledger migration kept both ledger files for chat {chat_id}: {reason}"
                ));
                state.resolve(chat_id, Ok(()));
            }
            ChatResult::Recovered(RecoveryOutcome::Resolved) => state.resolve(chat_id, Ok(())),
            ChatResult::Busy => state.queue.insert(item, Placement::Back),
            ChatResult::Failed(failure) => self.settle_failure(state, item, failure, left),
        }
    }

    fn settle_failure(&self, state: &mut State, item: Item, failure: MigrationFailure, left: u64) {
        let chat_id = item.chat_id.clone();
        if let Some(alert) = failure.storage_alert(&chat_id) {
            LOGGER.error(&alert);
        }
        match failure.kind {
            FailureKind::ParityMismatch => {
                state.halted = true;
                state.progress.halted(&chat_id, &failure.message, left);
                state.queue.clear();
                state.resolve_all(FailureKind::ParityMismatch);
            }
            FailureKind::SourceCorrupt | FailureKind::DestinationConflict => {
                state.skipped.insert(chat_id.clone());
                state.report_failure(&item, &failure, left);
                state.resolve(&chat_id, Err(failure.kind));
            }
            FailureKind::LowDisk => {
                let pause = self.options.low_disk_pause;
                let now = Instant::now();
                state.paused_until = Some(now.checked_add(pause).unwrap_or(now));
                LOGGER.warn(&format!(
                    "Paused: {}; retrying in {} s ({left} left)",
                    failure.message,
                    pause.as_secs()
                ));
                state.resolve(&chat_id, Err(failure.kind));
                state.queue.insert(
                    Item {
                        urgent: false,
                        ..item
                    },
                    Placement::Front,
                );
            }
            FailureKind::Cancelled => state.queue.insert(item, Placement::Front),
            FailureKind::SourceChanged | FailureKind::Transient => {
                if state.retried.insert(chat_id.clone()) {
                    LOGGER.warn(&format!(
                        "Ledger migration retries chat {chat_id} once ({})",
                        failure.code
                    ));
                    let placement = if item.urgent {
                        Placement::Front
                    } else {
                        Placement::Back
                    };
                    state.queue.insert(item, placement);
                } else {
                    state.retried.remove(&chat_id);
                    state.exhausted.insert(chat_id.clone());
                    state.report_failure(&item, &failure, left);
                    state.resolve(&chat_id, Err(failure.kind));
                }
            }
        }
    }

    async fn migrate(&self, chat_id: &str, control: &Arc<BuildControl>) -> ChatResult {
        let Some((store, key, files)) = self.target(chat_id) else {
            return ChatResult::NothingToDo;
        };
        let prepared = {
            let (files, task_control) = (files.clone(), control.clone());
            let sync_directory = self.options.sync_directory.clone();
            self.custody(
                &store,
                &key,
                control,
                Box::new(move || {
                    Box::pin(async move {
                        let prepared = tokio::task::spawn_blocking(move || {
                            prepare_source(&files, &task_control, sync_directory.as_ref())
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(MigrationFailure::from_panic(error.to_string()))
                        });
                        (prepared, MigrationCustodyEffect::Unchanged)
                    })
                }),
            )
            .await
        };
        let (generation, source_bytes) = match prepared {
            Ok(Ok(PreparedSource::Absent)) => return ChatResult::NothingToDo,
            Ok(Ok(PreparedSource::DualFile)) => return self.recover(chat_id, control).await,
            Ok(Ok(PreparedSource::Ready {
                generation,
                source_bytes,
            })) => (generation, source_bytes),
            Ok(Err(failure)) | Err(failure) => return ChatResult::Failed(failure),
        };
        self.record_source_bytes(chat_id, source_bytes);
        let request = BuildRequest {
            chat_id: chat_id.into(),
            temporary: files.new_temporary(),
            files,
            source: generation,
            migrated_at: (self.options.now)(),
            synchronous: self.options.synchronous,
        };
        let built = match self.build(request.clone(), control.clone()).await {
            Ok(built) => built,
            Err(failure) => return ChatResult::Failed(failure),
        };
        match self.cut_over(&store, &key, control, &request, &built).await {
            Ok(Some(CutoverOutcome::Migrated { legacy_retired })) => ChatResult::Migrated {
                rows: built.receipt.row_count,
                before_bytes: source_bytes,
                after_bytes: built.target_bytes,
                legacy_retired,
            },
            Ok(Some(CutoverOutcome::DestinationExists)) => self.recover(chat_id, control).await,
            Ok(None) => ChatResult::NothingToDo,
            Err(failure) => ChatResult::Failed(failure),
        }
    }

    async fn cut_over(
        &self,
        store: &Rc<TranscriptLedgerStore>,
        key: &LedgerKey,
        control: &Arc<BuildControl>,
        request: &BuildRequest,
        built: &VerifiedLedger,
    ) -> Result<Option<CutoverOutcome>, MigrationFailure> {
        let exists = self.ports.chat_exists.clone();
        let gate = self.options.before_custody.clone();
        let chat_id = request.chat_id.clone();
        let files = request.files.clone();
        let temporary = request.temporary.clone();
        let digest = built.temporary_sha256.clone();
        let source = request.source.clone();
        let receipt = built.receipt.clone();
        let sync_directory = self.options.sync_directory.clone();
        let task_control = control.clone();
        let outcome = self
            .custody(
                store,
                key,
                control,
                Box::new(move || {
                    Box::pin(async move {
                        if let Some(gate) = gate {
                            gate(&chat_id, CustodyPhase::Cutover).await;
                        }
                        let outcome = if exists(&chat_id) {
                            tokio::task::spawn_blocking(move || {
                                cut_over(CutoverInput {
                                    files: &files,
                                    sync_directory: sync_directory.as_ref(),
                                    temporary: &temporary,
                                    temporary_sha256: &digest,
                                    source: &source,
                                    receipt: &receipt,
                                    control: &task_control,
                                })
                                .map(Some)
                            })
                            .await
                            .unwrap_or_else(|error| {
                                Err(MigrationFailure::from_panic(error.to_string()))
                            })
                        } else {
                            Ok(None)
                        };
                        let effect = if matches!(outcome, Ok(Some(CutoverOutcome::Migrated { .. })))
                        {
                            MigrationCustodyEffect::Replaced
                        } else {
                            MigrationCustodyEffect::Unchanged
                        };
                        (outcome, effect)
                    })
                }),
            )
            .await;
        if !matches!(outcome, Ok(Ok(Some(CutoverOutcome::Migrated { .. })))) {
            let temporary = request.temporary.clone();
            let _ = tokio::task::spawn_blocking(move || remove_database(&temporary)).await;
        }
        outcome.and_then(|outcome| outcome)
    }

    async fn recover(&self, chat_id: &str, control: &Arc<BuildControl>) -> ChatResult {
        let Some((store, key, files)) = self.target(chat_id) else {
            return ChatResult::NothingToDo;
        };
        if let Some(gate) = &self.options.before_custody {
            gate(chat_id, CustodyPhase::RecoveryAdmission).await;
        }
        if !self.current_urgent() && !store.is_chat_idle_for_migration(&key) {
            return ChatResult::Busy;
        }
        let task_control = control.clone();
        let sync_directory = self.options.sync_directory.clone();
        let gate = self.options.before_custody.clone();
        let chat = chat_id.to_owned();
        let outcome = self
            .custody(
                &store,
                &key,
                control,
                Box::new(move || {
                    Box::pin(async move {
                        if let Some(gate) = gate {
                            gate(&chat, CustodyPhase::Recovery).await;
                        }
                        let outcome = tokio::task::spawn_blocking(move || {
                            recover_under_custody(&files, &task_control, sync_directory.as_ref())
                        })
                        .await
                        .unwrap_or_else(|error| {
                            Err(MigrationFailure::from_panic(error.to_string()))
                        });
                        (outcome, MigrationCustodyEffect::Unchanged)
                    })
                }),
            )
            .await;
        match outcome {
            Ok(Ok(outcome)) => ChatResult::Recovered(outcome),
            Ok(Err(failure)) | Err(failure) => ChatResult::Failed(failure),
        }
    }

    fn target(&self, chat_id: &str) -> Option<(Rc<TranscriptLedgerStore>, LedgerKey, ChatFiles)> {
        let store = self.store.upgrade()?;
        let key = store.capture_chat_key(chat_id).ok()?;
        if !(self.ports.chat_exists)(chat_id) {
            return None;
        }
        let files = ChatFiles::new(store.ledger_chat_directory(chat_id));
        Some((store, key, files))
    }

    async fn custody<T: 'static>(
        &self,
        store: &Rc<TranscriptLedgerStore>,
        key: &LedgerKey,
        control: &BuildControl,
        work: CustodyWork<T>,
    ) -> Result<T, MigrationFailure> {
        let deadline = Instant::now() + CHECKOUT_WAIT;
        while !store.has_migration_checkout_slot(key)
            && Instant::now() < deadline
            && !self.state.borrow().closed
            && !control.is_cancelled()
        {
            tokio::time::sleep(CHECKOUT_POLL).await;
        }
        control.check()?;
        if self.state.borrow().closed {
            return Err(MigrationFailure::cancelled());
        }
        store
            .with_migration_custody(key, control.cancellation(), work)
            .await
            .map_err(|error| {
                if control.is_cancelled() {
                    MigrationFailure::cancelled()
                } else {
                    MigrationFailure::from_target(error.as_ref())
                }
            })
    }

    async fn build(
        &self,
        request: BuildRequest,
        control: Arc<BuildControl>,
    ) -> Result<VerifiedLedger, MigrationFailure> {
        let (reply, built) = oneshot::channel();
        {
            let mut state = self.state.borrow_mut();
            if state.worker.is_none() {
                let worker = MigrationWorker::spawn(self.steps.clone())
                    .map_err(|error| MigrationFailure::from_io(&error))?;
                self.worker_starts.set(self.worker_starts.get() + 1);
                state.worker = Some(worker);
            }
            let submitted = state.worker.as_ref().is_some_and(|worker| {
                worker.submit(Job::Build {
                    request,
                    control: control.clone(),
                    reply,
                })
            });
            if !submitted {
                drop(state.worker.take());
                return Err(MigrationFailure::from_panic(
                    "Ledger migration worker stopped",
                ));
            }
        }
        let mut built = built;
        loop {
            tokio::select! {
                result = &mut built => {
                    return result.unwrap_or_else(|_| {
                        Err(MigrationFailure::from_panic("Ledger migration worker dropped a job"))
                    });
                }
                () = tokio::time::sleep(LIVE_TURN_POLL) => {
                    control.set_paused(!self.current_urgent() && (self.ports.has_live_turns)());
                }
            }
        }
    }
}

enum Next {
    Run(Item),
    Yield,
    Wait(Option<Instant>),
}

impl LegacyLedgerUpgrade for LedgerMigration {
    fn upgrade<'a>(
        &'a self,
        _store: &'a Rc<TranscriptLedgerStore>,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, LedgerResult<()>> {
        Box::pin(self.ensure_migrated(key.chat_id()))
    }

    fn release<'a>(&'a self, chat_id: &'a str) -> LocalBoxFuture<'a, ()> {
        Box::pin(self.release_chat(chat_id))
    }

    fn prioritize(&self, chat_id: &str) {
        self.prioritize_chat(chat_id);
    }
}
