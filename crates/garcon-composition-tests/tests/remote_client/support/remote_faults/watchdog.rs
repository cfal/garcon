use std::{
    cell::RefCell,
    io::Write,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

use super::LIMIT;

struct Progress {
    direction: String,
    phase: &'static str,
    since: Instant,
    step: String,
    deadline: Instant,
    finished: bool,
}

struct Watchdog {
    name: &'static str,
    trace: bool,
    progress: Mutex<Progress>,
    changed: Condvar,
}

thread_local! {
    static WATCHDOG: RefCell<Option<Arc<Watchdog>>> = const { RefCell::new(None) };
}

pub(crate) fn enter(direction: String, original_budget: Duration) {
    update(|p, now| {
        p.direction = direction;
        p.deadline = now + original_budget.max(LIMIT);
        p.phase = "setup";
        p.step.clear();
    });
}

pub(crate) fn teardown() {
    update(|p, now| {
        p.direction = "test".into();
        p.phase = "teardown";
        p.step.clear();
        p.deadline = now + LIMIT;
    });
}

pub(crate) fn phase(phase: &'static str) {
    update(|p, _| {
        p.phase = phase;
        p.step.clear();
    });
}

fn update(change: impl FnOnce(&mut Progress, Instant)) {
    WATCHDOG.with_borrow(|slot| {
        if let Some(watchdog) = slot {
            let mut p = watchdog.progress.lock().unwrap();
            let now = Instant::now();
            watchdog.report_phase(&p, now);
            p.since = now;
            change(&mut p, now);
            watchdog.changed.notify_one();
        }
    });
}

pub(crate) fn mark(step: impl Into<String>) {
    WATCHDOG.with_borrow(|slot| {
        if let Some(watchdog) = slot {
            let mut p = watchdog.progress.lock().unwrap();
            let step = step.into();
            if p.step == step {
                return;
            }
            p.step = step;
            if watchdog.trace {
                eprintln!(
                    "{}: {} {} +{:.3}s: {}",
                    watchdog.name,
                    p.direction,
                    p.phase,
                    p.since.elapsed().as_secs_f64(),
                    p.step
                );
            }
        }
    });
}

impl Watchdog {
    fn report_phase(&self, p: &Progress, now: Instant) {
        if self.trace {
            eprintln!(
                "{}: {} {} finished after {:.3}s",
                self.name,
                p.direction,
                p.phase,
                (now - p.since).as_secs_f64()
            );
        }
    }

    fn watch(&self) {
        let mut p = self.progress.lock().unwrap();
        while !p.finished {
            let remaining = p.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "remote fault watchdog expired: {}: {} {} for {:.3}s; last step: {}",
                    self.name,
                    p.direction,
                    p.phase,
                    p.since.elapsed().as_secs_f64(),
                    p.step,
                );
                std::process::exit(101);
            }
            p = self.changed.wait_timeout(p, remaining).unwrap().0;
        }
    }
}

pub(crate) fn run_guarded(name: &'static str, test: impl FnOnce()) {
    let now = Instant::now();
    let watchdog = Arc::new(Watchdog {
        name,
        trace: std::env::var_os("GARCON_REMOTE_FAULT_TRACE").is_some(),
        progress: Mutex::new(Progress {
            direction: "test".into(),
            phase: "startup",
            since: now,
            step: String::new(),
            deadline: now + LIMIT,
            finished: false,
        }),
        changed: Condvar::new(),
    });
    let watcher = thread::Builder::new()
        .name("remote-fault-watchdog".into())
        .spawn({
            let watchdog = watchdog.clone();
            move || watchdog.watch()
        })
        .unwrap();
    WATCHDOG.with_borrow_mut(|slot| *slot = Some(watchdog.clone()));

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
    WATCHDOG.with_borrow_mut(|slot| *slot = None);
    {
        let mut p = watchdog.progress.lock().unwrap();
        watchdog.report_phase(&p, Instant::now());
        p.finished = true;
        watchdog.changed.notify_one();
    }
    watcher.join().unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[macro_export]
macro_rules! remote_fault_test {
    ($(#[$attribute:meta])* async fn $name:ident() $body:block) => {
        $(#[$attribute])*
        #[test]
        fn $name() {
            $crate::support::remote_faults::run_guarded(stringify!($name), || {
                $crate::support::remote_faults::mark("building the Tokio runtime");
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("remote fault test runtime");
                runtime.block_on(async $body);
                $crate::support::remote_faults::mark("dropping the Tokio runtime");
            });
        }
    };
}
