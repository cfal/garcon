use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    future::Future,
    sync::{LazyLock, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
mod owned_grandchild;
#[cfg(unix)]
pub use owned_grandchild::{GrandchildTerm, OwnedGrandchild};

static CLI_PROBES: LazyLock<Mutex<HashMap<OsString, Vec<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct CliProbeRegistration(OsString);

impl CliProbeRegistration {
    fn new(binary: &OsStr, count: usize) -> Self {
        let mut probes = CLI_PROBES.lock().unwrap();
        assert!(
            !probes.contains_key(binary),
            "duplicate concurrent CLI probe registration for {binary:?}"
        );
        probes.insert(binary.to_owned(), vec![false; count]);
        Self(binary.to_owned())
    }
}

impl Drop for CliProbeRegistration {
    fn drop(&mut self) {
        CLI_PROBES.lock().unwrap().remove(&self.0);
    }
}

pub(crate) fn record_cli_probe(binary: &OsStr, attempted: bool) {
    if let Ok(mut probes) = CLI_PROBES.try_lock()
        && let Some(attempts) = probes.get_mut(binary)
    {
        attempts.push(attempted);
    }
}

pub async fn assert_cli_probe_skipped<T>(
    binary: &OsStr,
    count: usize,
    probe: impl Future<Output = T>,
) -> T {
    let registration = CliProbeRegistration::new(binary, count);
    let outcome = probe.await;
    assert_eq!(
        CLI_PROBES.lock().unwrap().get(binary),
        Some(&vec![false; count])
    );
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
