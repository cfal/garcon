use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    io,
    rc::{Rc, Weak},
    sync::Arc,
};

use futures::future::LocalBoxFuture;
use garcon_base::log::Logger;
use tokio::{sync::Notify, sync::oneshot, time::Instant};
use tokio_util::task::TaskTracker;

use crate::{
    errors::LedgerError,
    sqlite_operations::LedgerResult,
    store::{
        CustodyWork, LedgerKey, LegacyLedgerUpgrade, MigrationCustodyEffect, TranscriptLedgerStore,
    },
};

use super::{
    LOGGER, LedgerMigrationOptions, LedgerMigrationPorts,
    builder::{BuildRequest, BuiltLedger},
    control::BuildControl,
    cutover::{
        CutoverInput, CutoverOutcome, RecoveryAction, apply_recovery, cut_over, remove_empty_legacy,
    },
    failure::{FailureKind, MigrationFailure},
    files::{ChatFiles, remove_database},
    prepare::{PreparedSource, prepare_source},
    progress::{MigratedChat, MigrationProgress},
    recovery::RecoveryPlan,
    scan::{ScannedChat, ScannedKind, scan_ledger_root},
    worker::{Job, MigrationWorker, WorkerSteps},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Migrate,
    Recover,
}

#[derive(Debug, Clone)]
struct Item {
    chat_id: String,
    kind: ItemKind,
    urgent: bool,
}

struct Current {
    chat_id: String,
    urgent: bool,
    control: Arc<BuildControl>,
}

#[derive(Debug)]
enum ChatResult {
    Migrated {
        rows: u64,
        before_bytes: u64,
        after_bytes: u64,
        legacy_retired: bool,
    },
    RemovedEmpty {
        bytes: u64,
    },
    NothingToDo,
    Recovered(RecoveryAction),
    Conflict(String),
    Busy,
    Failed(MigrationFailure),
}

type Waiter = oneshot::Sender<bool>;

#[derive(Default)]
struct State {
    closed: bool,
    halted: bool,
    scanned: bool,
    queue: VecDeque<Item>,
    current: Option<Current>,
    waiters: HashMap<String, Vec<Waiter>>,
    skipped: HashSet<String>,
    retried: HashSet<String>,
    released: HashSet<String>,
    recovery_queued: HashSet<String>,
    counted: HashSet<String>,
    paused_until: Option<Instant>,
    worker: Option<MigrationWorker>,
    progress: MigrationProgress,
}

pub struct LedgerMigration {
    store: Weak<TranscriptLedgerStore>,
    ports: LedgerMigrationPorts,
    options: LedgerMigrationOptions,
    steps: WorkerSteps,
    state: RefCell<State>,
    wake: Notify,
    tasks: TaskTracker,
    worker_starts: std::cell::Cell<u64>,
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
            worker_starts: std::cell::Cell::new(0),
        });
        store.install_legacy_upgrade(migration.clone());
        let driver = migration.clone();
        migration
            .tasks
            .spawn_local(async move { driver.drive().await });
        migration
    }

    pub async fn close(&self) {
        let (control, waiters) = {
            let mut state = self.state.borrow_mut();
            state.closed = true;
            state.queue.clear();
            (
                state
                    .current
                    .as_ref()
                    .map(|current| current.control.clone()),
                std::mem::take(&mut state.waiters),
            )
        };
        if let Some(control) = control {
            control.cancel();
        }
        for waiter in waiters.into_values().flatten() {
            let _ = waiter.send(false);
        }
        self.wake.notify_one();
        self.tasks.close();
        self.tasks.wait().await;
        let worker = self.state.borrow_mut().worker.take();
        if let Some(worker) = worker {
            worker.join().await;
        }
    }

    pub fn progress(&self) -> MigrationProgress {
        self.state.borrow().progress.clone()
    }

    pub fn is_halted(&self) -> bool {
        self.state.borrow().halted
    }

    pub fn is_paused(&self) -> bool {
        self.state.borrow().paused_until.is_some()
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
        let refused = || -> LedgerResult<()> {
            Err(LedgerError::LegacyLedgerReadOnly {
                chat_id: chat_id.into(),
            }
            .into())
        };
        let receiver = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            if state.closed || state.halted || state.skipped.contains(chat_id) {
                return refused();
            }
            let (sender, receiver) = oneshot::channel();
            state
                .waiters
                .entry(chat_id.to_owned())
                .or_default()
                .push(sender);
            let current = state.current.as_ref().map(|current| {
                (
                    current.chat_id == chat_id,
                    current.urgent,
                    current.control.clone(),
                )
            });
            match current {
                Some((true, _, control)) => control.hurry(),
                current => {
                    if let Some((_, false, control)) = current {
                        control.cancel();
                    }
                    let kind = take_queued(&mut state.queue, chat_id)
                        .map_or(ItemKind::Migrate, |item| item.kind);
                    count_chat(state, chat_id, kind);
                    let at = leading_urgent(&state.queue);
                    state.queue.insert(
                        at,
                        Item {
                            chat_id: chat_id.into(),
                            kind,
                            urgent: true,
                        },
                    );
                }
            }
            receiver
        };
        self.wake.notify_one();
        if receiver.await.unwrap_or(false) {
            Ok(())
        } else {
            refused()
        }
    }

    pub async fn release_chat(&self, chat_id: &str) {
        let receiver = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            let removed = take_queued(&mut state.queue, chat_id).is_some();
            let current = state
                .current
                .as_ref()
                .filter(|current| current.chat_id == chat_id)
                .map(|current| current.control.clone());
            if let Some(control) = current {
                state.released.insert(chat_id.to_owned());
                control.cancel();
                let (sender, receiver) = oneshot::channel();
                state
                    .waiters
                    .entry(chat_id.to_owned())
                    .or_default()
                    .push(sender);
                Some(receiver)
            } else {
                if removed {
                    for waiter in state.waiters.remove(chat_id).into_iter().flatten() {
                        let _ = waiter.send(false);
                    }
                }
                None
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
                || state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.chat_id == chat_id)
            {
                return;
            }
            let item = take_queued(&mut state.queue, chat_id).unwrap_or_else(|| Item {
                chat_id: chat_id.into(),
                kind: ItemKind::Migrate,
                urgent: false,
            });
            count_chat(state, chat_id, item.kind);
            let at = leading_urgent(&state.queue);
            state.queue.insert(at, item);
        }
        self.wake.notify_one();
    }

    async fn drive(self: Rc<Self>) {
        let scan_at = Instant::now() + self.options.startup_delay;
        loop {
            if self.state.borrow().closed {
                break;
            }
            let scan_due = !self.state.borrow().scanned && Instant::now() >= scan_at;
            if scan_due && self.state.borrow().current.is_none() {
                self.scan().await;
                continue;
            }
            match self.next_item() {
                Next::Run(item) => self.run_item(item).await,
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
        if let Some(worker) = worker {
            if complete {
                self.state.borrow_mut().progress.complete();
            }
            worker.join().await;
        } else if complete {
            self.state.borrow_mut().progress.complete();
        }
    }

    fn next_item(&self) -> Next {
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        if state.queue.front().is_some_and(|item| item.urgent)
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
        for _ in 0..state.queue.len() {
            let Some(item) = state.queue.pop_front() else {
                break;
            };
            let idle = store
                .capture_chat_key(&item.chat_id)
                .map_or(true, |key| store.is_chat_idle_for_migration(&key));
            if idle && !(self.ports.chat_busy)(&item.chat_id) {
                return Next::Run(item);
            }
            state.queue.push_back(item);
        }
        Next::Wait(Some(now + self.options.busy_backoff))
    }

    async fn scan(&self) {
        let Some(store) = self.store.upgrade() else {
            self.state.borrow_mut().scanned = true;
            return;
        };
        let root = store.ledger_root_directory();
        drop(store);
        let scanned = tokio::task::spawn_blocking(move || scan_ledger_root(&root))
            .await
            .map_err(io::Error::other)
            .and_then(|result| result);
        let mut chats = match scanned {
            Ok(chats) => chats,
            Err(error) => {
                LOGGER.warn(&format!("Ledger migration scan failed: {error}"));
                Vec::new()
            }
        };
        chats.sort_by(|left, right| {
            (left.kind != ScannedKind::Recover)
                .cmp(&(right.kind != ScannedKind::Recover))
                .then(right.source_bytes.cmp(&left.source_bytes))
        });
        let store = self.store.upgrade();
        let mut state = self.state.borrow_mut();
        state.scanned = true;
        for ScannedChat { chat_id, kind, .. } in chats {
            let registered = store
                .as_ref()
                .is_some_and(|store| store.capture_chat_key(&chat_id).is_ok())
                && (self.ports.chat_exists)(&chat_id);
            if !registered
                || state.skipped.contains(&chat_id)
                || state.queue.iter().any(|item| item.chat_id == chat_id)
                || state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.chat_id == chat_id)
            {
                continue;
            }
            let kind = match kind {
                ScannedKind::Recover => ItemKind::Recover,
                ScannedKind::Migrate => ItemKind::Migrate,
            };
            count_chat(&mut state, &chat_id, kind);
            state.queue.push_back(Item {
                chat_id,
                kind,
                urgent: false,
            });
        }
        let remaining = state.queue.len() as u64;
        state.progress.start(remaining);
    }

    async fn run_item(&self, item: Item) {
        let control = Arc::new(BuildControl::new(if item.urgent {
            100
        } else {
            self.options.duty_cycle_percent
        }));
        self.state.borrow_mut().current = Some(Current {
            chat_id: item.chat_id.clone(),
            urgent: item.urgent,
            control: control.clone(),
        });
        let result = match item.kind {
            ItemKind::Migrate => self.migrate(&item, &control).await,
            ItemKind::Recover => self.recover(&item, &control).await,
        };
        self.state.borrow_mut().current = None;
        self.settle(item, result);
    }

    fn settle(&self, item: Item, result: ChatResult) {
        let mut state = self.state.borrow_mut();
        let chat_id = item.chat_id.as_str();
        let released = state.released.remove(chat_id);
        let left = remaining(&state);
        let outcome = match result {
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
                    },
                    left,
                );
                if !legacy_retired && state.recovery_queued.insert(chat_id.to_owned()) {
                    state.queue.push_back(Item {
                        chat_id: chat_id.into(),
                        kind: ItemKind::Recover,
                        urgent: false,
                    });
                }
                Some(true)
            }
            ChatResult::RemovedEmpty { bytes } => {
                state.progress.removed(bytes);
                Some(true)
            }
            ChatResult::Recovered(RecoveryAction::RemovedBrokenTarget) => {
                state.queue.push_back(Item {
                    chat_id: chat_id.into(),
                    kind: ItemKind::Migrate,
                    urgent: item.urgent,
                });
                None
            }
            ChatResult::NothingToDo | ChatResult::Recovered(_) => {
                if item.kind == ItemKind::Migrate {
                    state.progress.skipped();
                }
                Some(true)
            }
            ChatResult::Conflict(message) => {
                LOGGER.error(&format!(
                    "Ledger migration kept both ledger files for chat {chat_id}: {message}"
                ));
                Some(true)
            }
            ChatResult::Busy => {
                state.queue.push_back(item.clone());
                None
            }
            ChatResult::Failed(failure) => {
                self.settle_failure(&mut state, &item, failure, released, left)
            }
        };
        if let Some(migrated) = outcome {
            for waiter in state.waiters.remove(chat_id).into_iter().flatten() {
                let _ = waiter.send(migrated);
            }
        }
        if state.closed {
            for waiter in std::mem::take(&mut state.waiters).into_values().flatten() {
                let _ = waiter.send(false);
            }
        }
    }

    fn settle_failure(
        &self,
        state: &mut State,
        item: &Item,
        failure: MigrationFailure,
        released: bool,
        left: u64,
    ) -> Option<bool> {
        let chat_id = item.chat_id.as_str();
        match failure.kind {
            FailureKind::ParityMismatch => {
                state.halted = true;
                state.progress.halted(chat_id, &failure.message, left);
                state.queue.clear();
                for waiter in std::mem::take(&mut state.waiters).into_values().flatten() {
                    let _ = waiter.send(false);
                }
                Some(false)
            }
            FailureKind::SourceCorrupt | FailureKind::Unmigratable => {
                state.skipped.insert(chat_id.to_owned());
                state.progress.failed(chat_id, &failure.code, left);
                Some(false)
            }
            FailureKind::LowDisk => {
                let pause = self.options.low_disk_pause;
                state.paused_until = Some(Instant::now() + pause);
                LOGGER.warn(&format!(
                    "Paused: {}; retrying in {} s ({left} left)",
                    failure.message,
                    pause.as_secs()
                ));
                state.queue.push_front(Item {
                    urgent: false,
                    ..item.clone()
                });
                Some(false)
            }
            FailureKind::Cancelled => {
                if released || state.closed {
                    Some(false)
                } else {
                    let at = leading_urgent(&state.queue);
                    state.queue.insert(at, item.clone());
                    None
                }
            }
            FailureKind::SourceChanged | FailureKind::Transient => {
                if state.retried.insert(chat_id.to_owned()) {
                    LOGGER.warn(&format!(
                        "Ledger migration retries chat {chat_id} once ({}): {}",
                        failure.code, failure.message
                    ));
                    if item.urgent {
                        let at = leading_urgent(&state.queue);
                        state.queue.insert(at, item.clone());
                    } else {
                        state.queue.push_back(item.clone());
                    }
                    None
                } else {
                    state.skipped.insert(chat_id.to_owned());
                    state.progress.failed(chat_id, &failure.code, left);
                    Some(false)
                }
            }
        }
    }

    async fn migrate(&self, item: &Item, control: &Arc<BuildControl>) -> ChatResult {
        let Some((store, key, files)) = self.target(&item.chat_id) else {
            return ChatResult::NothingToDo;
        };
        let prepared = {
            let (files, control) = (files.clone(), control.clone());
            self.custody(
                &store,
                &key,
                Box::new(move || {
                    Box::pin(async move {
                        let prepared =
                            tokio::task::spawn_blocking(move || prepare_source(&files, &control))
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
        let prepared = match prepared {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(failure)) | Err(failure) => return ChatResult::Failed(failure),
        };
        match prepared {
            PreparedSource::Absent => ChatResult::NothingToDo,
            PreparedSource::DualFile => self.recover(item, control).await,
            PreparedSource::Empty {
                removable: false, ..
            } => ChatResult::Failed(MigrationFailure::unmigratable(
                "Legacy ledger has no current view and is not empty",
            )),
            PreparedSource::Empty {
                fingerprint,
                removable: true,
            } => {
                let exists = self.ports.chat_exists.clone();
                let chat_id = item.chat_id.clone();
                let removed = self
                    .custody(
                        &store,
                        &key,
                        Box::new(move || {
                            Box::pin(async move {
                                let removed =
                                    remove_empty_legacy(files, fingerprint, exists(&chat_id)).await;
                                let effect = if matches!(removed, Ok(true)) {
                                    MigrationCustodyEffect::Replaced
                                } else {
                                    MigrationCustodyEffect::Unchanged
                                };
                                (removed, effect)
                            })
                        }),
                    )
                    .await;
                match removed {
                    Ok(Ok(true)) => ChatResult::RemovedEmpty {
                        bytes: fingerprint.legacy.size,
                    },
                    Ok(Ok(false)) => ChatResult::Failed(MigrationFailure::source_changed(
                        "Empty legacy ledger changed before removal",
                    )),
                    Ok(Err(error)) => ChatResult::Failed(MigrationFailure::from_io(&error)),
                    Err(failure) => ChatResult::Failed(failure),
                }
            }
            PreparedSource::Ready {
                fingerprint,
                source_bytes,
            } => {
                let request = BuildRequest {
                    chat_id: item.chat_id.clone(),
                    temporary: files.new_temporary(),
                    files,
                    source: fingerprint,
                    migrated_at: (self.options.now)(),
                    synchronous: self.options.synchronous,
                };
                let built = match self.build(request.clone(), control.clone()).await {
                    Ok(built) => built,
                    Err(failure) => return ChatResult::Failed(failure),
                };
                self.cut_over(&store, &key, request, built, source_bytes)
                    .await
            }
        }
    }

    async fn cut_over(
        &self,
        store: &Rc<TranscriptLedgerStore>,
        key: &LedgerKey,
        request: BuildRequest,
        built: BuiltLedger,
        source_bytes: u64,
    ) -> ChatResult {
        let temporary = request.temporary.clone();
        let input = CutoverInput {
            files: request.files.clone(),
            temporary: request.temporary.clone(),
            temporary_identity: built.temporary_identity,
            source: request.source,
        };
        let exists = self.ports.chat_exists.clone();
        let gate = self.options.before_cutover.clone();
        let chat_id = request.chat_id.clone();
        let outcome = self
            .custody(
                store,
                key,
                Box::new(move || {
                    Box::pin(async move {
                        if let Some(gate) = gate {
                            gate(&chat_id).await;
                        }
                        let outcome = cut_over(input, exists(&chat_id)).await;
                        let effect = if matches!(outcome, Ok(CutoverOutcome::Migrated { .. })) {
                            MigrationCustodyEffect::Replaced
                        } else {
                            MigrationCustodyEffect::Unchanged
                        };
                        (outcome, effect)
                    })
                }),
            )
            .await;
        match outcome {
            Ok(Ok(CutoverOutcome::Migrated { legacy_retired })) => ChatResult::Migrated {
                rows: built.receipt.row_count,
                before_bytes: source_bytes,
                after_bytes: built.target_bytes,
                legacy_retired,
            },
            Ok(Ok(CutoverOutcome::ChatGone)) => ChatResult::NothingToDo,
            Ok(Ok(CutoverOutcome::SourceChanged)) => ChatResult::Failed(
                MigrationFailure::source_changed("Legacy ledger changed before cutover"),
            ),
            Ok(Err(error)) => ChatResult::Failed(MigrationFailure::from_io(&error)),
            Err(failure) => {
                let _ = tokio::task::spawn_blocking(move || remove_database(&temporary)).await;
                ChatResult::Failed(failure)
            }
        }
    }

    async fn recover(&self, item: &Item, control: &Arc<BuildControl>) -> ChatResult {
        let Some((store, key, files)) = self.target(&item.chat_id) else {
            return ChatResult::NothingToDo;
        };
        let (reply, plan) = oneshot::channel();
        let job = Job::Validate {
            files: files.clone(),
            control: control.clone(),
            reply,
        };
        let plan: RecoveryPlan = match self.submit(job, plan).await {
            Ok(plan) => plan,
            Err(failure) => return ChatResult::Failed(failure),
        };
        if let super::recovery::RecoveryVerdict::Conflict(message) = &plan.verdict {
            return ChatResult::Conflict(message.clone());
        }
        if !item.urgent && !store.is_chat_idle_for_migration(&key) {
            return ChatResult::Busy;
        }
        let exists = self.ports.chat_exists.clone();
        let chat_id = item.chat_id.clone();
        let applied = self
            .custody(
                &store,
                &key,
                Box::new(move || {
                    Box::pin(async move {
                        let applied = apply_recovery(files, plan, exists(&chat_id)).await;
                        let effect = match applied {
                            Ok(RecoveryAction::RemovedBrokenTarget) => {
                                MigrationCustodyEffect::AuthorityChanged
                            }
                            _ => MigrationCustodyEffect::Unchanged,
                        };
                        (applied, effect)
                    })
                }),
            )
            .await;
        match applied {
            Ok(Ok(action)) => {
                match action {
                    RecoveryAction::RemovedLegacy => LOGGER.info(&format!(
                        "Recovered chat {}: removed the legacy ledger after validating its migration receipt",
                        item.chat_id
                    )),
                    RecoveryAction::RemovedBrokenTarget => LOGGER.error(&format!(
                        "Recovered chat {}: removed a ledger-v4.sqlite that failed validation; the legacy ledger stays authoritative",
                        item.chat_id
                    )),
                    RecoveryAction::Resolved | RecoveryAction::Kept => {}
                }
                ChatResult::Recovered(action)
            }
            Ok(Err(error)) => ChatResult::Failed(MigrationFailure::from_io(&error)),
            Err(failure) => ChatResult::Failed(failure),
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
        work: CustodyWork<T>,
    ) -> Result<T, MigrationFailure> {
        let deadline = Instant::now() + CHECKOUT_WAIT;
        while !store.has_migration_checkout_slot(key)
            && Instant::now() < deadline
            && !self.state.borrow().closed
        {
            tokio::time::sleep(CHECKOUT_POLL).await;
        }
        store
            .with_migration_custody(key, work)
            .await
            .map_err(|error| MigrationFailure::from_target(error.as_ref()))
    }

    async fn build(
        &self,
        request: BuildRequest,
        control: Arc<BuildControl>,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let (reply, built) = oneshot::channel();
        self.submit(
            Job::Build {
                request,
                control,
                reply,
            },
            built,
        )
        .await
    }

    async fn submit<T>(
        &self,
        job: Job,
        reply: oneshot::Receiver<Result<T, MigrationFailure>>,
    ) -> Result<T, MigrationFailure> {
        {
            let mut state = self.state.borrow_mut();
            if state.worker.is_none() {
                let worker = MigrationWorker::spawn(self.steps.clone())
                    .map_err(|error| MigrationFailure::from_io(&error))?;
                self.worker_starts.set(self.worker_starts.get() + 1);
                state.worker = Some(worker);
            }
            let submitted = state
                .worker
                .as_ref()
                .is_some_and(|worker| worker.submit(job).is_ok());
            if !submitted {
                drop(state.worker.take());
                return Err(MigrationFailure::from_panic(
                    "Ledger migration worker stopped",
                ));
            }
        }
        reply.await.unwrap_or_else(|_| {
            Err(MigrationFailure::from_panic(
                "Ledger migration worker dropped a job",
            ))
        })
    }
}

const CHECKOUT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
const CHECKOUT_POLL: std::time::Duration = std::time::Duration::from_millis(20);

enum Next {
    Run(Item),
    Wait(Option<Instant>),
}

fn take_queued(queue: &mut VecDeque<Item>, chat_id: &str) -> Option<Item> {
    let index = queue.iter().position(|item| item.chat_id == chat_id)?;
    queue.remove(index)
}

fn leading_urgent(queue: &VecDeque<Item>) -> usize {
    queue.iter().take_while(|item| item.urgent).count()
}

fn count_chat(state: &mut State, chat_id: &str, kind: ItemKind) {
    if kind == ItemKind::Migrate && state.counted.insert(chat_id.to_owned()) {
        state.progress.total += 1;
    }
}

fn remaining(state: &State) -> u64 {
    state
        .queue
        .iter()
        .filter(|item| item.kind == ItemKind::Migrate)
        .count() as u64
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
