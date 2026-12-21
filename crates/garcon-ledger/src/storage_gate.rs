mod tail_scan;
#[cfg(test)]
mod tests;

use tail_scan::TailScanObserver;
pub use tail_scan::{TailScanContinuation, TailScanEntry, TailScanObservation};

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::SyncSender,
    },
    thread::{self, ThreadId},
    time::Instant,
};

use garcon_base::panic_containment::test_fault::{self, Gate, Reached};
use serde::Serialize;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData},
    directories::without_verbatim_prefix,
    fault_points,
    sqlite_operations::LedgerResult,
};

pub const ROW_PREFIX: &str = "storage-gate-";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IoKind {
    ColdOpen,
    FullCheckpoint,
    PhysicalClose,
    TrashRename,
    ActivityBetweenPages,
    WarmWriter,
    BulkStage,
}

impl IoKind {
    fn hold_point(self) -> &'static str {
        match self {
            Self::ColdOpen => fault_points::COLD_OPEN_IO,
            Self::FullCheckpoint => fault_points::FULL_CHECKPOINT_IO,
            Self::PhysicalClose => fault_points::PHYSICAL_CLOSE_IO,
            Self::TrashRename => fault_points::TRASH_RENAME_IO,
            Self::ActivityBetweenPages => fault_points::ACTIVITY_PAGE_IO,
            Self::WarmWriter => fault_points::WARM_WRITER_IO,
            Self::BulkStage => fault_points::BULK_STAGE_IO,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineIoKind {
    ColdOpen,
    FullCheckpoint,
    TrashRename,
    PhysicalClose,
}

impl InlineIoKind {
    pub(crate) fn io_kind(self) -> IoKind {
        match self {
            Self::ColdOpen => IoKind::ColdOpen,
            Self::FullCheckpoint => IoKind::FullCheckpoint,
            Self::TrashRename => IoKind::TrashRename,
            Self::PhysicalClose => IoKind::PhysicalClose,
        }
    }

    fn inline_point(self) -> &'static str {
        match self {
            Self::ColdOpen => fault_points::COLD_OPEN_INLINE,
            Self::FullCheckpoint => fault_points::FULL_CHECKPOINT_INLINE,
            Self::TrashRename => fault_points::TRASH_RENAME_INLINE,
            Self::PhysicalClose => fault_points::PHYSICAL_CLOSE_INLINE,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TailScanPage {
    pub started: Instant,
    pub completed: Instant,
    pub entered_on_loop: bool,
    pub rows: usize,
    pub after_ordinal: u64,
    pub last_ordinal: u64,
    pub through_ordinal: u64,
}

static RECORDERS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());
static INSTALLED: AtomicUsize = AtomicUsize::new(0);
static NEXT_RECORDER: AtomicU64 = AtomicU64::new(0);

struct Registration {
    id: u64,
    scope: PathBuf,
    state: Arc<State>,
}

struct State {
    origin: Instant,
    loop_thread: Mutex<Option<ThreadId>>,
    callback_depth: AtomicUsize,
    appending: Mutex<Option<String>>,
    rows: Mutex<HashMap<String, RowStamps>>,
    observed_io: Mutex<Option<ObservedIo>>,
    held_io: Mutex<Vec<HeldIo>>,
    io: Mutex<Vec<IoReceipt>>,
    slow_opens: Mutex<Vec<serde_json::Value>>,
    replayed_rows: AtomicU64,
    loop_io: Mutex<LoopIoCounts>,
    sqlite_threads: Mutex<BTreeMap<&'static str, ThreadCounts>>,
    tail_scan: Mutex<Option<TailScanObserver>>,
}

struct ObservedIo {
    kind: IoKind,
    path: PathBuf,
    entered: SyncSender<Instant>,
}

struct HeldIo {
    id: u64,
    kind: IoKind,
    path: PathBuf,
    entered: Arc<Mutex<Option<Instant>>>,
}

static NEXT_HOLD: AtomicU64 = AtomicU64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCounts {
    on_loop: usize,
    off_loop: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopIoCounts {
    pub sqlite_on_loop: u64,
    pub lifecycle_sqlite_on_loop: u64,
    pub opens_on_loop: u64,
    pub closes_on_loop: u64,
    pub opens_in_callback: u64,
    pub closes_in_callback: u64,
    pub handle_drops_on_loop: u64,
}

#[derive(Default)]
pub struct RowStamps {
    pub admission: Option<Instant>,
    pub commit: Option<Instant>,
    pub registration: Option<Instant>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IoReceipt {
    pub kind: IoKind,
    pub entered_us: u64,
    pub completed_us: u64,
    pub success: bool,
    pub entered_on_loop: bool,
}

#[derive(Clone)]
pub struct Recorder {
    state: Arc<State>,
}

#[must_use = "dropping the registration stops recording its scope"]
pub struct RecorderRegistration {
    id: u64,
    recorder: Recorder,
}

impl std::ops::Deref for RecorderRegistration {
    type Target = Recorder;

    fn deref(&self) -> &Recorder {
        &self.recorder
    }
}

impl Recorder {
    pub fn install(scope: impl AsRef<Path>) -> RecorderRegistration {
        debug_assert!(
            scope.as_ref().is_absolute(),
            "a storage gate scope must be absolute"
        );
        let scope = normalized(scope.as_ref());
        let state = Arc::new(State {
            origin: Instant::now(),
            loop_thread: Mutex::default(),
            callback_depth: AtomicUsize::new(0),
            appending: Mutex::default(),
            rows: Mutex::default(),
            observed_io: Mutex::default(),
            held_io: Mutex::default(),
            io: Mutex::default(),
            slow_opens: Mutex::default(),
            replayed_rows: AtomicU64::new(0),
            loop_io: Mutex::default(),
            sqlite_threads: Mutex::default(),
            tail_scan: Mutex::default(),
        });
        let id = NEXT_RECORDER.fetch_add(1, Ordering::Relaxed);
        let mut recorders = lock(&RECORDERS);
        assert!(
            !recorders
                .iter()
                .any(|registered| registered.scope.starts_with(&scope)
                    || scope.starts_with(&registered.scope)),
            "a storage gate recorder already covers {scope:?} or a path around it"
        );
        recorders.push(Registration {
            id,
            scope,
            state: state.clone(),
        });
        INSTALLED.fetch_add(1, Ordering::Relaxed);
        RecorderRegistration {
            id,
            recorder: Self { state },
        }
    }

    pub fn covering(path: impl AsRef<Path>) -> Self {
        let path = normalized(path.as_ref());
        Self {
            state: by_path(&path)
                .unwrap_or_else(|| panic!("no storage gate recorder is installed for {path:?}")),
        }
    }

    pub fn mark_controller_loop(&self) -> ControllerLoopMarker {
        let current = thread::current().id();
        assert!(
            by_loop_thread(current).is_none(),
            "another storage gate recorder already marks this thread as its controller loop"
        );
        assert!(lock(&self.state.loop_thread).replace(current).is_none());
        ControllerLoopMarker {
            state: self.state.clone(),
        }
    }

    pub fn loop_io(&self) -> LoopIoCounts {
        *lock(&self.state.loop_io)
    }

    pub fn micros(&self, at: Instant) -> u64 {
        self.state.micros(at)
    }

    pub fn sqlite_threads(&self) -> BTreeMap<&'static str, ThreadCounts> {
        lock(&self.state.sqlite_threads).clone()
    }

    pub fn replayed_rows(&self) -> u64 {
        self.state.replayed_rows.load(Ordering::SeqCst)
    }

    pub fn observe_next_io(&self, path: PathBuf, kind: IoKind, entered: SyncSender<Instant>) {
        let mut observed = lock(&self.state.observed_io);
        assert!(
            observed.is_none(),
            "a previous storage gate observation did not reach SQLite"
        );
        *observed = Some(ObservedIo {
            kind,
            path: normalized(&path),
            entered,
        });
    }

    pub fn observe_next_tail_scan(
        &self,
        chat_id: &str,
        held: bool,
    ) -> LedgerResult<TailScanObservation> {
        let mut armed = lock(&self.state.tail_scan);
        if armed.as_ref().is_some_and(TailScanObserver::is_armed) {
            return Err("A tail scan is already armed".into());
        }
        let (observer, observation) =
            TailScanObserver::new(chat_id, held, Arc::downgrade(&self.state));
        *armed = Some(observer);
        Ok(observation)
    }

    pub fn take_rows(&self) -> HashMap<String, RowStamps> {
        std::mem::take(&mut *lock(&self.state.rows))
    }

    pub fn take_io(&self) -> Vec<IoReceipt> {
        std::mem::take(&mut *lock(&self.state.io))
    }

    pub fn take_slow_opens(&self) -> Vec<serde_json::Value> {
        std::mem::take(&mut *lock(&self.state.slow_opens))
    }
}

impl Drop for RecorderRegistration {
    fn drop(&mut self) {
        let mut recorders = lock(&RECORDERS);
        if let Some(index) = recorders
            .iter()
            .position(|registered| registered.id == self.id)
        {
            recorders.swap_remove(index);
            INSTALLED.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[must_use = "keep the marker for the mounted controller lifetime"]
pub struct ControllerLoopMarker {
    state: Arc<State>,
}

impl Drop for ControllerLoopMarker {
    fn drop(&mut self) {
        lock(&self.state.loop_thread).take();
    }
}

impl State {
    fn on_loop(&self) -> bool {
        *lock(&self.loop_thread) == Some(thread::current().id())
    }

    fn micros(&self, at: Instant) -> u64 {
        at.duration_since(self.origin)
            .as_micros()
            .try_into()
            .unwrap()
    }

    fn stamp(
        &self,
        id: &str,
        stamp: impl FnOnce(&mut RowStamps) -> &mut Option<Instant>,
        at: Instant,
    ) {
        let mut rows = lock(&self.rows);
        assert!(rows.len() < 16_384, "storage gate row inventory overflow");
        let slot = stamp(rows.entry(id.to_owned()).or_default());
        assert!(
            slot.replace(at).is_none(),
            "duplicate storage gate stamp for {id}"
        );
    }

    fn loop_count(&self, record: impl FnOnce(&mut LoopIoCounts)) {
        if self.on_loop() {
            record(&mut lock(&self.loop_io));
        }
    }

    fn in_callback(&self) -> bool {
        self.callback_depth.load(Ordering::SeqCst) > 0
    }
}

fn normalized(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(existing) {
            let mut normalized = PathBuf::from(without_verbatim_prefix(&canonical));
            normalized.extend(missing.iter().rev());
            return normalized;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn by_path(path: &Path) -> Option<Arc<State>> {
    if INSTALLED.load(Ordering::Relaxed) == 0 {
        return None;
    }
    lock(&RECORDERS)
        .iter()
        .find(|registered| path.starts_with(&registered.scope))
        .map(|registered| registered.state.clone())
}

fn by_loop_thread(thread: ThreadId) -> Option<Arc<State>> {
    if INSTALLED.load(Ordering::Relaxed) == 0 {
        return None;
    }
    lock(&RECORDERS)
        .iter()
        .find(|registered| *lock(&registered.state.loop_thread) == Some(thread))
        .map(|registered| registered.state.clone())
}

fn on_this_loop() -> Option<Arc<State>> {
    by_loop_thread(thread::current().id())
}

fn measured_id(row: &LedgerRow) -> Option<&str> {
    let LedgerRowData::Notice {
        detail: LedgerNoticeDetail::CliRow(detail),
        ..
    } = &row.data
    else {
        return None;
    };
    detail
        .client_message_id
        .starts_with(ROW_PREFIX)
        .then_some(detail.client_message_id.as_str())
}

pub(crate) fn sqlite_entry(point: &'static str, path: &Path) {
    if let Some(state) = by_path(path) {
        let on_loop = state.on_loop();
        let mut points = lock(&state.sqlite_threads);
        let counts = points.entry(point).or_default();
        if on_loop {
            counts.on_loop += 1;
        } else {
            counts.off_loop += 1;
        }
    }
}

pub(crate) fn sqlite_db_entry(point: &'static str, db: &rusqlite::Connection) {
    sqlite_entry(point, Path::new(db.path().unwrap_or_default()));
}

pub(crate) fn sqlite_entered() {
    if let Some(state) = on_this_loop() {
        state.loop_count(|counts| counts.sqlite_on_loop += 1);
    }
}

pub(crate) fn sqlite_open_started() {
    if let Some(state) = on_this_loop() {
        let in_callback = state.in_callback();
        state.loop_count(|counts| {
            counts.opens_on_loop += 1;
            counts.sqlite_on_loop += 1;
            counts.lifecycle_sqlite_on_loop += 1;
            counts.opens_in_callback += u64::from(in_callback);
        });
    }
}

pub(crate) fn sqlite_close_started() {
    if let Some(state) = on_this_loop() {
        let in_callback = state.in_callback();
        state.loop_count(|counts| {
            counts.closes_on_loop += 1;
            counts.sqlite_on_loop += 1;
            counts.lifecycle_sqlite_on_loop += 1;
            counts.closes_in_callback += u64::from(in_callback);
        });
    }
}

pub(crate) fn track_handle(db: &mut rusqlite::Connection) {
    if by_path(Path::new(db.path().unwrap_or_default())).is_none() && on_this_loop().is_none() {
        return;
    }
    db.trace_v2(
        rusqlite::trace::TraceEventCodes::SQLITE_TRACE_CLOSE,
        Some(|_: rusqlite::trace::TraceEvent<'_>| {
            if let Some(state) = on_this_loop() {
                state.loop_count(|counts| counts.handle_drops_on_loop += 1);
            }
        }),
    )
    .expect("register SQLite storage gate close trace");
}

pub(crate) fn slow_open(line: &str, path: &Path) {
    if let Some(state) = by_path(path)
        && let Some(payload) = line.strip_prefix("Slow ledger open ")
        && let Ok(value) = garcon_js::json::from_str(payload)
    {
        lock(&state.slow_opens).push(value);
    }
}

pub(crate) fn replayed(rows: usize, path: &Path) {
    if let Some(state) = by_path(path) {
        state.replayed_rows.fetch_add(rows as u64, Ordering::SeqCst);
    }
}

pub(crate) fn in_ledger_callback<T>(work: impl FnOnce() -> T) -> T {
    struct Leave(Option<Arc<State>>);
    impl Drop for Leave {
        fn drop(&mut self) {
            if let Some(state) = &self.0 {
                state.callback_depth.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
    let state = on_this_loop();
    if let Some(state) = &state {
        state.callback_depth.fetch_add(1, Ordering::SeqCst);
    }
    let _leave = Leave(state);
    work()
}

pub fn admission_start() -> Option<Instant> {
    on_this_loop().map(|_| Instant::now())
}

pub fn admitted(id: &str, started: Option<Instant>) {
    if let (Some(state), Some(started)) = (on_this_loop(), started)
        && id.starts_with(ROW_PREFIX)
    {
        state.stamp(id, |row| &mut row.admission, started);
    }
}

pub(crate) fn around_append(
    row: &LedgerRow,
    work: impl FnOnce() -> LedgerResult<()>,
) -> LedgerResult<()> {
    struct Appended(Arc<State>);
    impl Drop for Appended {
        fn drop(&mut self) {
            lock(&self.0.appending).take();
        }
    }
    let Some((state, id)) = on_this_loop().zip(measured_id(row)) else {
        return work();
    };
    *lock(&state.appending) = Some(id.to_owned());
    let _appended = Appended(state);
    work()
}

pub(crate) fn committed(db: &rusqlite::Connection) {
    if let Some(state) = on_this_loop() {
        let appending = lock(&state.appending).clone();
        if let Some(id) = appending {
            state.stamp(&id, |row| &mut row.commit, Instant::now());
        }
    }
    let path = Path::new(db.path().unwrap_or_default());
    test_fault::reach_blocking(fault_points::AFTER_COMMIT, path);
    #[cfg(unix)]
    garcon_base::process_test_gate::hold_at(path, "after-commit");
}

pub(crate) fn registered(rows: &[LedgerRow]) {
    if let Some(state) = on_this_loop() {
        let at = Instant::now();
        for id in rows.iter().filter_map(measured_id) {
            state.stamp(id, |row| &mut row.registration, at);
        }
    }
}

pub(crate) fn tail_scan(chat_id: &str, path: &Path) -> Option<TailScanObserver> {
    lock(&by_path(path)?.tail_scan).take_if(|probe| probe.chat_id == chat_id)
}

pub(crate) struct IoOperation {
    state: Option<Arc<State>>,
    kind: IoKind,
    started: Instant,
    entered_on_loop: bool,
}

impl IoOperation {
    pub(crate) fn finish(self, success: bool) {
        if let Some(state) = self.state {
            let completed = Instant::now();
            lock(&state.io).push(IoReceipt {
                kind: self.kind,
                entered_us: state.micros(self.started),
                completed_us: state.micros(completed),
                success,
                entered_on_loop: self.entered_on_loop,
            });
        }
    }
}

pub(crate) fn enter_io(kind: IoKind, path: &Path) -> IoOperation {
    if kind == IoKind::FullCheckpoint {
        sqlite_entry("fullCheckpoint", path);
        if let Some(state) = on_this_loop() {
            state.loop_count(|counts| {
                counts.sqlite_on_loop += 1;
                counts.lifecycle_sqlite_on_loop += 1;
            });
        }
    }
    let started = Instant::now();
    let state = by_path(path).filter(|state| {
        let mut held = lock(&state.held_io);
        if let Some(index) = held
            .iter()
            .position(|held| held.kind == kind && held.path == path)
        {
            lock(&held.remove(index).entered).replace(started);
            return true;
        }
        let mut observed = lock(&state.observed_io);
        if observed
            .as_ref()
            .is_some_and(|observed| observed.kind == kind && observed.path == path)
            && let Some(observed) = observed.take()
        {
            let _ = observed.entered.try_send(started);
            return true;
        }
        false
    });
    let _ = test_fault::reach_blocking(kind.hold_point(), path);
    IoOperation {
        entered_on_loop: state.as_ref().is_some_and(|state| state.on_loop()),
        state,
        kind,
        started,
    }
}

pub(crate) fn enter_db_io(kind: IoKind, db: &rusqlite::Connection) -> IoOperation {
    enter_io(kind, Path::new(db.path().unwrap_or_default()))
}

pub(crate) fn runs_inline(kind: InlineIoKind, path: &Path) -> bool {
    test_fault::reach_blocking(kind.inline_point(), path) == Reached::Fail
}

pub(crate) fn close_handle(
    db: rusqlite::Connection,
) -> Result<(), Box<(rusqlite::Connection, rusqlite::Error)>> {
    let path = PathBuf::from(db.path().unwrap_or_default());
    let inline = on_this_loop().is_none() && runs_inline(InlineIoKind::PhysicalClose, &path);
    if !inline {
        return close_sqlite_handle(db, &path);
    }
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    tokio::spawn(async move {
        let _ = send.send(close_sqlite_handle(db, &path));
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("physical close plant did not settle")
}

fn close_sqlite_handle(
    db: rusqlite::Connection,
    path: &Path,
) -> Result<(), Box<(rusqlite::Connection, rusqlite::Error)>> {
    let operation = enter_io(IoKind::PhysicalClose, path);
    sqlite_entry("closeHandle", path);
    let result = db.close();
    operation.finish(result.is_ok());
    result.map_err(Box::new)
}

#[must_use = "dropping the hold releases the SQLite operation"]
pub struct StorageIoHold {
    gate: Option<Gate>,
    inline: Option<Gate>,
    receipt: Option<(Arc<State>, u64)>,
    entered: Arc<Mutex<Option<Instant>>>,
}

impl Drop for StorageIoHold {
    fn drop(&mut self) {
        drop(self.gate.take());
        drop(self.inline.take());
        if let Some((state, id)) = self.receipt.take() {
            lock(&state.held_io).retain(|held| held.id != id);
        }
    }
}

fn want_receipt(
    kind: IoKind,
    path: &Path,
    entered: &Arc<Mutex<Option<Instant>>>,
) -> Option<(Arc<State>, u64)> {
    let state = by_path(path)?;
    let id = NEXT_HOLD.fetch_add(1, Ordering::Relaxed);
    lock(&state.held_io).push(HeldIo {
        id,
        kind,
        path: path.to_path_buf(),
        entered: entered.clone(),
    });
    Some((state, id))
}

impl StorageIoHold {
    pub async fn entered(&mut self) -> LedgerResult<Instant> {
        self.gate
            .as_mut()
            .ok_or("Storage hold was already released")?
            .entered()
            .await;
        Ok(lock(&self.entered).unwrap_or_else(Instant::now))
    }

    pub fn release(mut self) {
        if let Some(gate) = self.gate.take() {
            gate.release();
        }
    }
}

fn receipt_before_hold(kind: IoKind, path: &Path) -> StorageIoHold {
    let entered = Arc::default();
    StorageIoHold {
        gate: None,
        inline: None,
        receipt: want_receipt(kind, path, &entered),
        entered,
    }
}

pub fn hold_io_for_test(kind: IoKind, path: PathBuf) -> LedgerResult<StorageIoHold> {
    let path = normalized(&path);
    let mut hold = receipt_before_hold(kind, &path);
    hold.gate = Some(test_fault::hold(kind.hold_point(), &path));
    Ok(hold)
}

pub(crate) fn hold_io_on_loop_for_test(
    kind: InlineIoKind,
    path: PathBuf,
) -> LedgerResult<StorageIoHold> {
    let path = normalized(&path);
    let mut hold = receipt_before_hold(kind.io_kind(), &path);
    let inline_path = match kind {
        InlineIoKind::ColdOpen => path.parent().unwrap_or(&path),
        _ => &path,
    };
    hold.inline = Some(test_fault::fail(kind.inline_point(), inline_path));
    hold.gate = Some(test_fault::hold(kind.io_kind().hold_point(), &path));
    Ok(hold)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingSet {
    pub rss_bytes: u64,
    pub peak_rss_bytes: u64,
}

#[cfg(target_os = "linux")]
pub fn working_set() -> std::io::Result<WorkingSet> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let bytes = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .map(|kib| kib * 1024)
            .ok_or_else(|| std::io::Error::other(format!("{name} missing in /proc/self/status")))
    };
    Ok(WorkingSet {
        rss_bytes: bytes("VmRSS:")?,
        peak_rss_bytes: bytes("VmHWM:")?,
    })
}

#[cfg(windows)]
pub fn working_set() -> std::io::Result<WorkingSet> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the pseudo-handle is valid and the output points to cb writable bytes.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(WorkingSet {
        rss_bytes: counters.WorkingSetSize as u64,
        peak_rss_bytes: counters.PeakWorkingSetSize as u64,
    })
}
