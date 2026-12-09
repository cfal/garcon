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
mod recording_logger;
#[cfg(unix)]
pub use owned_grandchild::{GrandchildTerm, OwnedGrandchild};
pub use recording_logger::{LogLevel, RecordingLogger};

tokio::task_local! {
    static CLI_PROBES: RefCell<Vec<(OsString, bool)>>;
}

pub(crate) fn record_cli_probe(binary: &OsStr, attempted: bool) {
    let _ = CLI_PROBES.try_with(|probes| probes.borrow_mut().push((binary.to_owned(), attempted)));
}

pub async fn assert_cli_probe_skipped<T>(
    binary: &OsStr,
    count: usize,
    probe: impl Future<Output = T>,
) -> T {
    CLI_PROBES
        .scope(RefCell::default(), async {
            let outcome = probe.await;
            CLI_PROBES.with(|probes| {
                assert_eq!(*probes.borrow(), vec![(binary.to_owned(), false); count])
            });
            outcome
        })
        .await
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
    // An idle thread witnesses scheduler delays the event loop did not cause.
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
