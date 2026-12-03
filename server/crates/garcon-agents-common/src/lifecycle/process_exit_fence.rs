//! Ports `server/legacy/server-agents/common/src/lifecycle/process-exit-fence.ts`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use futures::future::{LocalBoxFuture, join_all};
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{ScopeGuard, contain_future, contain_sync, defer, test_fault};
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use tokio::sync::watch;

use crate::execution::admission::assert_execution_open;

use super::process_control::{TerminationSignal, terminate_gracefully};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminationTimings {
    pub term_ms: u64,
    pub kill_ms: u64,
}

pub trait TerminatingProcess {
    /// Settles once the process has exited, and fails when its exit can no
    /// longer be observed.
    fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>>;
    /// Sends the signal to the process.
    fn kill(&self, signal: TerminationSignal) -> io::Result<()>;
}

#[derive(Debug, thiserror::Error)]
#[error("A previous process for this session has not exited")]
pub struct PreviousProcessNotExited;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("Unconfirmed child exit: {}", .keys.join(", "))]
pub struct UnconfirmedProcessExit {
    keys: Vec<String>,
}

impl UnconfirmedProcessExit {
    pub fn new(mut keys: Vec<String>) -> Self {
        keys.sort_unstable();
        keys.dedup();
        Self { keys }
    }

    pub fn keys(&self) -> &[String] {
        &self.keys
    }
}

pub const DEFAULT_TIMINGS: TerminationTimings = TerminationTimings {
    term_ms: 5_000,
    kill_ms: 5_000,
};

// One termination attempt. Its outcome is `None` until the attempt settles.
struct Attempt {
    outcome: watch::Sender<Option<bool>>,
    observed: watch::Sender<Option<bool>>,
}

type Pending = Rc<RefCell<HashMap<String, Vec<Rc<Attempt>>>>>;

/// A timed-out kill remains an admission fence until the direct child's exit
/// is observed.
pub struct ProcessExitFence {
    timings: TerminationTimings,
    pending: Pending,
}

impl Default for ProcessExitFence {
    fn default() -> Self {
        Self::new(DEFAULT_TIMINGS)
    }
}

impl ProcessExitFence {
    pub fn new(timings: TerminationTimings) -> Self {
        Self {
            timings,
            pending: Rc::default(),
        }
    }

    pub fn assert_clear(&self, key: &str) -> Result<(), PreviousProcessNotExited> {
        if self
            .pending
            .borrow()
            .get(key)
            .is_some_and(|pending| !pending.is_empty())
        {
            return Err(PreviousProcessNotExited);
        }
        Ok(())
    }

    /// Sends `SIGTERM` and resolves once the exit is observed. `SIGKILL`
    /// follows after the term grace, and the attempt resolves `false` when
    /// the kill grace passes without an exit; the fence then holds until the
    /// exit is observed anyway.
    pub fn terminate<F>(
        &self,
        key: &str,
        process: Rc<dyn TerminatingProcess>,
        on_exit: F,
    ) -> impl Future<Output = bool> + use<F>
    where
        F: FnOnce() + 'static,
    {
        let (outcome, mut settled) = watch::channel(None);
        let (observed, observed_by_attempt) = watch::channel(None);
        let attempt = Rc::new(Attempt { outcome, observed });
        self.pending
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .push(attempt.clone());

        // The reaction on `exited` outlives the attempt: when the exit is
        // observed, it reports the exit, clears the fence, and only then
        // settles what the attempt waits for.
        let lost_observation = settle_abandoned(&attempt.observed);
        let exit = contain_sync("process_exit_fence.observe", || {
            test_fault::maybe_panic("process_exit_fence.observe");
            process.exited()
        });
        let map = Rc::clone(&self.pending);
        let key = key.to_owned();
        let finished_attempt = attempt.clone();
        tokio::task::spawn_local(async move {
            let _lost_observation = lost_observation;
            let exit = match exit {
                Ok(exit) => {
                    contain_future("process_exit_fence.wait_exit", async move {
                        let result = exit.await;
                        test_fault::maybe_panic("process_exit_fence.wait_exit");
                        result
                    })
                    .await
                }
                Err(report) => Err(report),
            };
            match exit {
                Ok(Ok(())) => {}
                Ok(Err(())) => return,
                Err(report) => {
                    report.log(
                        &create_logger("process-exit-fence"),
                        "Child exit observation failed",
                    );
                    return;
                }
            }

            // Exit is confirmed even if the owner's notification fails.
            let _confirmed = defer(|| {
                let mut map = map.borrow_mut();
                if let Some(pending) = map.get_mut(&key) {
                    pending.retain(|other| !Rc::ptr_eq(other, &finished_attempt));
                    if pending.is_empty() {
                        map.remove(&key);
                    }
                }
                drop(map);
                finished_attempt.observed.send_replace(Some(true));
            });
            if let Err(report) = contain_sync("process_exit_fence.on_exit", on_exit) {
                report.log(
                    &create_logger("process-exit-fence"),
                    "Child exit callback failed",
                );
            }
        });

        // Exit observation, not signal delivery, releases admission.
        let abandoned_termination = settle_abandoned(&attempt.outcome);
        let termination = terminate_gracefully(
            Duration::from_millis(self.timings.term_ms),
            Duration::from_millis(self.timings.kill_ms),
            move |signal| {
                if let Err(report) =
                    contain_sync("process_exit_fence.signal", || process.kill(signal))
                {
                    report.log(&create_logger("process-exit-fence"), "Child signal failed");
                }
                Ok::<_, std::convert::Infallible>(())
            },
            move |deadline| exited_by(observed_by_attempt.clone(), deadline),
        );
        tokio::task::spawn_local(async move {
            let _abandoned_termination = abandoned_termination;
            attempt
                .outcome
                .send_replace(Some(termination.await.is_ok_and(|exit| exit.is_some())));
        });

        async move {
            settled
                .wait_for(|outcome| outcome.is_some())
                .await
                .ok()
                .and_then(|outcome| *outcome)
                .unwrap_or(false)
        }
    }

    pub async fn wait(
        &self,
        key: &str,
        admission: Option<&dyn AgentExecutionAdmission>,
    ) -> ExecutorResult<()> {
        let assert_open = || admission.map_or(Ok(()), assert_execution_open);
        assert_open()?;
        loop {
            let attempts: Vec<_> = {
                let pending = self.pending.borrow();
                let Some(pending) = pending.get(key) else {
                    return Ok(());
                };
                pending
                    .iter()
                    .map(|attempt| attempt.outcome.subscribe())
                    .collect()
            };
            let settled = async move {
                let mut outcomes = Vec::with_capacity(attempts.len());
                for mut attempt in attempts {
                    outcomes.push(
                        attempt
                            .wait_for(|outcome| outcome.is_some())
                            .await
                            .ok()
                            .and_then(|outcome| *outcome),
                    );
                }
                outcomes
            };
            let outcomes = match admission {
                None => settled.await,
                Some(admission) => {
                    tokio::select! {
                        biased;
                        _ = admission.signal().cancelled() => return assert_open(),
                        outcomes = settled => outcomes,
                    }
                }
            };
            assert_open()?;
            if outcomes.into_iter().any(|outcome| outcome == Some(false)) {
                return Err(PreviousProcessNotExited.into());
            }
        }
    }

    /// Waits for every observable exit, even past the termination deadline.
    /// A permanently lost observation stays fenced and is reported after the
    /// other children settle.
    pub async fn drain(&self) -> Result<(), UnconfirmedProcessExit> {
        loop {
            let mut failed = Vec::new();
            let mut pending = Vec::new();
            for (key, attempts) in self.pending.borrow().iter() {
                for attempt in attempts {
                    if *attempt.observed.borrow() == Some(false)
                        && attempt.outcome.borrow().is_some()
                    {
                        failed.push(key.clone());
                    } else {
                        pending.push(attempt.clone());
                    }
                }
            }
            if pending.is_empty() {
                return if failed.is_empty() {
                    Ok(())
                } else {
                    Err(UnconfirmedProcessExit::new(failed))
                };
            }
            join_all(pending.into_iter().map(|attempt| async move {
                let mut observed = attempt.observed.subscribe();
                if observed
                    .wait_for(Option::is_some)
                    .await
                    .is_ok_and(|exit| *exit == Some(false))
                {
                    // A failed observer must not leave a later signal behind shutdown.
                    let _ = attempt.outcome.subscribe().wait_for(Option::is_some).await;
                }
            }))
            .await;
        }
    }
}

fn settle_abandoned(sender: &watch::Sender<Option<bool>>) -> ScopeGuard<impl FnOnce() + use<>> {
    let sender = sender.clone();
    defer(move || {
        sender.send_if_modified(|outcome| {
            if outcome.is_none() {
                *outcome = Some(false);
                true
            } else {
                false
            }
        });
    })
}

async fn exited_by(
    mut observed: watch::Receiver<Option<bool>>,
    deadline: tokio::time::Instant,
) -> Option<()> {
    match tokio::time::timeout_at(deadline, observed.wait_for(|observed| observed.is_some())).await
    {
        Ok(Ok(observed)) if *observed == Some(true) => Some(()),
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::process::Stdio;
    use std::rc::Rc;

    use super::*;
    use garcon_base::errors::NamedError;
    use tokio::io::AsyncReadExt;
    use tokio::process::{Child, Command};
    use tokio::task::LocalSet;
    use tokio_util::sync::CancellationToken;

    /// Whether `error` is the reason a signal aborted with when nothing gave it one.
    fn aborted(error: &(dyn std::error::Error + 'static)) -> bool {
        error
            .downcast_ref::<NamedError>()
            .is_some_and(|error| error.name == "AbortError")
    }

    #[derive(Default)]
    struct Admission {
        signal: CancellationToken,
        reason: Option<&'static str>,
    }

    #[async_trait::async_trait(?Send)]
    impl AgentExecutionAdmission for Admission {
        fn signal(&self) -> &CancellationToken {
            &self.signal
        }

        fn abort_reason(&self) -> Option<String> {
            self.reason.map(str::to_owned)
        }

        async fn mark_started(&self) -> ExecutorResult<()> {
            Ok(())
        }
    }

    /// A real child process, with one task observing its exit as the transports do.
    struct Shell {
        pid: u32,
        exit: watch::Receiver<Option<Result<(), ()>>>,
    }

    impl Shell {
        async fn spawn(script: &str) -> Rc<Self> {
            let mut child: Child = Command::new("sh")
                .args(["-c", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let ready = tokio::time::timeout(Duration::from_secs(5), stdout.read_u8())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ready, b'!');
            let pid = child.id().unwrap();
            let (exit, observed) = watch::channel(None);
            tokio::task::spawn_local(async move {
                let status = child.wait().await;
                exit.send_replace(Some(status.map(|_| ()).map_err(|_| ())));
            });
            Rc::new(Self {
                pid,
                exit: observed,
            })
        }
    }

    impl TerminatingProcess for Shell {
        fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
            let mut exit = self.exit.clone();
            Box::pin(async move {
                exit.wait_for(|exit| exit.is_some())
                    .await
                    .ok()
                    .and_then(|exit| *exit)
                    .unwrap_or(Err(()))
            })
        }

        fn kill(&self, signal: TerminationSignal) -> io::Result<()> {
            crate::lifecycle::process_control::signal_process(
                self.pid.try_into().map_err(io::Error::other)?,
                signal,
            )
        }
    }

    /// A process whose exit and signals a test controls.
    struct Scripted {
        exit: watch::Sender<Option<Result<(), ()>>>,
        signals: RefCell<Vec<TerminationSignal>>,
    }

    impl Scripted {
        fn new() -> Rc<Self> {
            let (exit, _) = watch::channel(None);
            Rc::new(Self {
                exit,
                signals: RefCell::default(),
            })
        }
    }

    impl TerminatingProcess for Scripted {
        fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
            let mut exit = self.exit.subscribe();
            Box::pin(async move {
                exit.wait_for(|exit| exit.is_some())
                    .await
                    .ok()
                    .and_then(|exit| *exit)
                    .unwrap_or(Err(()))
            })
        }

        fn kill(&self, signal: TerminationSignal) -> io::Result<()> {
            self.signals.borrow_mut().push(signal);
            Ok(())
        }
    }

    const PATIENT: TerminationTimings = TerminationTimings {
        term_ms: 5_000,
        kill_ms: 5_000,
    };

    #[tokio::test]
    async fn a_process_that_exits_on_sigterm_is_reported_and_clears_the_fence() {
        const SCRIPT: &str = "printf '!'; exec sleep 30";
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let exits = Rc::new(Cell::new(0));
                let observed = Rc::clone(&exits);
                let shell = Shell::spawn(SCRIPT).await;
                let attempt =
                    fence.terminate("session", shell, move || observed.set(observed.get() + 1));
                assert!(matches!(
                    fence.assert_clear("session"),
                    Err(PreviousProcessNotExited)
                ));

                let exited = tokio::time::timeout(Duration::from_secs(10), attempt)
                    .await
                    .unwrap();

                assert!(exited);
                assert_eq!(exits.get(), 1);
                fence.assert_clear("session").unwrap();
                fence.wait("session", None).await.unwrap();

                let output = Command::new("bun")
                    .arg(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/oracles/process-exit-fence.ts"
                    ))
                    .arg(SCRIPT)
                    .output()
                    .await
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let outcome = serde_json::json!({ "exited": exited, "exitCallbacks": exits.get() });
                assert_eq!(serde_json::to_vec(&outcome).unwrap(), output.stdout);
            })
            .await;
    }

    #[tokio::test]
    async fn a_process_that_ignores_sigterm_is_killed() {
        LocalSet::new()
            .run_until(async {
                let timings = TerminationTimings {
                    term_ms: 50,
                    kill_ms: 5_000,
                };
                let fence = ProcessExitFence::new(timings);
                let exits = Rc::new(Cell::new(0));
                let observed = Rc::clone(&exits);
                let shell = Shell::spawn("trap '' TERM; printf '!'; exec sleep 30").await;

                let exited = tokio::time::timeout(
                    Duration::from_secs(10),
                    fence.terminate("session", shell, move || observed.set(observed.get() + 1)),
                )
                .await
                .unwrap();

                assert!(exited);
                assert_eq!(exits.get(), 1);
                fence.assert_clear("session").unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn an_unconfirmed_exit_keeps_the_fence_until_it_is_observed() {
        LocalSet::new()
            .run_until(async {
                let timings = TerminationTimings {
                    term_ms: 10,
                    kill_ms: 10,
                };
                let fence = ProcessExitFence::new(timings);
                let process = Scripted::new();
                let attempt = fence.terminate("session", process.clone(), || {});

                assert!(!attempt.await);
                assert_eq!(
                    *process.signals.borrow(),
                    [TerminationSignal::Sigterm, TerminationSignal::Sigkill]
                );
                assert!(matches!(
                    fence.assert_clear("session"),
                    Err(PreviousProcessNotExited)
                ));
                let error = fence.wait("session", None).await.unwrap_err();
                assert!(error.is::<PreviousProcessNotExited>());

                // The exit observed later clears the fence without another wait.
                process.exit.send_replace(Some(Ok(())));
                tokio::task::yield_now().await;
                fence.assert_clear("session").unwrap();
                fence.wait("session", None).await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn a_lost_exit_observation_never_clears_the_fence() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let process = Scripted::new();
                let attempt = fence.terminate("session", process.clone(), || {});
                process.exit.send_replace(Some(Err(())));

                assert!(!attempt.await);
                assert_eq!(
                    *process.signals.borrow(),
                    [TerminationSignal::Sigterm, TerminationSignal::Sigkill]
                );
                assert!(matches!(
                    fence.wait("session", None).await,
                    Err(error) if error.is::<PreviousProcessNotExited>()
                ));
            })
            .await;
    }

    #[tokio::test]
    async fn wait_returns_once_every_pending_exit_is_observed() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let first = Scripted::new();
                let second = Scripted::new();
                let _first_attempt = fence.terminate("session", first.clone(), || {});
                let _second_attempt = fence.terminate("session", second.clone(), || {});
                let waiting = fence.wait("session", None);
                tokio::pin!(waiting);
                assert!(futures::poll!(waiting.as_mut()).is_pending());

                first.exit.send_replace(Some(Ok(())));
                assert!(futures::poll!(waiting.as_mut()).is_pending());
                second.exit.send_replace(Some(Ok(())));

                waiting.await.unwrap();
                fence.assert_clear("session").unwrap();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drain_waits_for_every_exit_after_bounded_attempts_expire() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(TerminationTimings {
                    term_ms: 1,
                    kill_ms: 1,
                });
                let first = Scripted::new();
                let second = Scripted::new();
                let a = fence.terminate("first", first.clone(), || {});
                let b = fence.terminate("second", second.clone(), || {});
                assert_eq!(tokio::join!(a, b), (false, false));
                let mut drain = std::pin::pin!(fence.drain());
                assert!(futures::poll!(&mut drain).is_pending());

                fence.wait("first", None).await.unwrap_err();
                first.exit.send_replace(Some(Ok(())));
                tokio::task::yield_now().await;
                fence.assert_clear("first").unwrap();
                assert!(futures::poll!(&mut drain).is_pending());

                second.exit.send_replace(Some(Ok(())));
                drain.await.unwrap();
                fence.assert_clear("second").unwrap();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn drain_reports_a_lost_observation_after_joining_the_other_child() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let lost = Scripted::new();
                let confirmed = Scripted::new();
                let lost_attempt =
                    fence.terminate("lost", lost.clone(), || panic!("unobserved exit"));
                let reap_count = Rc::new(Cell::new(0));
                let _confirmed = fence.terminate("confirmed", confirmed.clone(), {
                    let reap_count = reap_count.clone();
                    move || reap_count.set(reap_count.get() + 1)
                });
                lost.exit.send_replace(Some(Err(())));
                assert!(!lost_attempt.await);

                let mut drain = std::pin::pin!(fence.drain());
                assert!(futures::poll!(&mut drain).is_pending());
                confirmed.exit.send_replace(Some(Ok(())));
                let error = tokio::time::timeout(Duration::from_secs(1), drain)
                    .await
                    .expect("drain hung after the last observable exit")
                    .unwrap_err();

                assert_eq!(error.keys(), ["lost"]);
                assert_eq!(reap_count.get(), 1);
                assert_eq!(
                    lost.signals.borrow().as_slice(),
                    [TerminationSignal::Sigterm, TerminationSignal::Sigkill]
                );
                assert!(fence.assert_clear("lost").is_err());
                fence.assert_clear("confirmed").unwrap();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_observer_panic_reports_only_the_unconfirmed_child() {
        LocalSet::new()
            .run_until(async {
                for site in ["process_exit_fence.observe", "process_exit_fence.wait_exit"] {
                    let fence = ProcessExitFence::new(PATIENT);
                    let lost = Scripted::new();
                    let healthy = Scripted::new();
                    let _fault = test_fault::arm_once(site);
                    let lost_attempt = fence.terminate("lost", lost.clone(), || {});
                    // Only the lost observer can reach the post-await site until this settles.
                    lost.exit.send_replace(Some(Ok(())));
                    assert!(!lost_attempt.await);
                    let next = fence.terminate("healthy", healthy.clone(), || {});

                    let mut drain = std::pin::pin!(fence.drain());
                    assert!(futures::poll!(&mut drain).is_pending());
                    healthy.exit.send_replace(Some(Ok(())));
                    let error = tokio::time::timeout(Duration::from_secs(1), drain)
                        .await
                        .expect("an observer panic left drain pending")
                        .unwrap_err();
                    assert_eq!(error.keys(), ["lost"]);
                    assert!(fence.assert_clear("lost").is_err());
                    fence.assert_clear("healthy").unwrap();
                    assert!(next.await);
                }
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_exit_callback_still_releases_the_confirmed_attempt() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let first = Scripted::new();
                let second = Scripted::new();
                let _fault = test_fault::arm_once("process_exit_fence.on_exit");
                let reached_tail = Rc::new(Cell::new(false));
                let a = fence.terminate("session", first.clone(), {
                    let reached_tail = reached_tail.clone();
                    move || {
                        test_fault::maybe_panic("process_exit_fence.on_exit");
                        reached_tail.set(true);
                    }
                });
                let b = fence.terminate("session", second.clone(), || {});
                first.exit.send_replace(Some(Ok(())));
                assert!(a.await);
                assert!(!reached_tail.get());
                assert!(fence.assert_clear("session").is_err());

                let mut drain = std::pin::pin!(fence.drain());
                assert!(futures::poll!(&mut drain).is_pending());
                second.exit.send_replace(Some(Ok(())));
                tokio::time::timeout(Duration::from_secs(1), drain)
                    .await
                    .expect("a callback panic left drain pending")
                    .unwrap();
                assert!(b.await);
                fence.assert_clear("session").unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn wait_stops_when_the_caller_aborts() {
        LocalSet::new()
            .run_until(async {
                let fence = ProcessExitFence::new(PATIENT);
                let process = Scripted::new();
                let _attempt = fence.terminate("session", process, || {});
                let admission = Admission {
                    reason: Some("Cancelled while waiting for a previous process"),
                    ..Default::default()
                };
                let waiting = fence.wait("session", Some(&admission));
                tokio::pin!(waiting);
                assert!(futures::poll!(waiting.as_mut()).is_pending());

                admission.signal.cancel();

                assert_eq!(
                    waiting.await.unwrap_err().to_string(),
                    "Cancelled while waiting for a previous process",
                );
                assert!(matches!(
                    fence.assert_clear("session"),
                    Err(PreviousProcessNotExited)
                ));

                let anonymous = Admission::default();
                anonymous.signal.cancel();
                let error = fence.wait("session", Some(&anonymous)).await.unwrap_err();
                assert!(aborted(error.as_ref()));
            })
            .await;
    }

    #[test]
    fn a_session_without_a_pending_exit_is_clear() {
        let fence = ProcessExitFence::default();
        fence.assert_clear("session").unwrap();
        assert_eq!(fence.timings, DEFAULT_TIMINGS);
    }
}
