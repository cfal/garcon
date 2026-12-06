//! Opt-in timing receipts shared by the controller storage decision gate.

mod tail_scan;

pub(crate) use tail_scan::TailScanObserver;
pub use tail_scan::{TailScanContinuation, TailScanEntry, TailScanObservation, TailScanPage};

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    marker::PhantomData,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::sync::oneshot;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData},
    sqlite_operations::LedgerResult,
};

pub const ROW_PREFIX: &str = "storage-gate-";
static RECORDER: OnceLock<Recorder> = OnceLock::new();
thread_local! {
    static APPEND: RefCell<Option<String>> = const { RefCell::new(None) };
    static CONTROLLER_LOOP: Cell<bool> = const { Cell::new(false) };
    static LEDGER_CALLBACK: Cell<bool> = const { Cell::new(false) };
}

pub struct Recorder {
    origin: Instant,
    rows: Mutex<HashMap<String, RowStamps>>,
    armed: Mutex<Option<ArmedIo>>,
    io: Mutex<Vec<IoReceipt>>,
    slow_opens: Mutex<Vec<serde_json::Value>>,
    loop_io: Mutex<LoopIoCounts>,
    sqlite_threads: Mutex<BTreeMap<&'static str, ThreadCounts>>,
    append_observer: OnceLock<AppendObserver>,
}

type AppendObserver = fn(
    &rusqlite::Connection,
    &Recorder,
    &mut dyn FnMut() -> LedgerResult<()>,
) -> (LedgerResult<()>, serde_json::Value);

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

#[must_use = "keep the marker for the mounted controller lifetime"]
pub struct ControllerLoopMarker(PhantomData<Rc<()>>);

impl Drop for ControllerLoopMarker {
    fn drop(&mut self) {
        CONTROLLER_LOOP.with(|flag| flag.set(false));
    }
}

pub fn in_ledger_callback<T>(work: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LEDGER_CALLBACK.with(|flag| flag.set(self.0));
        }
    }
    let _restore = Restore(LEDGER_CALLBACK.with(|flag| flag.replace(true)));
    work()
}

#[derive(Default)]
pub struct RowStamps {
    pub admission: Option<Instant>,
    pub commit_start: Option<Instant>,
    pub commit: Option<Instant>,
    pub registration: Option<Instant>,
    pub checkpoint_trace: Option<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IoKind {
    ColdOpen,
    FullCheckpoint,
    PhysicalClose,
    TrashRename,
    ActivityBetweenPages,
    EvictionClose,
    ExplicitClose,
    WarmWriter,
    BulkStage,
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
}

struct ArmedIo {
    path: PathBuf,
    kind: IoKind,
    signal: IoSignal,
}

enum IoSignal {
    Observe {
        entered: SyncSender<Instant>,
        release: Option<mpsc::Receiver<()>>,
    },
    Hold {
        id: Arc<()>,
        entered: oneshot::Sender<Instant>,
        release: mpsc::Receiver<()>,
        inline: bool,
    },
}

#[must_use = "dropping the hold releases the SQLite operation"]
pub struct StorageIoHold {
    recorder: &'static Recorder,
    id: Arc<()>,
    entered: Option<oneshot::Receiver<Instant>>,
    release: mpsc::Sender<()>,
}

impl Drop for StorageIoHold {
    fn drop(&mut self) {
        let mut armed = self.recorder.armed.lock().unwrap();
        if matches!(armed.as_ref().map(|armed| &armed.signal), Some(IoSignal::Hold { id, .. }) if Arc::ptr_eq(id, &self.id))
        {
            armed.take();
        }
    }
}

impl StorageIoHold {
    pub async fn entered(&mut self) -> LedgerResult<Instant> {
        Ok(self
            .entered
            .take()
            .ok_or("Storage hold receipt already consumed")?
            .await?)
    }

    pub fn release(self) {
        let _ = self.release.send(());
    }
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

pub struct IoOperation {
    recorder: &'static Recorder,
    kind: IoKind,
    started: Instant,
    entered_on_loop: bool,
}

impl Recorder {
    pub fn install() -> &'static Self {
        assert!(
            RECORDER.set(Self::new()).is_ok(),
            "storage gate recorder is already installed"
        );
        RECORDER.get().unwrap()
    }

    pub fn shared() -> &'static Self {
        RECORDER.get_or_init(Self::new)
    }

    fn new() -> Self {
        Self {
            origin: Instant::now(),
            rows: Mutex::default(),
            armed: Mutex::default(),
            io: Mutex::default(),
            slow_opens: Mutex::default(),
            loop_io: Mutex::default(),
            sqlite_threads: Mutex::default(),
            append_observer: OnceLock::new(),
        }
    }

    pub fn mark_controller_loop(&self) -> ControllerLoopMarker {
        assert!(!CONTROLLER_LOOP.with(|flag| flag.replace(true)));
        ControllerLoopMarker(PhantomData)
    }

    pub fn loop_io(&self) -> LoopIoCounts {
        *self.loop_io.lock().unwrap()
    }

    pub fn micros(&self, at: Instant) -> u64 {
        at.duration_since(self.origin)
            .as_micros()
            .try_into()
            .unwrap()
    }

    pub fn sqlite_threads(&self) -> BTreeMap<&'static str, ThreadCounts> {
        self.sqlite_threads.lock().unwrap().clone()
    }

    pub fn observe_appends(&self, observer: AppendObserver) {
        assert!(self.append_observer.set(observer).is_ok());
    }

    pub fn observes_appends(&self) -> bool {
        self.append_observer.get().is_some()
    }

    pub fn on_loop(&self) -> bool {
        CONTROLLER_LOOP.with(Cell::get)
    }

    fn tracks_row(&self, id: &str) -> bool {
        id.starts_with(ROW_PREFIX) || (self.observes_appends() && id.starts_with("held-"))
    }

    pub fn arm(&self, path: PathBuf, kind: IoKind, entered: SyncSender<Instant>) {
        self.arm_baseline(path, kind, entered, None);
    }

    pub fn arm_baseline(
        &self,
        path: PathBuf,
        kind: IoKind,
        entered: SyncSender<Instant>,
        release: Option<mpsc::Receiver<()>>,
    ) {
        let mut armed = self.armed.lock().unwrap();
        assert!(
            armed.is_none(),
            "a previous storage gate did not reach SQLite"
        );
        *armed = Some(ArmedIo {
            path,
            kind,
            signal: IoSignal::Observe { entered, release },
        });
    }

    pub fn take_rows(&self) -> HashMap<String, RowStamps> {
        std::mem::take(&mut *self.rows.lock().unwrap())
    }

    pub fn take_io(&self) -> Vec<IoReceipt> {
        std::mem::take(&mut *self.io.lock().unwrap())
    }

    pub fn take_slow_opens(&self) -> Vec<serde_json::Value> {
        std::mem::take(&mut *self.slow_opens.lock().unwrap())
    }

    fn stamp(
        &self,
        id: &str,
        stamp: impl FnOnce(&mut RowStamps) -> &mut Option<Instant>,
        at: Instant,
    ) {
        let mut rows = self.rows.lock().unwrap();
        assert!(rows.len() < 16_384, "storage gate row inventory overflow");
        let slot = stamp(rows.entry(id.to_owned()).or_default());
        assert!(
            slot.replace(at).is_none(),
            "duplicate storage gate stamp for {id}"
        );
    }
}

pub(crate) fn sqlite_entry(point: &'static str) {
    if let Some(recorder) = RECORDER.get() {
        let mut points = recorder.sqlite_threads.lock().unwrap();
        let counts = points.entry(point).or_default();
        if recorder.on_loop() {
            counts.on_loop += 1;
        } else {
            counts.off_loop += 1;
        }
    }
}

fn measured_id<'a>(recorder: &Recorder, row: &'a LedgerRow) -> Option<&'a str> {
    let LedgerRowData::Notice {
        detail: LedgerNoticeDetail::CliRow(detail),
        ..
    } = &row.data
    else {
        return None;
    };
    recorder
        .tracks_row(&detail.client_message_id)
        .then_some(&detail.client_message_id)
}

pub fn admission_start() -> Option<Instant> {
    RECORDER.get().map(|_| Instant::now())
}

pub fn admitted(id: &str, started: Option<Instant>) {
    if let (Some(recorder), Some(started)) = (RECORDER.get(), started)
        && recorder.tracks_row(id)
    {
        recorder.stamp(id, |row| &mut row.admission, started);
    }
}

pub(crate) fn around_append(
    db: &rusqlite::Connection,
    row: &LedgerRow,
    mut work: impl FnMut() -> LedgerResult<()>,
) -> LedgerResult<()> {
    let Some((recorder, id)) = RECORDER
        .get()
        .and_then(|recorder| measured_id(recorder, row).map(|id| (recorder, id)))
    else {
        return work();
    };
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            APPEND.with(|context| *context.borrow_mut() = None);
        }
    }
    APPEND.with(|context| {
        assert!(context.borrow_mut().replace(id.to_owned()).is_none());
    });
    let _reset = Reset;
    if let Some(observer) = recorder.append_observer.get() {
        let (result, receipt) = observer(db, recorder, &mut work);
        let mut rows = recorder.rows.lock().unwrap();
        assert!(
            rows.entry(id.to_owned())
                .or_default()
                .checkpoint_trace
                .replace(receipt)
                .is_none()
        );
        result
    } else {
        work()
    }
}

pub(crate) fn commit_started() {
    if let Some(recorder) = RECORDER
        .get()
        .filter(|recorder| recorder.observes_appends())
    {
        APPEND.with(|context| {
            if let Some(id) = context.borrow().as_deref() {
                recorder.stamp(id, |row| &mut row.commit_start, Instant::now());
            }
        });
    }
}

pub(crate) fn committed() {
    if let Some(recorder) = RECORDER.get() {
        APPEND.with(|context| {
            if let Some(id) = context.borrow().as_deref() {
                recorder.stamp(id, |row| &mut row.commit, Instant::now());
            }
        });
    }
}

pub(crate) fn registered(rows: &[LedgerRow]) {
    if let Some(recorder) = RECORDER.get() {
        let at = Instant::now();
        for id in rows.iter().filter_map(|row| measured_id(recorder, row)) {
            recorder.stamp(id, |row| &mut row.registration, at);
        }
    }
}

pub(crate) fn slow_open(line: &str) {
    if let Some(recorder) = RECORDER.get()
        && let Some(payload) = line.strip_prefix("Slow ledger open ")
        && let Ok(value) = garcon_js::json::from_str(payload)
    {
        recorder.slow_opens.lock().unwrap().push(value);
    }
}

pub fn hold_io_for_test(kind: IoKind, path: PathBuf) -> LedgerResult<StorageIoHold> {
    hold_io(kind, path, false)
}

pub(crate) fn hold_io_on_loop_for_test(
    kind: InlineIoKind,
    path: PathBuf,
) -> LedgerResult<StorageIoHold> {
    hold_io(kind.io_kind(), path, true)
}

fn hold_io(kind: IoKind, path: PathBuf, inline: bool) -> LedgerResult<StorageIoHold> {
    let recorder = RECORDER
        .get()
        .ok_or("Storage gate recorder is not installed")?;
    let mut armed = recorder.armed.lock().unwrap();
    if armed.is_some() {
        return Err("A previous storage gate hold has not entered SQLite".into());
    }
    let (entered, receive) = oneshot::channel();
    let (release, wait) = mpsc::channel();
    let id = Arc::new(());
    *armed = Some(ArmedIo {
        path,
        kind,
        signal: IoSignal::Hold {
            id: id.clone(),
            entered,
            release: wait,
            inline,
        },
    });
    Ok(StorageIoHold {
        recorder,
        id,
        entered: Some(receive),
        release,
    })
}

/// Chooses placement without consuming the hold. The physical entry consumes it.
pub(crate) fn is_inline_io_armed(kind: InlineIoKind, path: &Path) -> bool {
    RECORDER.get().is_some_and(|recorder| {
        recorder
            .armed
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|armed| {
                armed.kind == kind.io_kind()
                    && armed.path == path
                    && matches!(&armed.signal, IoSignal::Hold { inline: true, .. })
            })
    })
}

pub(crate) fn force_physical_close_inline(db: &rusqlite::Connection) -> bool {
    !CONTROLLER_LOOP.with(Cell::get)
        && db
            .path()
            .is_some_and(|path| is_inline_io_armed(InlineIoKind::PhysicalClose, Path::new(path)))
}

fn loop_count(record: impl FnOnce(&mut LoopIoCounts)) {
    if let Some(recorder) = RECORDER.get()
        && CONTROLLER_LOOP.with(Cell::get)
    {
        record(&mut recorder.loop_io.lock().unwrap());
    }
}

pub fn sqlite_entered() {
    loop_count(|counts| counts.sqlite_on_loop += 1);
}

pub fn sqlite_open_started() {
    loop_count(|counts| {
        counts.opens_on_loop += 1;
        counts.sqlite_on_loop += 1;
        counts.lifecycle_sqlite_on_loop += 1;
        counts.opens_in_callback += u64::from(LEDGER_CALLBACK.with(Cell::get));
    });
}

pub fn sqlite_close_started() {
    loop_count(|counts| {
        counts.closes_on_loop += 1;
        counts.sqlite_on_loop += 1;
        counts.lifecycle_sqlite_on_loop += 1;
        counts.closes_in_callback += u64::from(LEDGER_CALLBACK.with(Cell::get));
    });
}

pub fn track_handle(db: &mut rusqlite::Connection) {
    if RECORDER.get().is_none() {
        return;
    }
    db.trace_v2(
        rusqlite::trace::TraceEventCodes::SQLITE_TRACE_CLOSE,
        Some(|_: rusqlite::trace::TraceEvent<'_>| {
            loop_count(|counts| counts.handle_drops_on_loop += 1);
        }),
    )
    .expect("register SQLite storage gate close trace");
}

pub(crate) fn enter_io(kind: IoKind, db: &rusqlite::Connection) -> Option<IoOperation> {
    if kind == IoKind::FullCheckpoint {
        sqlite_entry("fullCheckpoint");
        loop_count(|counts| {
            counts.sqlite_on_loop += 1;
            counts.lifecycle_sqlite_on_loop += 1;
        });
    }
    enter_path_io(kind, Path::new(db.path()?))
}

pub(crate) fn enter_path_io(kind: IoKind, path: &Path) -> Option<IoOperation> {
    let recorder = RECORDER.get()?;
    let mut armed = recorder.armed.lock().unwrap();
    if !armed
        .as_ref()
        .is_some_and(|armed| armed.kind == kind && armed.path == path)
    {
        return None;
    }
    let started = Instant::now();
    let signal = armed.take().unwrap().signal;
    drop(armed);
    match signal {
        IoSignal::Observe { entered, release } => {
            let _ = entered.try_send(started);
            if let Some(release) = release {
                release
                    .recv_timeout(Duration::from_secs(10))
                    .expect("storage hold was not released");
            }
        }
        IoSignal::Hold {
            entered, release, ..
        } => {
            if entered.send(started).is_ok() {
                let _ = release.recv();
            }
        }
    }
    Some(IoOperation {
        recorder,
        kind,
        started,
        entered_on_loop: CONTROLLER_LOOP.with(Cell::get),
    })
}

impl IoOperation {
    pub(crate) fn finish(self, success: bool) {
        let completed = Instant::now();
        self.recorder.io.lock().unwrap().push(IoReceipt {
            kind: self.kind,
            entered_us: self.recorder.micros(self.started),
            completed_us: self.recorder.micros(completed),
            success,
            entered_on_loop: self.entered_on_loop,
        });
    }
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
