//! Opt-in timing receipts shared by the controller storage decision gate.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        mpsc::{Receiver, SyncSender},
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData},
    sqlite_operations::LedgerResult,
};

pub const ROW_PREFIX: &str = "storage-gate-";
static RECORDER: OnceLock<Recorder> = OnceLock::new();
thread_local! {
    static APPEND: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub struct Recorder {
    origin: Instant,
    loop_thread: ThreadId,
    inline_control: Option<IoKind>,
    rows: Mutex<HashMap<String, RowStamps>>,
    armed: Mutex<Option<ArmedIo>>,
    io: Mutex<Vec<IoReceipt>>,
    slow_opens: Mutex<Vec<serde_json::Value>>,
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
    EvictionClose,
    ExplicitClose,
    WarmWriter,
    BulkStage,
}

struct ArmedIo {
    path: PathBuf,
    kind: IoKind,
    held: bool,
    entered: SyncSender<Instant>,
    forced_inline: bool,
    release: Option<Receiver<()>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IoReceipt {
    pub kind: IoKind,
    pub entered_us: u64,
    pub completed_us: u64,
    pub success: bool,
    pub entered_on_loop: bool,
    pub forced_inline: bool,
}

pub struct IoOperation {
    recorder: &'static Recorder,
    kind: IoKind,
    started: Instant,
    entered_on_loop: bool,
    forced_inline: bool,
}

impl Recorder {
    pub fn install() -> &'static Self {
        let inline_control = match std::env::var("GARCON_GATE_INLINE_CONTROL").as_deref() {
            Ok("cold_open") => Some(IoKind::ColdOpen),
            Ok("full_checkpoint") => Some(IoKind::FullCheckpoint),
            Ok("eviction_close") => Some(IoKind::EvictionClose),
            Ok("explicit_close") => Some(IoKind::ExplicitClose),
            Ok("bulk_stage") => Some(IoKind::BulkStage),
            Err(std::env::VarError::NotPresent) => None,
            value => panic!("unknown inline storage control: {value:?}"),
        };
        assert!(
            RECORDER
                .set(Self {
                    origin: Instant::now(),
                    loop_thread: thread::current().id(),
                    inline_control,
                    rows: Mutex::default(),
                    armed: Mutex::default(),
                    io: Mutex::default(),
                    slow_opens: Mutex::default(),
                    sqlite_threads: Mutex::default(),
                    append_observer: OnceLock::new(),
                })
                .is_ok(),
            "storage gate recorder is already installed"
        );
        RECORDER.get().unwrap()
    }

    pub fn micros(&self, at: Instant) -> u64 {
        at.duration_since(self.origin)
            .as_micros()
            .try_into()
            .unwrap()
    }

    pub fn inline_control(&self) -> Option<IoKind> {
        self.inline_control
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
        thread::current().id() == self.loop_thread
    }

    fn tracks_row(&self, id: &str) -> bool {
        id.starts_with(ROW_PREFIX) || (self.observes_appends() && id.starts_with("held-"))
    }

    pub fn arm(
        &self,
        path: PathBuf,
        kind: IoKind,
        held: bool,
        entered: SyncSender<Instant>,
        release: Option<Receiver<()>>,
    ) {
        let mut armed = self.armed.lock().unwrap();
        assert!(
            armed.is_none(),
            "a previous storage gate did not reach SQLite"
        );
        *armed = Some(ArmedIo {
            path,
            kind,
            held,
            entered,
            forced_inline: false,
            release,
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
        if thread::current().id() == recorder.loop_thread {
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

pub(crate) fn enter_io(kind: IoKind, db: &rusqlite::Connection) -> Option<IoOperation> {
    let recorder = RECORDER.get()?;
    let path = Path::new(db.path()?);
    let mut armed = recorder.armed.lock().unwrap();
    if !armed
        .as_ref()
        .is_some_and(|armed| armed.kind == kind && armed.path == path)
    {
        return None;
    }
    let started = Instant::now();
    let target = armed.take().unwrap();
    drop(armed);
    let _ = target.entered.try_send(started);
    if let Some(release) = target.release {
        release
            .recv_timeout(Duration::from_secs(10))
            .expect("storage hold was not released");
    }
    Some(IoOperation {
        recorder,
        kind,
        started,
        entered_on_loop: thread::current().id() == recorder.loop_thread,
        forced_inline: target.forced_inline,
    })
}

/// Selects the inline branch at the serving dispatcher for the armed operation only.
pub fn force_inline(kind: IoKind, path: &Path) -> bool {
    let Some(recorder) = RECORDER
        .get()
        .filter(|recorder| recorder.inline_control == Some(kind))
    else {
        return false;
    };
    let mut armed = recorder.armed.lock().unwrap();
    let Some(armed) = armed
        .as_mut()
        .filter(|armed| armed.held && armed.kind == kind && armed.path == path)
    else {
        return false;
    };
    armed.forced_inline = true;
    true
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
            forced_inline: self.forced_inline,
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
