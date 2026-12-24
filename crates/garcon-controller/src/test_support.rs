use std::time::{Duration, Instant};

pub(crate) struct WatchdogPhases {
    pending: (&'static str, Instant),
    completed: Vec<(&'static str, Duration)>,
}

impl WatchdogPhases {
    pub(crate) fn enter(&mut self, phase: &'static str) {
        let now = Instant::now();
        let (previous, started) = std::mem::replace(&mut self.pending, (phase, now));
        self.completed.push((previous, now - started));
    }
}

pub(crate) async fn with_watchdog<T>(
    label: &str,
    limit: Duration,
    first_phase: &'static str,
    run: impl AsyncFnOnce(&mut WatchdogPhases) -> T,
) -> T {
    let started = Instant::now();
    let mut phases = WatchdogPhases {
        pending: (first_phase, started),
        completed: Vec::new(),
    };
    match tokio::time::timeout(limit, run(&mut phases)).await {
        Ok(result) => result,
        Err(error) => {
            let (pending, entered) = phases.pending;
            panic!(
                "{label}: watchdog ({limit:?}) expired after {:?}: {error:?}; pending: {pending} ({:?}); completed: {:?}",
                started.elapsed(),
                entered.elapsed(),
                phases.completed,
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn watchdog_reports_pending_and_completed_phases() {
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;

    let run = with_watchdog(
        "synthetic fixture",
        Duration::from_secs(10),
        "prepare fixture",
        async |phases| {
            phases.enter("wait for fixture");
            std::future::pending::<()>().await;
        },
    );
    let error = AssertUnwindSafe(run).catch_unwind().await.unwrap_err();
    let message = error.downcast::<String>().unwrap();
    assert!(message.starts_with("synthetic fixture: watchdog (10s)"));
    assert!(message.contains("Elapsed(()); pending: wait for fixture ("));
    assert!(message.contains("completed: [(\"prepare fixture\", "));
}
