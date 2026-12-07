use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    future::Future,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::poll;
use garcon_base::event_loop_stalls::STALL_REPORT_THRESHOLD_MS;
use serde_json::Value;
use tokio::{
    runtime::Builder,
    sync::oneshot,
    task::LocalSet,
    time::{sleep, timeout},
};

use super::*;
use crate::connection_setup::{OpenObserver, ShippingObserver};

const CHAT: &str = "synthetic-chat";
const WAIT: Duration = Duration::from_secs(10);
const STILL: Duration = Duration::from_millis(300);
// Held well past the slow-open report threshold.
const HELD_PRAGMA: Duration = Duration::from_millis(750);

type Report = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub(super) struct Probes {
    gates: Mutex<HashMap<String, Gate>>,
    report: Mutex<Option<Report>>,
    submitted: AtomicUsize,
    close_panic: AtomicBool,
    close_hold: Mutex<Option<Gate>>,
}

pub(super) struct OpenProbes {
    gate: Option<Gate>,
    report: Option<Report>,
}

pub(super) struct Gate {
    entered: oneshot::Sender<()>,
    release: Option<mpsc::Receiver<()>>,
    panic: bool,
}

struct Hold {
    entered: oneshot::Receiver<()>,
    release: mpsc::Sender<()>,
}

impl Probes {
    pub(super) fn for_open(&self, chat_id: &str) -> OpenProbes {
        OpenProbes {
            gate: self.gates.lock().unwrap().remove(chat_id),
            report: self.report.lock().unwrap().clone(),
        }
    }

    pub(super) fn submitted(&self) {
        self.submitted.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn take_close_panic(&self) -> bool {
        self.close_panic.swap(false, Ordering::SeqCst)
    }

    pub(super) fn take_close_hold(&self) -> Option<Gate> {
        self.close_hold.lock().unwrap().take()
    }
}

impl OpenObserver for OpenProbes {
    // Each probe runs before the shipping hook, so tests of this crate and the
    // controller's see the same storage gate instrumentation.
    fn around_journal_mode(
        &mut self,
        db: &rusqlite::Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        if let Some(gate) = self.gate.take() {
            gate.hold();
        }
        ShippingObserver.around_journal_mode(db, run)
    }

    fn slow_open(&mut self, line: &str) {
        if let Some(report) = &self.report {
            report(line);
        }
        ShippingObserver.slow_open(line);
    }
}

impl Gate {
    fn held(panic: bool) -> (Self, Hold) {
        let (entered_tx, entered) = oneshot::channel();
        let (release, release_rx) = mpsc::channel();
        let gate = Self {
            entered: entered_tx,
            release: Some(release_rx),
            panic,
        };
        (gate, Hold { entered, release })
    }

    // A dropped `Hold` releases the gate, so a failing test never strands
    // a blocking thread.
    pub(super) fn hold(self) {
        let _ = self.entered.send(());
        if let Some(release) = self.release {
            let _ = release.recv();
        }
        assert!(!self.panic, "planted ledger open panic");
    }
}

impl Hold {
    async fn entered(&mut self) {
        timeout(WAIT, &mut self.entered).await.unwrap().unwrap();
    }

    fn release(&self) {
        self.release.send(()).unwrap();
    }
}

impl LedgerOpener {
    fn hold_next_open(&self, chat_id: &str) -> Hold {
        self.gate_next_open(chat_id, false)
    }

    fn panic_in_next_open(&self, chat_id: &str) -> Hold {
        self.gate_next_open(chat_id, true)
    }

    fn gate_next_open(&self, chat_id: &str, panic: bool) -> Hold {
        let (gate, hold) = Gate::held(panic);
        self.install_gate(chat_id, gate);
        hold
    }

    // Signals when the next open reaches its journal-mode pragma, without holding it.
    fn observe_next_open(&self, chat_id: &str) -> oneshot::Receiver<()> {
        let (entered_tx, entered) = oneshot::channel();
        self.install_gate(
            chat_id,
            Gate {
                entered: entered_tx,
                release: None,
                panic: false,
            },
        );
        entered
    }

    fn install_gate(&self, chat_id: &str, gate: Gate) {
        assert!(
            self.probes
                .gates
                .lock()
                .unwrap()
                .insert(chat_id.into(), gate)
                .is_none()
        );
    }

    fn report_slow_opens_to(&self, report: Report) {
        *self.probes.report.lock().unwrap() = Some(report);
    }

    fn submitted_opens(&self) -> usize {
        self.probes.submitted.load(Ordering::SeqCst)
    }

    pub(crate) fn panic_in_next_close(&self) {
        self.probes.close_panic.store(true, Ordering::SeqCst);
    }

    // Holds the next close a drain retries, before SQLite is called.
    fn hold_next_close(&self) -> Hold {
        let (gate, hold) = Gate::held(false);
        assert!(
            self.probes
                .close_hold
                .lock()
                .unwrap()
                .replace(gate)
                .is_none()
        );
        hold
    }
}

/// Stands in for the store: records every outcome and keeps installed entries.
#[derive(Default)]
struct Installer {
    unwanted: Cell<bool>,
    stale: Cell<bool>,
    // Leaves a statement unfinalized on each stale entry, so SQLite refuses its close.
    block_stale_close: Cell<bool>,
    blocking_statement: Cell<Option<Statement>>,
    open_failures: RefCell<Vec<OpenFailure>>,
    close_failures: RefCell<Vec<OpenFailure>>,
    watched: RefCell<Option<OpenFlight>>,
    settled_before_complete: Cell<bool>,
    outcomes: RefCell<Vec<&'static str>>,
    entries: RefCell<Vec<ConnectionEntry>>,
    completed: tokio::sync::Notify,
}

impl OpenInstaller for Installer {
    fn wants(&self, _: OpenTicket, _: &LedgerKey) -> bool {
        !self.unwanted.get()
    }

    fn stale_close_failed(&self, _: OpenTicket, key: &LedgerKey, failure: &OpenFailure) {
        assert_eq!(key.incarnation, incarnation());
        self.close_failures.borrow_mut().push(failure.clone());
    }

    fn complete(&self, _: OpenTicket, key: &LedgerKey, outcome: OpenOutcome) -> InstallOutcome {
        assert_eq!(key.incarnation, incarnation());
        if let Some(flight) = self.watched.borrow().as_ref() {
            self.settled_before_complete
                .set(self.settled_before_complete.get() || flight.is_settled());
        }
        let kind = match &outcome {
            OpenOutcome::Opened(_) => "opened",
            OpenOutcome::Missing => "missing",
            OpenOutcome::ProbeFailed(_) => "probe-failed",
            OpenOutcome::Failed(failure) => {
                self.open_failures.borrow_mut().push(failure.clone());
                "failed"
            }
            OpenOutcome::Abandoned => "abandoned",
        };
        self.outcomes.borrow_mut().push(kind);
        self.completed.notify_waiters();
        match outcome {
            OpenOutcome::Opened(entry) if self.stale.get() => {
                if self.block_stale_close.get() {
                    self.blocking_statement
                        .set(Some(Statement::prepare(&entry.db)));
                }
                InstallOutcome::Stale(Some(entry))
            }
            OpenOutcome::Opened(entry) => {
                self.entries.borrow_mut().push(entry);
                InstallOutcome::Accepted
            }
            _ if self.stale.get() => InstallOutcome::Stale(None),
            _ => InstallOutcome::Accepted,
        }
    }
}

/// A raw statement left unfinalized, which makes SQLite refuse to close its
/// connection until it is finalized.
struct Statement(*mut rusqlite::ffi::sqlite3_stmt);

impl Statement {
    fn prepare(db: &rusqlite::Connection) -> Self {
        let mut statement = std::ptr::null_mut();
        // SAFETY: the connection is open and outlives this call; SQLite writes
        // a statement handle that stays valid until it is finalized.
        let code = unsafe {
            rusqlite::ffi::sqlite3_prepare_v2(
                db.handle(),
                c"SELECT 1".as_ptr(),
                -1,
                &mut statement,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(code, rusqlite::ffi::SQLITE_OK);
        Self(statement)
    }

    /// Finalizes the statement. Its connection must still be open.
    fn finalize(self) {
        // SAFETY: the statement was prepared above and is finalized once.
        unsafe { rusqlite::ffi::sqlite3_finalize(self.0) };
    }
}

impl Installer {
    fn take_entry(&self) -> ConnectionEntry {
        self.entries.borrow_mut().pop().expect("an installed entry")
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.outcomes.borrow().clone()
    }

    async fn close_all(&self, opener: &Rc<LedgerOpener>) {
        let entries: Vec<_> = self.entries.borrow_mut().drain(..).collect();
        for entry in entries {
            close_entry(opener, entry).await;
        }
    }
}

/// Closes `entry` through the opener and requires SQLite to release it.
async fn close_entry(opener: &Rc<LedgerOpener>, entry: ConnectionEntry) {
    let chat_id = entry.chat_id.clone();
    let outcome = timeout(WAIT, opener.close_off_loop(key(&chat_id), entry).outcome())
        .await
        .unwrap();
    assert!(
        matches!(outcome, CloseOutcome::Closed),
        "{}",
        describe(&outcome)
    );
}

fn describe(outcome: &CloseOutcome) -> String {
    match outcome {
        CloseOutcome::Closed => "closed".into(),
        CloseOutcome::ClosedCheckpointFailed(failure) => format!("checkpoint failed: {failure}"),
        CloseOutcome::CloseFailed { failure, .. } => format!("close failed: {failure}"),
        CloseOutcome::Lost(failure) => format!("lost: {failure}"),
    }
}

fn on_both_runtimes<F: Future<Output = ()>>(case: impl Fn() -> F) {
    let runtimes = [
        Builder::new_current_thread().enable_all().build().unwrap(),
        Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap(),
    ];
    for runtime in runtimes {
        runtime.block_on(LocalSet::new().run_until(case()));
    }
}

/// The process-wide storage gate recorder, whose loop counters observe SQLite
/// opens, closes and handle destruction on a thread marked as the loop. The
/// counters are shared by the whole process, so a test that drives lifecycle
/// work on a marked loop of its own runs in a child process.
#[cfg(feature = "test-support")]
fn storage_gate() -> &'static crate::storage_gate::Recorder {
    crate::storage_gate::Recorder::shared()
}

#[cfg(feature = "test-support")]
fn loop_lifecycle(counts: crate::storage_gate::LoopIoCounts) -> [u64; 3] {
    [
        counts.opens_on_loop,
        counts.closes_on_loop,
        counts.handle_drops_on_loop,
    ]
}

fn incarnation() -> ChatIncarnation {
    ChatIncarnation::new("synthetic-incarnation")
}

fn key(chat_id: &str) -> LedgerKey {
    LedgerKey {
        epoch: 1,
        chat_id: chat_id.into(),
        incarnation: incarnation(),
    }
}

fn opener(root: &tempfile::TempDir) -> Rc<LedgerOpener> {
    LedgerOpener::new(root.path().to_str().unwrap(), LedgerSynchronous::Normal).unwrap()
}

fn start(
    opener: &Rc<LedgerOpener>,
    chat_id: &str,
    mode: OpenMode,
    installer: &Rc<Installer>,
) -> OpenFlight {
    opener
        .start(key(chat_id), mode, HashSet::new(), installer.clone())
        .unwrap()
}

async fn settle(flight: &OpenFlight) -> FlightResult {
    timeout(WAIT, flight.settled()).await.unwrap()
}

async fn drain_clean(opener: &LedgerOpener) {
    let outcome = timeout(WAIT, opener.drain()).await.unwrap();
    assert!(matches!(outcome, DrainOutcome::Clean), "{outcome:?}");
}

/// Drains again, as a retried shutdown does, and requires the same report.
async fn assert_drains_retained_again(opener: &LedgerOpener, first: &[RetainedConnection]) {
    let again = timeout(WAIT, opener.drain()).await.unwrap();
    let DrainOutcome::Retained(retained) = &again else {
        panic!("a repeated drain reported {again:?}");
    };
    assert_eq!(retained.len(), first.len());
    for (later, earlier) in retained.iter().zip(first) {
        assert_eq!((&later.key, later.handle), (&earlier.key, earlier.handle));
        assert!(later.failure.is_same_failure(&earlier.failure));
    }
}

fn ledger_path(root: &Path, chat_id: &str) -> PathBuf {
    root.join(chat_id).join("ledger.sqlite")
}

/// Reports whether this process holds a file in the chat's directory open.
#[cfg(target_os = "linux")]
fn holds_files_open(root: &Path, chat_id: &str) -> bool {
    let directory = fs::canonicalize(root.join(chat_id)).unwrap();
    fs::read_dir("/proc/self/fd").unwrap().any(|descriptor| {
        fs::read_link(descriptor.unwrap().path()).is_ok_and(|target| target.starts_with(&directory))
    })
}

/// Fails if this process still holds a file in the chat's directory open.
fn assert_physically_closed(root: &Path, chat_id: &str) {
    let directory = root.join(chat_id);
    #[cfg(target_os = "linux")]
    {
        let directory = fs::canonicalize(&directory).unwrap();
        for descriptor in fs::read_dir("/proc/self/fd").unwrap() {
            if let Ok(target) = fs::read_link(descriptor.unwrap().path()) {
                assert!(
                    !target.starts_with(&directory),
                    "{} is still open",
                    target.display()
                );
            }
        }
    }
    // Windows refuses to rename a directory while a file in it is open.
    let moved = root.join(format!("{chat_id}-closed"));
    fs::rename(&directory, &moved).unwrap();
    fs::rename(&moved, &directory).unwrap();
}

fn raw_ledger(root: &Path, chat_id: &str) -> rusqlite::Connection {
    rusqlite::Connection::open(ledger_path(root, chat_id)).unwrap()
}

fn write_view(root: &Path, chat_id: &str, view_id: &str, status: &str) {
    raw_ledger(root, chat_id)
        .execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES (?, ?, '2030-01-01T00:00:00.000Z', 1)",
            [view_id, status],
        )
        .unwrap();
}

fn staging_views(root: &Path, chat_id: &str) -> Vec<String> {
    let db = raw_ledger(root, chat_id);
    let mut statement = db
        .prepare("SELECT view_id FROM transcript_views WHERE status = 'staging' ORDER BY view_id")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// Creates the chat's ledger and closes it again.
async fn create_ledger(opener: &Rc<LedgerOpener>, chat_id: &str) {
    let installer = Rc::new(Installer::default());
    let flight = start(opener, chat_id, OpenMode::AcquireOrCreate, &installer);
    assert!(matches!(settle(&flight).await, FlightResult::Installed));
    close_entry(opener, installer.take_entry()).await;
}

const _: () = {
    const fn crosses_threads<T: Send>() {}
    const fn shared_across_threads<T: Send + Sync>() {}
    crosses_threads::<ConnectionEntry>();
    shared_across_threads::<OpenFailure>();
    shared_across_threads::<ProbeFailure>();
};

#[test]
fn an_open_hands_the_hydrated_entry_to_the_installer_before_its_flight_settles() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        *installer.watched.borrow_mut() = Some(flight.clone());
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        assert!(!installer.settled_before_complete.get());
        let entry = installer.take_entry();
        assert_eq!((entry.current.as_ref(), entry.next_ordinal), (None, 1));
        close_entry(&opener, entry).await;

        write_view(root.path(), CHAT, "synthetic-view", "current");
        let reopened = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        assert!(matches!(settle(&reopened).await, FlightResult::Installed));
        let entry = installer.take_entry();
        assert_eq!(
            entry.current.as_ref().map(|view| view.view_id.as_str()),
            Some("synthetic-view")
        );
        assert_eq!(opener.submitted_opens(), 2);
        close_entry(&opener, entry).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn every_waiter_on_a_flight_shares_one_open() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let mut hold = opener.hold_next_open(CHAT);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        let joined = flight.clone();
        let mut first = Box::pin(flight.settled());
        let mut second = Box::pin(joined.settled());
        assert!(poll!(&mut first).is_pending());
        assert!(poll!(&mut second).is_pending());
        hold.entered().await;
        hold.release();
        let (first, second) = timeout(WAIT, async { tokio::join!(first, second) })
            .await
            .unwrap();
        assert!(matches!(first, FlightResult::Installed));
        assert!(matches!(second, FlightResult::Installed));
        assert_eq!(opener.submitted_opens(), 1);
        assert_eq!(installer.entries.borrow().len(), 1);
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn an_open_reaches_its_installer_when_nothing_waits_for_it() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let mut hold = opener.hold_next_open(CHAT);
        drop(start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer));
        hold.entered().await;
        let completed = installer.completed.notified();
        hold.release();
        timeout(WAIT, completed).await.unwrap();
        assert_eq!(installer.kinds(), ["opened"]);
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
        assert_physically_closed(root.path(), CHAT);
    });
}

#[test]
fn a_stale_entry_closes_physically_before_its_flight_settles() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        installer.stale.set(true);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Stale));
        assert_eq!(installer.kinds(), ["opened"]);
        assert!(installer.entries.borrow().is_empty());
        assert_physically_closed(root.path(), CHAT);
        drain_clean(&opener).await;
    });
}

#[test]
fn a_probe_of_a_missing_or_empty_ledger_creates_nothing() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let missing = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        assert!(matches!(settle(&missing).await, FlightResult::Missing));
        assert!(!root.path().join(CHAT).exists());

        fs::create_dir(root.path().join(CHAT)).unwrap();
        fs::write(ledger_path(root.path(), CHAT), b"").unwrap();
        let empty = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        assert!(matches!(settle(&empty).await, FlightResult::Missing));
        assert_eq!(
            fs::metadata(ledger_path(root.path(), CHAT)).unwrap().len(),
            0
        );
        assert_eq!(fs::read_dir(root.path().join(CHAT)).unwrap().count(), 1);
        assert_eq!(opener.submitted_opens(), 2);
        assert_eq!(installer.kinds(), ["missing", "missing"]);
    });
}

#[test]
fn a_probe_opens_an_existing_ledger_that_has_no_view() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        create_ledger(&opener, CHAT).await;
        let installer = Rc::new(Installer::default());
        let probe = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        assert!(matches!(settle(&probe).await, FlightResult::Installed));
        let entry = installer.take_entry();
        assert!(entry.current.is_none());
        close_entry(&opener, entry).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn a_transient_stat_failure_is_a_typed_probe_failure_that_creates_nothing() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        // A file where the chat's directory belongs makes the stat fail.
        fs::write(root.path().join(CHAT), b"not a directory").unwrap();
        let probe = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        let result = settle(&probe).await;
        #[cfg(unix)]
        assert!(
            matches!(&result, FlightResult::ProbeFailed(failure) if failure.kind() == io::ErrorKind::NotADirectory),
            "{result:?}"
        );
        // Windows reports a file in the path as a missing path.
        #[cfg(not(unix))]
        assert!(
            matches!(
                &result,
                FlightResult::ProbeFailed(_) | FlightResult::Missing
            ),
            "{result:?}"
        );
        assert_eq!(installer.kinds().len(), 1);
        assert!(root.path().join(CHAT).is_file());

        fs::remove_file(root.path().join(CHAT)).unwrap();
        let retry = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        assert!(matches!(settle(&retry).await, FlightResult::Missing));
    });
}

#[test]
fn an_open_spares_only_the_retained_staging_views() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        create_ledger(&opener, CHAT).await;
        write_view(root.path(), CHAT, "synthetic-abandoned", "staging");
        write_view(root.path(), CHAT, "synthetic-retained", "staging");
        let installer = Rc::new(Installer::default());
        let retained = HashSet::from(["synthetic-retained".to_owned()]);
        let flight = opener
            .start(
                key(CHAT),
                OpenMode::ProbeExisting,
                retained,
                installer.clone(),
            )
            .unwrap();
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        assert_eq!(staging_views(root.path(), CHAT), ["synthetic-retained"]);
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn at_most_four_opens_are_submitted_at_once() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let chats = [
            "synthetic-a",
            "synthetic-b",
            "synthetic-c",
            "synthetic-d",
            "synthetic-e",
        ];
        let mut holds: Vec<Hold> = chats
            .iter()
            .map(|chat| opener.hold_next_open(chat))
            .collect();
        let flights: Vec<OpenFlight> = chats
            .iter()
            .map(|chat| start(&opener, chat, OpenMode::AcquireOrCreate, &installer))
            .collect();
        for hold in &mut holds[..4] {
            hold.entered().await;
        }
        sleep(STILL).await;
        assert_eq!(opener.submitted_opens(), 4);
        holds[0].release();
        holds[4].entered().await;
        assert_eq!(opener.submitted_opens(), 5);
        for hold in &holds[1..] {
            hold.release();
        }
        for flight in &flights {
            assert!(matches!(settle(flight).await, FlightResult::Installed));
        }
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn an_open_the_store_no_longer_wants_never_runs() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        installer.unwanted.set(true);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Abandoned));
        assert_eq!(installer.kinds(), ["abandoned"]);
        assert_eq!(opener.submitted_opens(), 0);
        assert!(!root.path().join(CHAT).exists());
    });
}

#[test]
fn a_panicked_open_is_a_typed_failure_and_the_opener_drains() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let mut hold = opener.panic_in_next_open(CHAT);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        hold.entered().await;
        hold.release();
        assert!(matches!(settle(&flight).await, FlightResult::Failed));
        {
            let failures = installer.open_failures.borrow();
            assert_eq!(failures.len(), 1);
            assert!(
                failures[0]
                    .to_string()
                    .contains("planted ledger open panic")
            );
        }
        assert_eq!(installer.kinds(), ["failed"]);
        drain_clean(&opener).await;
    });
}

#[test]
fn sealing_refuses_new_opens_and_drain_waits_for_admitted_ones() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let mut hold = opener.hold_next_open(CHAT);
        drop(start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer));
        hold.entered().await;
        opener.seal();
        assert!(matches!(
            opener.start(
                key("synthetic-other"),
                OpenMode::AcquireOrCreate,
                HashSet::new(),
                installer.clone()
            ),
            Err(LedgerOpenerError::Sealed)
        ));
        let mut drain = Box::pin(opener.drain());
        assert!(poll!(&mut drain).is_pending());
        sleep(STILL).await;
        assert!(poll!(&mut drain).is_pending());
        // The admitted open still reaches the installer, whose entry the store closes.
        let completed = installer.completed.notified();
        hold.release();
        timeout(WAIT, completed).await.unwrap();
        installer.close_all(&opener).await;
        assert!(matches!(
            timeout(WAIT, drain).await.unwrap(),
            DrainOutcome::Clean
        ));
        assert_physically_closed(root.path(), CHAT);
    });
}

#[test]
fn a_queued_open_is_abandoned_without_io_once_the_opener_seals() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let fillers = ["synthetic-a", "synthetic-b", "synthetic-c", "synthetic-d"];
        let mut holds: Vec<Hold> = fillers
            .iter()
            .map(|chat| opener.hold_next_open(chat))
            .collect();
        let flights: Vec<OpenFlight> = fillers
            .iter()
            .map(|chat| start(&opener, chat, OpenMode::AcquireOrCreate, &installer))
            .collect();
        for hold in &mut holds {
            hold.entered().await;
        }
        let queued = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        opener.seal();
        for hold in &holds {
            hold.release();
        }
        assert!(matches!(settle(&queued).await, FlightResult::Abandoned));
        for flight in &flights {
            assert!(matches!(settle(flight).await, FlightResult::Installed));
        }
        assert_eq!(opener.submitted_opens(), 4);
        assert!(!root.path().join(CHAT).exists());
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn a_stale_entry_sqlite_refuses_to_close_stays_in_custody_with_its_key_fenced() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        installer.stale.set(true);
        installer.block_stale_close.set(true);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        let FlightResult::StaleCloseFailed(failure) = settle(&flight).await else {
            panic!("expected a failed stale close");
        };
        // The store slot learns the typed failure and keeps the key fenced.
        let reported = installer.close_failures.borrow().clone();
        assert!(matches!(reported.as_slice(), [one] if one.is_same_failure(&failure)));
        assert!(opener.holds_failed_close(&key(CHAT)));
        #[cfg(target_os = "linux")]
        assert!(holds_files_open(root.path(), CHAT));
        // No incarnation of the chat may open a second connection beside it.
        let later = LedgerKey {
            epoch: 2,
            incarnation: ChatIncarnation::new("synthetic-incarnation-later"),
            ..key(CHAT)
        };
        assert!(matches!(
            opener.start(
                later,
                OpenMode::ProbeExisting,
                HashSet::new(),
                installer.clone()
            ),
            Err(LedgerOpenerError::HeldFailedClose)
        ));

        let entry = opener.take_failed_close(&key(CHAT)).unwrap();
        assert!(!opener.holds_failed_close(&key(CHAT)));
        installer.blocking_statement.take().unwrap().finalize();
        close_entry(&opener, entry).await;
        assert_physically_closed(root.path(), CHAT);
        drain_clean(&opener).await;
    });
}

#[test]
fn drain_closes_a_held_stale_entry_once_sqlite_allows_it() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        installer.stale.set(true);
        installer.block_stale_close.set(true);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(
            settle(&flight).await,
            FlightResult::StaleCloseFailed(_)
        ));
        installer.blocking_statement.take().unwrap().finalize();
        drain_clean(&opener).await;
        assert!(!opener.holds_failed_close(&key(CHAT)));
        assert_physically_closed(root.path(), CHAT);
    });
}

#[test]
fn drain_reports_a_held_entry_sqlite_still_refuses_to_close() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        installer.stale.set(true);
        installer.block_stale_close.set(true);
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(
            settle(&flight).await,
            FlightResult::StaleCloseFailed(_)
        ));
        let outcome = timeout(WAIT, opener.drain()).await.unwrap();
        let DrainOutcome::Retained(retained) = outcome else {
            panic!("expected a retained connection, got {outcome:?}");
        };
        let [connection] = retained.as_slice() else {
            panic!("expected one retained connection, got {retained:?}");
        };
        assert_eq!(connection.key, key(CHAT));
        assert_eq!(connection.handle, RetainedHandle::LeftOpen);
        assert_eq!(
            garcon_base::errors::DiagnosticError::diagnostic_metadata(
                &connection.failure.to_sqlite_error()
            )
            .code,
            Some("SQLITE_BUSY")
        );
        assert!(!opener.holds_failed_close(&key(CHAT)));
        // The handle is left open rather than dropped.
        #[cfg(target_os = "linux")]
        assert!(holds_files_open(root.path(), CHAT));
        assert_drains_retained_again(&opener, &retained).await;
    });
}

#[test]
fn drain_reports_a_lost_close_as_unknown() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        opener.panic_in_next_close();
        let outcome = timeout(
            WAIT,
            opener
                .close_off_loop(key(CHAT), installer.take_entry())
                .outcome(),
        )
        .await
        .unwrap();
        let Err(lost) = outcome.into_close_attempt() else {
            panic!("expected a lost close");
        };
        let outcome = timeout(WAIT, opener.drain()).await.unwrap();
        let DrainOutcome::Retained(retained) = outcome else {
            panic!("expected a retained connection, got {outcome:?}");
        };
        let [connection] = retained.as_slice() else {
            panic!("expected one retained connection, got {retained:?}");
        };
        assert_eq!(connection.key, key(CHAT));
        assert_eq!(connection.handle, RetainedHandle::Unknown);
        assert!(connection.failure.is_same_failure(&lost));
        assert_drains_retained_again(&opener, &retained).await;
    });
}

#[test]
fn cancelling_a_drain_mid_retry_keeps_the_entries_it_has_not_reached_in_custody() {
    const OTHER: &str = "synthetic-other";
    on_both_runtimes(|| async {
        #[cfg(feature = "test-support")]
        let _loop = storage_gate().mark_controller_loop();
        #[cfg(feature = "test-support")]
        let before = loop_lifecycle(storage_gate().loop_io());
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let mut statements = Vec::new();
        for chat in [CHAT, OTHER] {
            let flight = start(&opener, chat, OpenMode::AcquireOrCreate, &installer);
            assert!(matches!(settle(&flight).await, FlightResult::Installed));
            let entry = installer.take_entry();
            statements.push((chat, Statement::prepare(&entry.db)));
            drop(opener.close_off_loop(key(chat), entry));
        }
        timeout(WAIT, async {
            while !(opener.holds_failed_close(&key(CHAT)) && opener.holds_failed_close(&key(OTHER)))
            {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        let mut hold = opener.hold_next_close();
        let mut drain = Box::pin(opener.drain());
        {
            let entered = std::pin::pin!(hold.entered());
            let first = futures::future::select(drain.as_mut(), entered);
            if let futures::future::Either::Left(_) = timeout(WAIT, first).await.unwrap() {
                panic!("the drain finished during its held retry");
            }
        }
        drop(drain);
        // The entry under retry is out of reach; the one not yet retried
        // stays in custody rather than being dropped with the drain.
        let (retried, kept) = if opener.holds_failed_close(&key(CHAT)) {
            (OTHER, CHAT)
        } else {
            (CHAT, OTHER)
        };
        assert!(opener.holds_failed_close(&key(kept)));
        assert!(!opener.holds_failed_close(&key(retried)));
        hold.release();

        for (chat, statement) in statements {
            if chat == kept {
                statement.finalize();
            }
        }
        let outcome = timeout(WAIT, opener.drain()).await.unwrap();
        let DrainOutcome::Retained(retained) = outcome else {
            panic!("expected the interrupted retry to stay unproven, got {outcome:?}");
        };
        let [connection] = retained.as_slice() else {
            panic!("expected one retained connection, got {retained:?}");
        };
        assert_eq!(connection.key, key(retried));
        assert_eq!(connection.handle, RetainedHandle::Unknown);
        assert_physically_closed(root.path(), kept);
        #[cfg(feature = "test-support")]
        assert_eq!(loop_lifecycle(storage_gate().loop_io()), before);
    });
}

#[test]
fn dropping_an_undrained_opener_leaks_its_held_handles() {
    on_both_runtimes(|| async {
        #[cfg(feature = "test-support")]
        let _loop = storage_gate().mark_controller_loop();
        #[cfg(feature = "test-support")]
        let before = loop_lifecycle(storage_gate().loop_io());
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        let entry = installer.take_entry();
        let statement = Statement::prepare(&entry.db);
        drop(opener.close_off_loop(key(CHAT), entry));
        timeout(WAIT, async {
            while !opener.work.is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(opener.holds_failed_close(&key(CHAT)));
        // SQLite would now accept a close, so only a leak keeps the files open.
        statement.finalize();
        assert_eq!(Rc::strong_count(&opener), 1);
        drop(opener);
        #[cfg(target_os = "linux")]
        assert!(holds_files_open(root.path(), CHAT));
        #[cfg(feature = "test-support")]
        assert_eq!(loop_lifecycle(storage_gate().loop_io()), before);
    });
}

#[test]
fn a_close_progresses_while_every_open_permit_is_held() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        let entry = installer.take_entry();
        let held = [
            "synthetic-held-1",
            "synthetic-held-2",
            "synthetic-held-3",
            "synthetic-held-4",
        ];
        let mut holds = Vec::new();
        for chat in held {
            let mut hold = opener.hold_next_open(chat);
            drop(start(&opener, chat, OpenMode::AcquireOrCreate, &installer));
            hold.entered().await;
            holds.push(hold);
        }
        // Every open permit is now held by an open inside SQLite.
        close_entry(&opener, entry).await;
        assert_physically_closed(root.path(), CHAT);

        for hold in &holds {
            hold.release();
        }
        timeout(WAIT, async {
            while installer.entries.borrow().len() < held.len() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}

#[test]
fn a_close_settles_only_after_the_ledger_files_are_released() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        close_entry(&opener, installer.take_entry()).await;
        assert_physically_closed(root.path(), CHAT);
    });
}

#[cfg(feature = "test-support")]
#[test]
#[ignore = "runs alone with the shared serving recorder"]
fn cold_open_inverse_selects_only_the_armed_ledger() {
    use crate::{
        storage_gate::{InlineIoKind, IoKind, is_inline_io_armed},
        store::TranscriptLedgerStore,
    };
    use std::thread;

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    LocalSet::new().block_on(&runtime, async {
        let recorder = storage_gate();
        let _controller_loop = recorder.mark_controller_loop();
        for forced in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let directory = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(&directory, Default::default()).unwrap(),
            );
            let target = store.register_chat_key(CHAT).unwrap();
            let other = store.register_chat_key("other-chat").unwrap();
            let target_path = Path::new(&directory).join(CHAT).join("ledger.sqlite");
            let other_path = Path::new(&directory)
                .join(other.chat_id())
                .join("ledger.sqlite");
            let kind = InlineIoKind::ColdOpen;
            assert!(!is_inline_io_armed(kind, &target_path));
            let mut held = if forced {
                store.hold_next_io_on_loop_for_test(CHAT, kind)
            } else {
                store.hold_next_cold_open_for_test(CHAT)
            }
            .unwrap();
            assert_eq!(is_inline_io_armed(kind, &target_path), forced);
            assert!(!is_inline_io_armed(
                InlineIoKind::FullCheckpoint,
                &target_path
            ));
            assert!(!is_inline_io_armed(kind, &other_path));
            assert!(
                store
                    .hold_next_io_on_loop_for_test(other.chat_id(), kind)
                    .is_err()
            );
            let opened_on_loop = recorder.loop_io().opens_on_loop;
            drop(store.ensure_open_pinned(&other).await.unwrap());
            assert_eq!(recorder.loop_io().opens_on_loop, opened_on_loop);
            assert!(
                recorder.take_io().is_empty(),
                "another chat consumed the hold"
            );
            assert_eq!(is_inline_io_armed(kind, &target_path), forced);

            let (sample, poll_loop) = oneshot::channel();
            let (ack, reply) = mpsc::sync_channel(1);
            let probe = tokio::task::spawn_local(async move {
                poll_loop.await.unwrap();
                ack.send(()).unwrap();
            });
            let driver = thread::spawn(move || {
                let clock = Builder::new_current_thread().enable_time().build().unwrap();
                clock.block_on(async { timeout(WAIT, held.entered()).await.unwrap().unwrap() });
                sample.send(()).unwrap();
                if forced {
                    assert!(
                        matches!(
                            reply.recv_timeout(STILL),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ),
                        "forced cold open did not hold the controller loop"
                    );
                } else {
                    reply
                        .recv_timeout(WAIT)
                        .expect("ordinary cold open blocked the controller loop");
                }
                held.release();
                if forced {
                    reply.recv_timeout(WAIT).unwrap();
                }
            });
            drop(
                timeout(WAIT, store.ensure_open_pinned(&target))
                    .await
                    .unwrap()
                    .unwrap(),
            );
            timeout(WAIT, probe).await.unwrap().unwrap();
            driver.join().unwrap();
            let receipts = recorder.take_io();
            let [receipt] = receipts.as_slice() else {
                panic!("expected one cold-open receipt")
            };
            assert_eq!(receipt.kind, IoKind::ColdOpen);
            assert_eq!(receipt.entered_on_loop, forced);
            assert!(receipt.success);
            assert_eq!(
                recorder.loop_io().opens_on_loop,
                opened_on_loop + u64::from(forced)
            );
            assert!(
                !is_inline_io_armed(kind, &target_path),
                "entry did not consume the hold"
            );
            store.close_managed_for_shutdown().await.unwrap();
        }
    });
}

#[cfg(feature = "test-support")]
#[test]
#[ignore = "runs alone with the shared serving recorder"]
fn physical_close_only_plant_leaves_passive_off_loop() {
    use crate::storage_gate::{InlineIoKind, IoKind, hold_io_for_test, hold_io_on_loop_for_test};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::thread;

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    LocalSet::new().block_on(&runtime, async {
        let recorder = storage_gate();
        let _controller_loop = recorder.mark_controller_loop();
        let loop_thread = thread::current().id();

        for forced in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let opener = opener(&root);
            let installer = Rc::new(Installer::default());
            let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
            assert!(matches!(settle(&flight).await, FlightResult::Installed));
            let mut entry = installer.take_entry();
            let path = PathBuf::from(entry.db.path().unwrap());
            let (checkpoint, prepared) = mpsc::channel();
            entry.db.authorizer(Some(move |auth: AuthContext<'_>| {
                if matches!(auth.action, AuthAction::Pragma { pragma_name, .. } if pragma_name.eq_ignore_ascii_case("wal_checkpoint")) {
                    checkpoint.send(thread::current().id()).unwrap();
                }
                Authorization::Allow
            })).unwrap();
            let mut held = if forced {
                hold_io_on_loop_for_test(InlineIoKind::PhysicalClose, path)
            } else {
                hold_io_for_test(IoKind::PhysicalClose, path)
            }.unwrap();
            let (request, available) = oneshot::channel();
            let (ack, reply) = mpsc::sync_channel(1);
            let released = Arc::new(AtomicBool::new(false));
            let release_stamp = released.clone();
            let probe = tokio::spawn(async move {
                available.await.unwrap();
                ack.send(release_stamp.load(Ordering::SeqCst)).unwrap();
            });
            let driver = thread::spawn(move || {
                let clock = Builder::new_current_thread().enable_time().build().unwrap();
                clock.block_on(async { timeout(WAIT, held.entered()).await.unwrap().unwrap() });
                assert_ne!(prepared.recv_timeout(WAIT).unwrap(), loop_thread, "PASSIVE moved onto the loop");
                request.send(()).unwrap();
                if !forced {
                    assert!(!reply.recv_timeout(WAIT).unwrap(), "off-loop close did not allow progress before release");
                }
                released.store(true, Ordering::SeqCst);
                held.release();
                if forced {
                    assert!(reply.recv_timeout(WAIT).unwrap(), "inline close let the loop progress before release");
                }
            });

            close_entry(&opener, entry).await;
            timeout(WAIT, probe).await.unwrap().unwrap();
            driver.join().unwrap();
            let receipts = recorder.take_io();
            let [receipt] = receipts.as_slice() else { panic!("expected one physical close receipt") };
            assert_eq!(receipt.kind, IoKind::PhysicalClose);
            assert_eq!(receipt.entered_on_loop, forced);
            assert!(receipt.success);
            assert_physically_closed(root.path(), CHAT);
        }
    });
}

#[test]
fn a_refused_close_returns_the_open_handle_with_its_typed_failure() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        let entry = installer.take_entry();
        let statement = Statement::prepare(&entry.db);
        let outcome = timeout(WAIT, opener.close_off_loop(key(CHAT), entry).outcome())
            .await
            .unwrap();
        let attempt = outcome.into_close_attempt().unwrap();
        let ConnectionCloseAttempt::Failed { entry, failure } = attempt else {
            panic!("expected a refused close");
        };
        assert_eq!(
            garcon_base::errors::DiagnosticError::diagnostic_metadata(&failure).code,
            Some("SQLITE_BUSY")
        );
        assert!(!opener.holds_failed_close(&key(CHAT)));
        #[cfg(target_os = "linux")]
        assert!(holds_files_open(root.path(), CHAT));
        statement.finalize();
        close_entry(&opener, *entry).await;
        assert_physically_closed(root.path(), CHAT);
    });
}

#[test]
fn a_refused_close_nobody_waits_for_stays_in_custody() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        let entry = installer.take_entry();
        let statement = Statement::prepare(&entry.db);
        drop(opener.close_off_loop(key(CHAT), entry));
        timeout(WAIT, async {
            while !opener.holds_failed_close(&key(CHAT)) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let entry = opener.take_failed_close(&key(CHAT)).unwrap();
        statement.finalize();
        close_entry(&opener, entry).await;
        assert_physically_closed(root.path(), CHAT);
        drain_clean(&opener).await;
    });
}

#[test]
fn a_refused_close_delivered_to_a_dropped_flight_stays_in_custody() {
    on_both_runtimes(|| async {
        #[cfg(feature = "test-support")]
        let _loop = storage_gate().mark_controller_loop();
        #[cfg(feature = "test-support")]
        let before = loop_lifecycle(storage_gate().loop_io());
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        let installer = Rc::new(Installer::default());
        let flight = start(&opener, CHAT, OpenMode::AcquireOrCreate, &installer);
        assert!(matches!(settle(&flight).await, FlightResult::Installed));
        let entry = installer.take_entry();
        let _unfinalized = Statement::prepare(&entry.db);
        let close = opener.close_off_loop(key(CHAT), entry);
        // The refusal is buffered in the flight once its close task has ended.
        timeout(WAIT, async {
            while !opener.work.is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(!opener.holds_failed_close(&key(CHAT)));
        // The drop reclaims the buffered refusal instead of destroying the
        // handle here, on the loop.
        drop(close);
        #[cfg(feature = "test-support")]
        assert_eq!(loop_lifecycle(storage_gate().loop_io()), before);
        assert!(opener.holds_failed_close(&key(CHAT)));
        #[cfg(target_os = "linux")]
        assert!(holds_files_open(root.path(), CHAT));
        let outcome = timeout(WAIT, opener.drain()).await.unwrap();
        let DrainOutcome::Retained(retained) = outcome else {
            panic!("expected a retained connection, got {outcome:?}");
        };
        let [connection] = retained.as_slice() else {
            panic!("expected one retained connection, got {retained:?}");
        };
        assert_eq!(connection.key, key(CHAT));
        assert_eq!(connection.handle, RetainedHandle::LeftOpen);
        // No open, close or handle destruction ran on the loop.
        #[cfg(feature = "test-support")]
        assert_eq!(loop_lifecycle(storage_gate().loop_io()), before);
    });
}

#[test]
fn a_held_wal_pragma_is_reported_once_and_does_not_hold_another_chat() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let opener = opener(&root);
        create_ledger(&opener, CHAT).await;
        let holder = rusqlite::Connection::open(ledger_path(root.path(), CHAT)).unwrap();
        holder
            .execute_batch("PRAGMA locking_mode = EXCLUSIVE")
            .unwrap();
        holder
            .query_row("SELECT count(*) FROM transcript_views", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        opener.report_slow_opens_to(Arc::new(move |line| {
            sink.lock().unwrap().push(line.to_owned());
        }));

        let installer = Rc::new(Installer::default());
        let entered = opener.observe_next_open(CHAT);
        let held = start(&opener, CHAT, OpenMode::ProbeExisting, &installer);
        // The held open is at its journal-mode pragma, which the exclusive lock blocks.
        timeout(WAIT, entered).await.unwrap().unwrap();
        let parked = Instant::now();
        let other = start(
            &opener,
            "synthetic-other",
            OpenMode::AcquireOrCreate,
            &installer,
        );
        assert!(matches!(settle(&other).await, FlightResult::Installed));
        assert!(!held.is_settled());
        sleep(HELD_PRAGMA).await;
        assert!(!held.is_settled());
        let held_ms = parked.elapsed().as_secs_f64() * 1000.0;
        holder.close().unwrap();
        assert!(matches!(settle(&held).await, FlightResult::Installed));

        // An unheld open can be slow enough to report on its own, so only the
        // held open's report is identified: the hook fires inside its
        // journal-mode phase, which therefore spans the hold, and no open
        // finished within the hold can.
        let lines = lines.lock().unwrap().clone();
        let phase =
            |phases: &serde_json::Map<String, Value>, name: &str| phases[name].as_f64().unwrap();
        let held_reports: Vec<Value> = lines
            .iter()
            .map(|line| {
                garcon_js::json::from_str(line.strip_prefix("Slow ledger open ").unwrap()).unwrap()
            })
            .filter(|payload: &Value| {
                let phases = payload["phasesMs"].as_object().unwrap();
                phase(phases, "journalMode") >= held_ms
            })
            .collect();
        let [payload] = held_reports.as_slice() else {
            panic!("Expected one slow-open diagnostic for the held open: {lines:?}");
        };
        assert_eq!(payload["succeeded"], true);
        let phases = payload["phasesMs"].as_object().unwrap();
        assert!(phase(phases, "journalMode") >= STALL_REPORT_THRESHOLD_MS);
        for phase in [
            "directoryAndMetadata",
            "sqliteOpen",
            "busyTimeout",
            "schema",
            "currentView",
            "stagingCleanup",
            "permissions",
        ] {
            assert!(phases.contains_key(phase), "{phase}");
        }
        for line in &lines {
            assert!(!line.contains(CHAT));
            assert!(!line.contains(root.path().to_str().unwrap()));
        }
        installer.close_all(&opener).await;
        drain_clean(&opener).await;
    });
}
