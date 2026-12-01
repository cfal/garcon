//! Panic boundaries for units of work whose ownership is restored on unwind.

use std::{
    any::Any,
    backtrace::Backtrace,
    cell::Cell,
    future::Future,
    io::{self, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    rc::Rc,
    sync::Once,
    task::{Context, Poll},
    time::Duration,
};

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{
    event_loop::spawn_started,
    log::{LOG_LEVEL_VARIABLE, LogMethod, Logger, ScopedLogger, Sink, configured_level},
};

#[derive(Debug)]
pub struct PanicReport {
    pub site: &'static str,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
}

impl PanicReport {
    /// The boundary that handles the report logs it, not the caller it answers.
    pub fn log(&self, logger: &dyn Logger, context: &str) {
        let location = self.location.as_deref().unwrap_or("unknown location");
        logger.error(&format!(
            "{context}: {} at {location}\nbacktrace:\n{}",
            self.summary(),
            self.backtrace
        ));
    }

    /// A single-line diagnostic without the stack or source location.
    pub fn summary(&self) -> String {
        let message = self.message.lines().next().unwrap_or_default();
        format!("{} panicked: {message}", self.site)
    }
}

struct CapturedPanic {
    location: Option<String>,
    backtrace: Backtrace,
}

thread_local! {
    static CONTAINED_DEPTH: Cell<usize> = const { Cell::new(0) };
    static CAPTURED_PANIC: Cell<Option<CapturedPanic>> = const { Cell::new(None) };
}

/// Installs the process panic hook before the binary starts runtime threads.
pub fn install_panic_hook() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let captured = CapturedPanic {
                location: info.location().map(ToString::to_string),
                backtrace: Backtrace::force_capture(),
            };
            if CONTAINED_DEPTH
                .try_with(Cell::get)
                .is_ok_and(|depth| depth > 0)
            {
                let _ = CAPTURED_PANIC.try_with(|slot| slot.set(Some(captured)));
            } else {
                report("uncontained", info.payload(), captured)
                    .log(&panic_logger("panic"), "process");
            }
        }));
    });
}

pub(crate) fn panic_logger(scope: &str) -> impl Logger {
    let raw = std::env::var(LOG_LEVEL_VARIABLE).ok();
    ScopedLogger::with_sink(scope, configured_level(raw.as_deref()), PanicStderr)
}

struct PanicStderr;

impl Sink for PanicStderr {
    fn write(&self, _method: LogMethod, line: &str) {
        // A closed stderr must not panic inside the panic hook.
        let _ = writeln!(io::stderr().lock(), "{line}");
    }
}

fn report(site: &'static str, payload: &(dyn Any + Send), captured: CapturedPanic) -> PanicReport {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    PanicReport {
        site,
        message: message.to_owned(),
        location: captured.location,
        backtrace: captured.backtrace.to_string(),
    }
}

/// Runs work whose guards and state mutations are safe to unwind. The caller
/// must retire state that it cannot prove is reusable after a panic.
pub fn contain_sync<T>(site: &'static str, f: impl FnOnce() -> T) -> Result<T, PanicReport> {
    CONTAINED_DEPTH.with(|depth| {
        let previous_depth = depth.replace(depth.get() + 1);
        // A guard may enter a nested boundary while the outer panic unwinds.
        let previous_capture = CAPTURED_PANIC.take();
        let _restore = defer(|| {
            CAPTURED_PANIC.set(previous_capture);
            depth.set(previous_depth);
        });
        catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
            let captured = CAPTURED_PANIC.take().unwrap_or_else(|| CapturedPanic {
                location: None,
                backtrace: Backtrace::force_capture(),
            });
            report(site, payload.as_ref(), captured)
        })
    })
}

/// Polls the inner future in place without adding a suspension or pre-poll.
pub fn contain_future<F: Future>(site: &'static str, future: F) -> ContainedFuture<F> {
    ContainedFuture {
        site,
        future: Some(Box::pin(future)),
        completed: false,
    }
}

#[must_use = "futures do nothing unless polled"]
pub struct ContainedFuture<F> {
    site: &'static str,
    future: Option<Pin<Box<F>>>,
    completed: bool,
}

impl<F: Future> Future for ContainedFuture<F> {
    type Output = Result<F::Output, PanicReport>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.completed {
            return Poll::Pending;
        }
        let Some(future) = this.future.as_mut() else {
            return Poll::Pending;
        };
        match contain_sync(this.site, || future.as_mut().poll(cx)) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(value)) => {
                this.completed = true;
                Poll::Ready(Ok(value))
            }
            Err(report) => {
                // An unfinished future may still own guards captured before its first poll.
                let _ = contain_sync(this.site, || drop(this.future.take()));
                Poll::Ready(Err(report))
            }
        }
    }
}

pub(crate) async fn log_contained<F: Future>(
    site: &'static str,
    logger: Rc<dyn Logger>,
    future: F,
) -> Result<F::Output, PanicReport> {
    let result = contain_future(site, future).await;
    if let Err(report) = &result {
        report.log(logger.as_ref(), "background task");
    }
    result
}

pub fn spawn_contained<F>(
    site: &'static str,
    logger: Rc<dyn Logger>,
    future: F,
) -> JoinHandle<Result<F::Output, PanicReport>>
where
    F: Future + 'static,
    F::Output: 'static,
{
    tokio::task::spawn_local(log_contained(site, logger, future))
}

/// Contains both the inline prefix and the later polls on the LocalSet.
pub fn spawn_started_contained<F>(
    site: &'static str,
    logger: Rc<dyn Logger>,
    future: F,
) -> JoinHandle<Result<F::Output, PanicReport>>
where
    F: Future + 'static,
    F::Output: 'static,
{
    spawn_started(log_contained(site, logger, future))
}

#[must_use = "a ScopeGuard dropped immediately runs its cleanup at once"]
pub struct ScopeGuard<F: FnOnce()> {
    cleanup: Option<F>,
}

impl<F: FnOnce()> ScopeGuard<F> {
    /// Cleanup may run during unwinding and must not panic.
    pub fn new(cleanup: F) -> Self {
        Self {
            cleanup: Some(cleanup),
        }
    }

    pub fn disarm(&mut self) {
        self.cleanup = None;
    }

    pub fn run_now(mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

impl<F: FnOnce()> Drop for ScopeGuard<F> {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

pub fn defer<F: FnOnce()>(cleanup: F) -> ScopeGuard<F> {
    ScopeGuard::new(cleanup)
}

#[derive(Clone)]
pub enum LoopPolicy {
    ContinueNextTick {
        max_consecutive: u32,
        cooldown: Duration,
    },
    RestartWithBackoff {
        base_backoff: Duration,
        max_backoff: Duration,
        max_consecutive: u32,
        on_exhausted: Option<CancellationToken>,
    },
    FatalShutdown {
        shutdown: CancellationToken,
    },
}

pub enum LoopStep {
    Continue,
    Done,
}

/// Runs each iteration under containment, including the call to create its
/// future. Healthy iterations retain their own cadence; only retries wait.
pub fn spawn_supervised_loop<F, Fut>(
    site: &'static str,
    logger: Rc<dyn Logger>,
    stop: CancellationToken,
    policy: LoopPolicy,
    mut run_once: F,
) -> JoinHandle<()>
where
    F: FnMut() -> Fut + 'static,
    Fut: Future<Output = LoopStep> + 'static,
{
    tokio::task::spawn_local(async move {
        let mut consecutive = 0_u32;
        let mut prior_delay = Duration::ZERO;
        loop {
            let step = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                step = contain_future(site, async { run_once().await }) => step,
            };
            match step {
                Ok(LoopStep::Continue) => {
                    consecutive = 0;
                    prior_delay = Duration::ZERO;
                    continue;
                }
                Ok(LoopStep::Done) => return,
                Err(report) => report.log(logger.as_ref(), "background loop"),
            }

            consecutive = consecutive.saturating_add(1);
            let delay = match &policy {
                LoopPolicy::FatalShutdown { shutdown } => {
                    shutdown.cancel();
                    return;
                }
                LoopPolicy::ContinueNextTick {
                    max_consecutive,
                    cooldown,
                } if consecutive < *max_consecutive => *cooldown,
                LoopPolicy::ContinueNextTick { .. } => return,
                LoopPolicy::RestartWithBackoff {
                    base_backoff,
                    max_backoff,
                    max_consecutive,
                    on_exhausted,
                } => {
                    if consecutive >= *max_consecutive {
                        if let Some(on_exhausted) = on_exhausted {
                            on_exhausted.cancel();
                        }
                        return;
                    }
                    let delay = if consecutive == 1 {
                        *base_backoff
                    } else {
                        prior_delay.saturating_mul(2)
                    };
                    delay.min(*max_backoff)
                }
            };
            prior_delay = delay;
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    })
}

pub mod test_fault {
    /// Plants a panic at an armed site in test builds only.
    #[inline(always)]
    pub fn maybe_panic(site: &'static str) {
        #[cfg(feature = "test-support")]
        imp::maybe_panic(site);
        #[cfg(not(feature = "test-support"))]
        let _ = site;
    }

    #[cfg(feature = "test-support")]
    pub use imp::{FaultArmGuard, arm_once, arm_times};

    #[cfg(feature = "test-support")]
    mod imp {
        use std::{
            cell::Cell,
            marker::PhantomData,
            rc::Rc,
            sync::{
                OnceLock,
                atomic::{AtomicUsize, Ordering},
            },
        };

        thread_local! {
            static ARMED: Cell<Option<(&'static str, usize)>> = const { Cell::new(None) };
        }

        #[must_use = "keep the fault armed through the operation under test"]
        pub struct FaultArmGuard {
            previous: Option<(&'static str, usize)>,
            thread_local: PhantomData<Rc<()>>,
        }

        impl Drop for FaultArmGuard {
            fn drop(&mut self) {
                ARMED.set(self.previous);
            }
        }

        pub fn arm_once(site: &'static str) -> FaultArmGuard {
            arm_times(site, 1)
        }

        pub fn arm_times(site: &'static str, times: usize) -> FaultArmGuard {
            FaultArmGuard {
                previous: ARMED.replace(Some((site, times))),
                thread_local: PhantomData,
            }
        }

        pub(super) fn maybe_panic(site: &'static str) {
            let armed = ARMED.with(|armed| {
                let (target, remaining) = armed.get()?;
                if target != site {
                    return None;
                }
                armed.set(Some((target, remaining.saturating_sub(1))));
                Some(remaining > 0)
            });
            if armed.unwrap_or_else(|| process_fault(site)) {
                panic!("test fault at {site}");
            }
        }

        fn process_fault(site: &str) -> bool {
            static FAULT: OnceLock<Option<(String, AtomicUsize)>> = OnceLock::new();
            let fault = FAULT.get_or_init(|| {
                let raw = std::env::var("GARCON_RS_TEST_PANIC_SITE").ok()?;
                let (site, count) = match raw.rsplit_once(':') {
                    Some((site, count)) => (site, count.parse().ok()?),
                    None => (raw.as_str(), 1),
                };
                Some((site.to_owned(), AtomicUsize::new(count)))
            });
            fault.as_ref().is_some_and(|(target, remaining)| {
                target == site
                    && remaining
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                        .is_ok()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, future::poll_fn, pin::pin, process::Command};

    use super::*;
    use crate::log::LogLevel;

    #[derive(Clone, Default)]
    struct Written(Rc<RefCell<Vec<(LogMethod, String)>>>);

    impl Sink for Written {
        fn write(&self, method: LogMethod, line: &str) {
            self.0.borrow_mut().push((method, line.to_owned()));
        }
    }

    #[test]
    fn first_poll_contains_a_panic_and_drops_captured_ownership() {
        struct Prefix<F: FnOnce()> {
            _held: ScopeGuard<F>,
        }

        impl<F: FnOnce()> Future for Prefix<F> {
            type Output = ();

            fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
                panic!("synthetic prefix");
            }
        }

        let dropped = Cell::new(false);
        let held = defer(|| dropped.set(true));
        let mut future = pin!(contain_future("test.prefix", Prefix { _held: held }));
        let cx = &mut Context::from_waker(std::task::Waker::noop());
        let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
            panic!("prefix panic was not returned in the first poll");
        };
        assert_eq!(report.site, "test.prefix");
        assert_eq!(report.message, "synthetic prefix");
        assert!(dropped.get());
        assert!(future.as_mut().poll(cx).is_pending());
    }

    #[test]
    fn contains_a_panic_after_suspension_and_drops_the_guard_first() {
        let held = Cell::new(false);
        let polls = Cell::new(0);
        let mut future = pin!(contain_future("test.resumed", async {
            held.set(true);
            let _ownership = defer(|| held.set(false));
            poll_fn(|_| {
                let polled = polls.replace(polls.get() + 1);
                if polled == 0 {
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
            panic!("synthetic continuation");
        }));
        let cx = &mut Context::from_waker(std::task::Waker::noop());
        assert!(future.as_mut().poll(cx).is_pending());
        assert!(held.get());
        let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
            panic!("resumed panic was not returned");
        };
        assert_eq!(polls.get(), 2);
        assert_eq!(report.message, "synthetic continuation");
        assert!(!held.get());
    }

    #[test]
    fn healthy_future_takes_exactly_its_inner_polls() {
        let polls = Cell::new(0);
        let mut future = pin!(contain_future(
            "test.polls",
            poll_fn(|_| match polls.replace(polls.get() + 1) {
                0 | 1 => Poll::Pending,
                _ => Poll::Ready(42),
            }),
        ));
        let cx = &mut Context::from_waker(std::task::Waker::noop());
        for n in 1..=2 {
            assert!(future.as_mut().poll(cx).is_pending());
            assert_eq!(polls.get(), n);
        }
        assert!(matches!(future.as_mut().poll(cx), Poll::Ready(Ok(42))));
        assert_eq!(polls.get(), 3);
    }

    #[test]
    fn nested_sync_boundaries_release_guards_and_keep_the_outer_panic() {
        let cleaned = Cell::new(false);
        let result = contain_sync("test.outer", || {
            let _cleanup = defer(|| {
                let nested = contain_sync("test.cleanup", || true);
                cleaned.set(matches!(nested, Ok(true)));
            });
            let inner = contain_sync("test.inner", || panic!("synthetic inner")).unwrap_err();
            assert_eq!(inner.message, "synthetic inner");
            panic!("synthetic outer");
        });
        assert!(cleaned.get());
        assert_eq!(result.unwrap_err().message, "synthetic outer");
    }

    #[test]
    fn installed_hook_emits_one_log_per_panic() {
        const CHILD: &str = "GARCON_TEST_PANIC_HOOK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "panic_containment::tests::installed_hook_emits_one_log_per_panic",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env(LOG_LEVEL_VARIABLE, "error")
                .env("GARCON_RS_TEST_PANIC_SITE", "test.external:1")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stderr}");
            assert_eq!(stderr.matches("caught-hook-test").count(), 1, "{stderr}");
            assert_eq!(stderr.matches("unhandled-hook-test").count(), 1, "{stderr}");
            assert!(stderr.contains("[test] handler: test.hook panicked: caught-hook-test"));
            assert!(stderr.contains("[panic] process: uncontained panicked: unhandled-hook-test"));
            assert_eq!(
                stderr.lines().filter(|line| *line == "backtrace:").count(),
                2,
                "{stderr}"
            );
            return;
        }

        install_panic_hook();
        install_panic_hook();
        let line = Cell::new(0);
        let report = contain_sync("test.hook", || {
            let _cleanup = defer(|| {
                let _ = contain_sync("test.cleanup", || ());
            });
            line.set(line!() + 1);
            panic!("caught-hook-test");
        })
        .unwrap_err();
        assert!(
            report
                .location
                .as_deref()
                .is_some_and(|s| s.contains(&format!(":{}:", line.get()))),
            "{report:?}"
        );
        assert!(!report.backtrace.is_empty());
        report.log(
            &ScopedLogger::with_sink("test", LogLevel::Error, PanicStderr),
            "handler",
        );
        let _ = catch_unwind(|| panic!("unhandled-hook-test"));
        #[cfg(feature = "test-support")]
        {
            let injected =
                contain_sync("test.external", || test_fault::maybe_panic("test.external"));
            assert_eq!(injected.unwrap_err().message, "test fault at test.external");
            test_fault::maybe_panic("test.external");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn supervisor_restarts_after_a_tick_before_exhaustion() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let logs = Written::default();
                let logger = Rc::new(ScopedLogger::with_sink(
                    "test",
                    LogLevel::Error,
                    logs.clone(),
                ));
                let ticks = Rc::new(Cell::new(0));
                let elapsed = tokio::time::Instant::now();
                let handle = spawn_supervised_loop(
                    "test.tick",
                    logger,
                    CancellationToken::new(),
                    LoopPolicy::ContinueNextTick {
                        max_consecutive: 2,
                        cooldown: Duration::from_secs(1),
                    },
                    {
                        let ticks = ticks.clone();
                        move || {
                            if ticks.replace(ticks.get() + 1) == 0 {
                                panic!("synthetic tick");
                            }
                            std::future::ready(LoopStep::Done)
                        }
                    },
                );
                handle.await.unwrap();
                assert_eq!(ticks.get(), 2);
                assert_eq!(elapsed.elapsed(), Duration::from_secs(1));
                let logs = logs.0.borrow();
                assert_eq!(logs.len(), 1);
                assert_eq!(logs[0].0, LogMethod::Error);
                assert!(logs[0].1.contains("synthetic tick"));
            })
            .await;
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn fault_count_is_scoped_to_the_arming_guard() {
        let arm = test_fault::arm_times("test.fault", 2);
        test_fault::maybe_panic("test.other");
        for _ in 0..2 {
            assert!(contain_sync("test.hook", || test_fault::maybe_panic("test.fault")).is_err());
        }
        test_fault::maybe_panic("test.fault");
        drop(arm);
        test_fault::maybe_panic("test.fault");
    }
}
