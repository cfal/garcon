use std::{
    collections::HashMap,
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::{StreamExt, poll, stream::FuturesUnordered};
use garcon_base::event_loop_stalls::STALL_REPORT_THRESHOLD_MS;
use serde_json::Value;
use tokio::{
    runtime::Builder,
    sync::oneshot,
    time::{sleep, timeout},
};

use super::*;
use crate::{
    connection_setup::{OpenObserver, ShippingObserver},
    errors::safe_fence_diagnostic,
};

const CHAT: &str = "synthetic-chat";
const WAIT: Duration = Duration::from_secs(10);
const STILL: Duration = Duration::from_millis(300);
// Held well past the slow-open report threshold.
const HELD_PRAGMA: Duration = Duration::from_millis(750);

type Report = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub(super) struct Probes {
    gates: Mutex<HashMap<String, Gate>>,
    settlements: Mutex<HashMap<String, Gate>>,
    report: Mutex<Option<Report>>,
    submitted: AtomicUsize,
}

pub(super) struct OpenProbes {
    gate: Option<Gate>,
    report: Option<Report>,
}

struct Gate {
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

    pub(super) fn before_waking(&self, chat_id: &str) {
        let gate = self.settlements.lock().unwrap().remove(chat_id);
        if let Some(gate) = gate {
            gate.hold();
        }
    }
}

impl OpenObserver for OpenProbes {
    fn around_journal_mode(
        &mut self,
        _: &rusqlite::Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        if let Some(gate) = self.gate.take() {
            gate.hold();
        }
        run()
    }

    fn slow_open(&mut self, line: &str) {
        match &self.report {
            Some(report) => report(line),
            None => ShippingObserver.slow_open(line),
        }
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
    fn hold(self) {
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

impl BlockingLedgerStore {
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

    // Parks the chat's next settlement on its worker thread after its slot is
    // pruned and before its waiters can see it done.
    fn hold_next_settlement(&self, chat_id: &str) -> Hold {
        let (gate, hold) = Gate::held(false);
        let mut settlements = self.shared.probes.settlements.lock().unwrap();
        assert!(settlements.insert(chat_id.into(), gate).is_none());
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
            self.shared
                .probes
                .gates
                .lock()
                .unwrap()
                .insert(chat_id.into(), gate)
                .is_none()
        );
    }

    fn has_chat_state(&self) -> bool {
        !self.shared.lock().chats.is_empty()
    }

    fn report_slow_opens_to(&self, report: Report) {
        *self.shared.probes.report.lock().unwrap() = Some(report);
    }

    fn submitted_opens(&self) -> usize {
        self.shared.probes.submitted.load(Ordering::SeqCst)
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
        runtime.block_on(case());
    }
}

fn store(root: &tempfile::TempDir) -> BlockingLedgerStore {
    BlockingLedgerStore::new(root.path().to_str().unwrap(), LedgerSynchronous::Normal).unwrap()
}

fn ledger_path(root: &Path, chat_id: &str) -> PathBuf {
    root.join(chat_id).join("ledger.sqlite")
}

fn assert_retired<T: fmt::Debug>(result: Result<T, LedgerOpenError>) {
    assert!(
        matches!(result, Err(LedgerOpenError::Retired { ref chat_id }) if chat_id == CHAT),
        "{result:?}"
    );
}

fn fence(result: Result<Option<LedgerDbHandle>, LedgerOpenError>) -> OpenFailure {
    match result {
        Err(LedgerOpenError::Fenced { chat_id, failure }) if chat_id == CHAT => failure,
        other => panic!("Expected a fenced chat: {other:?}"),
    }
}

#[test]
fn every_operation_and_guard_crosses_threads() {
    fn send<T: Send>(_: T) {}
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let _entered = runtime.enter();
    let root = tempfile::tempdir().unwrap();
    let store = store(&root);
    send(store.acquire(CHAT));
    send(store.acquire_existing(CHAT));
    send(store.close_chat(CHAT).settled());
    let retirement = store.retire_chat(CHAT).unwrap();
    send(retirement.settled());
    send(store.drain());
}

#[test]
fn a_held_wal_pragma_is_reported_once_and_does_not_hold_another_chat() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        store.close_chat(CHAT).settled().await;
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
        store.report_slow_opens_to(Arc::new(move |line| {
            sink.lock().unwrap().push(line.to_owned());
        }));

        let entered = store.observe_next_open(CHAT);
        let mut held = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut held).is_pending());
        // The held open is at its journal-mode pragma, which the exclusive lock blocks.
        timeout(WAIT, entered).await.unwrap().unwrap();
        let parked = Instant::now();
        let other = timeout(WAIT, store.acquire("synthetic-other"))
            .await
            .unwrap()
            .unwrap();
        assert!(other.is_current());
        assert!(poll!(&mut held).is_pending());
        sleep(HELD_PRAGMA).await;
        assert!(poll!(&mut held).is_pending());
        let held_ms = parked.elapsed().as_secs_f64() * 1000.0;
        holder.close().unwrap();
        let held = timeout(WAIT, held).await.unwrap().unwrap();
        assert!(held.is_current());

        // An unheld open can be slow enough to report on its own, so only the
        // held open's report is identified: the hook fires inside its
        // journal-mode phase, which therefore spans the hold, and no open
        // finished within the hold can.
        let lines = lines.lock().unwrap();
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
        for line in lines.iter() {
            assert!(!line.contains(CHAT));
            assert!(!line.contains(root.path().to_str().unwrap()));
        }
    });
}

#[test]
fn settled_closes_and_retirements_leave_no_chat_state() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        timeout(WAIT, store.close_chat(CHAT).settled())
            .await
            .unwrap();
        assert!(!store.has_chat_state());

        drop(store.acquire(CHAT).await.unwrap());
        let retirement = store.retire_chat(CHAT).unwrap();
        let settled = retirement.settled();
        drop(retirement);
        timeout(WAIT, settled).await.unwrap();
        assert!(!store.has_chat_state());
    });
}

#[test]
fn a_settlement_resolves_only_after_its_chat_state_is_gone() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        let mut paused = store.hold_next_settlement(CHAT);
        let mut settled = Box::pin(store.close_chat(CHAT).settled());
        // The close is parked on a worker thread between its two steps while
        // this thread waits for it.
        paused.entered().await;
        let resolved = poll!(&mut settled).is_ready();
        let present = store.has_chat_state();
        assert!(
            !resolved && !present,
            "resolved: {resolved}, chat state present: {present}"
        );
        paused.release();
        timeout(WAIT, settled).await.unwrap();
        assert!(!store.has_chat_state());
    });
}

#[test]
fn a_close_settles_while_four_opens_hold_every_permit() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        let fillers = ["synthetic-a", "synthetic-b", "synthetic-c", "synthetic-d"];
        let mut holds: Vec<Hold> = fillers
            .iter()
            .map(|chat| store.hold_next_open(chat))
            .collect();
        let mut acquires: Vec<_> = fillers
            .iter()
            .map(|chat| Box::pin(store.acquire(chat)))
            .collect();
        for acquire in &mut acquires {
            assert!(poll!(acquire).is_pending());
        }
        for hold in &mut holds {
            hold.entered().await;
        }
        timeout(WAIT, store.close_chat(CHAT).settled())
            .await
            .unwrap();
        assert!(!store.shared.lock().chats.contains_key(CHAT));
        for hold in &holds {
            hold.release();
        }
        for acquire in acquires {
            assert!(timeout(WAIT, acquire).await.unwrap().unwrap().is_current());
        }
    });
}

#[test]
fn a_rejected_open_keeps_its_permit_until_its_connection_closes() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let fillers = ["synthetic-a", "synthetic-b", "synthetic-c", "synthetic-d"];
        let mut holds: Vec<Hold> = fillers
            .iter()
            .map(|chat| store.hold_next_open(chat))
            .collect();
        let mut acquires: Vec<_> = fillers
            .iter()
            .map(|chat| Box::pin(store.acquire(chat)))
            .collect();
        for acquire in &mut acquires {
            assert!(poll!(acquire).is_pending());
        }
        for hold in &mut holds {
            hold.entered().await;
        }
        let mut waiting = store.hold_next_open(CHAT);
        let mut queued = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut queued).is_pending());

        let mut closed = Box::pin(store.close_chat(fillers[0]).settled());
        holds[0].release();
        // The next open is submitted only once the rejected one's connection has closed.
        waiting.entered().await;
        assert!(poll!(&mut closed).is_ready());
        waiting.release();
        for hold in &holds[1..] {
            hold.release();
        }
        assert!(timeout(WAIT, queued).await.unwrap().unwrap().is_current());
        let mut acquires = acquires.into_iter();
        assert!(matches!(
            timeout(WAIT, acquires.next().unwrap()).await.unwrap(),
            Err(LedgerOpenError::Retired { .. })
        ));
        for acquire in acquires {
            assert!(timeout(WAIT, acquire).await.unwrap().unwrap().is_current());
        }
    });
}

#[test]
fn dropped_waiter_does_not_drop_the_open_or_its_connection() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let mut hold = store.hold_next_open(CHAT);
        let mut acquire = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut acquire).is_pending());
        hold.entered().await;
        drop(acquire);
        hold.release();
        let handle = timeout(WAIT, store.acquire(CHAT)).await.unwrap().unwrap();
        assert!(handle.is_current());
        assert_eq!(handle.current_view(), None);
        assert_eq!(store.submitted_opens(), 1);
    });
}

#[test]
fn retired_open_closes_before_deletion_and_cannot_affect_reused_id() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let path = ledger_path(root.path(), CHAT);
        let mut hold = store.hold_next_open(CHAT);
        let mut old = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut old).is_pending());
        hold.entered().await;
        assert!(path.exists());

        let retirement = store.retire_chat(CHAT).unwrap();
        let mut settled = Box::pin(retirement.settled());
        assert!(poll!(&mut settled).is_pending());
        assert_retired(store.acquire(CHAT).await);
        assert_retired(store.acquire_existing(CHAT).await);
        sleep(STILL).await;
        assert!(poll!(&mut settled).is_pending());

        hold.release();
        timeout(WAIT, settled).await.unwrap();
        assert_retired(timeout(WAIT, old).await.unwrap());
        let trash = root.path().join("trash");
        fs::rename(root.path().join(CHAT), &trash).unwrap();
        fs::remove_dir_all(&trash).unwrap();
        assert!(!path.exists());

        drop(retirement);
        let reopened = timeout(WAIT, store.acquire(CHAT)).await.unwrap().unwrap();
        assert!(reopened.is_current());
        assert!(path.exists());
        assert_eq!(reopened.current_view(), None);
        assert_eq!(store.submitted_opens(), 2);
    });
}

#[test]
fn closing_a_chat_drains_the_old_open_before_reopening_it() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let mut hold = store.hold_next_open(CHAT);
        let mut old = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut old).is_pending());
        hold.entered().await;

        let closing = store.close_chat(CHAT);
        let mut new = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut new).is_pending());
        sleep(STILL).await;
        assert!(poll!(&mut new).is_pending());
        assert_eq!(store.submitted_opens(), 1);

        hold.release();
        let (old, new) = timeout(WAIT, async { tokio::join!(old, new) })
            .await
            .unwrap();
        assert_retired(old);
        let new = new.unwrap();
        assert!(new.is_current());
        assert_eq!(store.submitted_opens(), 2);
        timeout(WAIT, closing.settled()).await.unwrap();
    });
}

#[test]
fn simultaneous_waiters_share_the_original_open_failure_and_fence() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let path = ledger_path(root.path(), CHAT);
        fs::create_dir(path.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 999")
            .unwrap();

        let mut hold = store.hold_next_open(CHAT);
        let mut first = Box::pin(store.acquire_existing(CHAT));
        let mut second = Box::pin(store.acquire_existing(CHAT));
        assert!(poll!(&mut first).is_pending());
        hold.entered().await;
        assert!(poll!(&mut second).is_pending());
        hold.release();
        let (first, second) = timeout(WAIT, async { tokio::join!(first, second) })
            .await
            .unwrap();
        let (first, second) = (fence(first), fence(second));
        assert!(first.is_same_failure(&second));
        assert_eq!(first.diagnostic().cause_name, "LedgerSchemaError");

        let again = fence(store.acquire_existing(CHAT).await);
        assert!(again.is_same_failure(&first));
        let error = LedgerOpenError::Fenced {
            chat_id: CHAT.into(),
            failure: again,
        }
        .into_ledger_error();
        assert_eq!(safe_fence_diagnostic(error.as_ref()), first.diagnostic());
        assert_eq!(store.submitted_opens(), 1);
    });
}

#[test]
fn at_most_four_opens_are_submitted_at_once() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let chats = [
            "synthetic-a",
            "synthetic-b",
            "synthetic-c",
            "synthetic-d",
            "synthetic-e",
        ];
        let (entered, releases): (Vec<_>, Vec<_>) = chats
            .iter()
            .map(|chat| {
                let hold = store.hold_next_open(chat);
                (hold.entered, hold.release)
            })
            .unzip();
        let mut acquires: Vec<_> = chats
            .iter()
            .map(|chat| Box::pin(store.acquire(chat)))
            .collect();
        for acquire in &mut acquires {
            assert!(poll!(acquire).is_pending());
        }
        // The open tasks may take the permits in any order.
        let mut pending: FuturesUnordered<_> = entered
            .into_iter()
            .enumerate()
            .map(|(index, entered)| async move {
                entered.await.unwrap();
                index
            })
            .collect();
        let mut admitted = Vec::new();
        for _ in 0..4 {
            admitted.push(timeout(WAIT, pending.next()).await.unwrap().unwrap());
        }
        assert!(timeout(STILL, pending.next()).await.is_err());
        assert_eq!(store.submitted_opens(), 4);

        releases[admitted[0]].send(()).unwrap();
        let last = timeout(WAIT, pending.next()).await.unwrap().unwrap();
        assert!(!admitted.contains(&last));
        for (index, release) in releases.iter().enumerate() {
            if index != admitted[0] {
                release.send(()).unwrap();
            }
        }
        for acquire in acquires {
            assert!(timeout(WAIT, acquire).await.unwrap().unwrap().is_current());
        }
    });
}

#[test]
fn drain_waits_for_a_held_open_whose_requester_was_dropped() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let mut hold = store.hold_next_open(CHAT);
        let mut acquire = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut acquire).is_pending());
        hold.entered().await;
        drop(acquire);

        let mut drain = Box::pin(store.drain());
        assert!(poll!(&mut drain).is_pending());
        assert!(matches!(
            store.acquire(CHAT).await,
            Err(LedgerOpenError::Closed)
        ));
        sleep(STILL).await;
        assert!(poll!(&mut drain).is_pending());

        hold.release();
        timeout(WAIT, drain).await.unwrap();
        fs::remove_dir_all(root.path().join(CHAT)).unwrap();
        assert_eq!(store.submitted_opens(), 1);
    });
}

#[test]
fn a_transient_probe_failure_is_typed_creates_nothing_and_is_not_cached() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        store.close_chat(CHAT).settled().await;
        let directory = root.path().join(CHAT);
        let saved = root.path().join("saved");
        fs::rename(&directory, &saved).unwrap();
        fs::write(&directory, b"not a directory").unwrap();

        let probe = store.acquire_existing(CHAT).await;
        #[cfg(unix)]
        assert!(
            matches!(&probe, Err(LedgerOpenError::Probe(failure)) if failure.kind() == std::io::ErrorKind::NotADirectory),
            "{probe:?}"
        );
        #[cfg(not(unix))]
        assert!(
            matches!(&probe, Err(LedgerOpenError::Probe(_)) | Ok(None)),
            "{probe:?}"
        );
        assert!(directory.is_file());

        fs::remove_file(&directory).unwrap();
        fs::rename(&saved, &directory).unwrap();
        let handle = timeout(WAIT, store.acquire_existing(CHAT))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(handle.is_current());
    });
}

#[test]
fn a_sealed_store_refuses_both_probes_before_touching_the_filesystem() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        fs::write(root.path().join(CHAT), b"not a directory").unwrap();
        store.seal();
        let probe = store.acquire_existing(CHAT).await;
        assert!(matches!(probe, Err(LedgerOpenError::Closed)), "{probe:?}");
        let readiness = store.acquire("synthetic-fresh").await;
        assert!(
            matches!(readiness, Err(LedgerOpenError::Closed)),
            "{readiness:?}"
        );
        assert_eq!(
            LedgerOpenError::Closed.into_ledger_error().to_string(),
            "Transcript ledger store is closed"
        );
        assert!(!root.path().join("synthetic-fresh").exists());
        assert_eq!(store.submitted_opens(), 0);
    });
}

#[test]
fn an_open_obsolete_before_its_submission_never_runs() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        let fillers = ["synthetic-a", "synthetic-b", "synthetic-c", "synthetic-d"];
        let mut holds: Vec<Hold> = fillers
            .iter()
            .map(|chat| store.hold_next_open(chat))
            .collect();
        let mut acquires: Vec<_> = fillers
            .iter()
            .map(|chat| Box::pin(store.acquire(chat)))
            .collect();
        for acquire in &mut acquires {
            assert!(poll!(acquire).is_pending());
        }
        for hold in &mut holds {
            hold.entered().await;
        }
        let mut target = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut target).is_pending());
        let closing = store.close_chat(CHAT);

        for hold in &holds {
            hold.release();
        }
        assert_retired(timeout(WAIT, target).await.unwrap());
        timeout(WAIT, closing.settled()).await.unwrap();
        assert_eq!(store.submitted_opens(), 4);
        for acquire in acquires {
            timeout(WAIT, acquire).await.unwrap().unwrap();
        }
        assert!(
            timeout(WAIT, store.acquire(CHAT))
                .await
                .unwrap()
                .unwrap()
                .is_current()
        );
        assert_eq!(store.submitted_opens(), 5);
    });
}

#[test]
fn a_panicked_open_settles_its_waiters_with_one_fence_and_drains() {
    on_both_runtimes(|| async {
        let root = tempfile::tempdir().unwrap();
        let store = store(&root);
        drop(store.acquire(CHAT).await.unwrap());
        store.close_chat(CHAT).settled().await;
        let mut hold = store.panic_in_next_open(CHAT);
        let mut first = Box::pin(store.acquire_existing(CHAT));
        let mut second = Box::pin(store.acquire(CHAT));
        assert!(poll!(&mut first).is_pending());
        hold.entered().await;
        assert!(poll!(&mut second).is_pending());
        hold.release();
        let first = fence(timeout(WAIT, first).await.unwrap());
        let second = fence(timeout(WAIT, second).await.unwrap().map(Some));
        assert!(first.is_same_failure(&second));
        assert!(first.to_string().contains("Ledger open panicked"));
        assert_eq!(first.diagnostic().cause_name, "Error");
        assert!(fence(store.acquire_existing(CHAT).await).is_same_failure(&first));
        timeout(WAIT, store.drain()).await.unwrap();
        assert_eq!(store.submitted_opens(), 2);
    });
}
