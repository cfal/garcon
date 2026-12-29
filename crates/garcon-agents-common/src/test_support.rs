use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    future::Future,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
mod owned_grandchild;
#[cfg(unix)]
pub use owned_grandchild::{GrandchildTerm, OwnedGrandchild};

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static CLI_PROBES: RefCell<Option<Vec<(OsString, bool)>>> = const { RefCell::new(None) };
}

struct CliProbeRegistration;

impl CliProbeRegistration {
    fn new(binary: &OsStr) -> Self {
        CLI_PROBES.with(|probes| {
            assert!(
                probes.borrow().is_none(),
                "duplicate concurrent CLI probe registration for {binary:?}"
            );
            *probes.borrow_mut() = Some(Vec::new());
        });
        Self
    }
}

impl Drop for CliProbeRegistration {
    fn drop(&mut self) {
        CLI_PROBES.with(|probes| *probes.borrow_mut() = None);
    }
}

pub(crate) fn record_cli_probe(binary: &OsStr, attempted: bool) {
    CLI_PROBES.with(|probes| {
        if let Some(probes) = probes.borrow_mut().as_mut() {
            probes.push((binary.to_owned(), attempted));
        }
    });
}

pub async fn assert_cli_probe_skipped<T>(
    binary: &OsStr,
    count: usize,
    probe: impl Future<Output = T>,
) -> T {
    let registration = CliProbeRegistration::new(binary);
    let outcome = probe.await;
    CLI_PROBES.with(|probes| {
        assert_eq!(
            probes.borrow().as_ref(),
            Some(&vec![(binary.to_owned(), false); count])
        );
    });
    drop(registration);
    outcome
}

pub struct TimerGapControl {
    finish: mpsc::Sender<()>,
    thread: thread::JoinHandle<Duration>,
}

impl TimerGapControl {
    pub async fn start(interval: Duration) -> Self {
        let (finish, finished) = mpsc::channel::<()>();
        let (ready, started) = tokio::sync::oneshot::channel();
        let thread = thread::spawn(move || {
            let mut worst = Duration::ZERO;
            ready.send(()).unwrap();
            loop {
                let start = Instant::now();
                if finished.recv_timeout(interval) != Err(mpsc::RecvTimeoutError::Timeout) {
                    return worst;
                }
                worst = worst.max(start.elapsed().saturating_sub(interval));
            }
        });
        started.await.unwrap();
        Self { finish, thread }
    }

    pub fn stop(self) -> Duration {
        drop(self.finish);
        self.thread.join().unwrap()
    }
}

pub fn assert_timer_gap(label: &str, gap: Duration, machine_lateness: Duration, bound: Duration) {
    assert!(
        !gap.is_zero(),
        "{label}: sampled no timer gap during the load"
    );
    let charged = gap.saturating_sub(machine_lateness.saturating_mul(2));
    eprintln!(
        "{label}: maximum timer gap {gap:?}; machine lateness {machine_lateness:?}; charged gap {charged:?}"
    );
    let cores = thread::available_parallelism().map_or(1, usize::from);
    let load = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0);
    if load > cores as f64 {
        eprintln!(
            "{label}: timer-gap bound not evaluated: machine load {load} exceeds its {cores} cores (gap {gap:?})"
        );
        return;
    }
    assert!(
        charged < bound,
        "{label}: charged gap {charged:?} crossed the {bound:?} bound"
    );
}
