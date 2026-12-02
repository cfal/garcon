//! Panic boundaries for units of work whose ownership is restored on unwind.
//!
//! A guard releases when it is dropped and is disarmed when its work
//! completes, so it releases alike on a panic and when its task is simply
//! dropped. It never asks `std::thread::panicking()`: a contained future is
//! dropped after `catch_unwind` has returned, when that reports false, and a
//! dropped task is not panicking either. The workspace structure test
//! rejects it in production code.
//!
//! Every panic log line, contained or not, is a message followed by JSON
//! fields: `error` (the report's summary), `location` (the panic's source
//! location, or null) and `backtrace`, then the site's own context fields.
//! A provider logger takes the same fields through [`PanicReport::log_agent`];
//! [`PanicReport::warn_agent`] logs at warn level where the original logs a
//! caught error, and its `error` is the bare panic message, as the original's
//! line carries the thrown message.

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

use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{
    event_loop::spawn_started,
    log::{
        AgentLogFields, LOG_LEVEL_VARIABLE, LogLevel, LogMethod, Logger, ScopedLogger, Sink,
        configured_level, line_with_fields,
    },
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
    pub fn log(&self, logger: &dyn Logger, message: &str) {
        self.log_with(logger, message, &[]);
    }

    /// Logs the report with the site's context fields after its own. Never
    /// unwinds: callers release state after logging, so a logger that panics
    /// is contained and both lines go to stderr instead.
    pub fn log_with(&self, logger: &dyn Logger, message: &str, context: &[(&str, Value)]) {
        let fields = self.log_fields(context);
        log_or_fall_back(message, &fields, || {
            logger.error(&line_with_fields(message, &fields));
        });
    }

    /// Logs the report at error level through a provider logger, with the
    /// fields of [`Self::log_with`]. Never unwinds, as `log_with`.
    pub fn log_agent(&self, logger: &dyn AgentLogger, message: &str, context: &[(&str, Value)]) {
        let fields = self.log_fields(context);
        log_or_fall_back(message, &fields, || logger.error(message, Some(&fields)));
    }

    /// Logs the report at warn level through a provider logger, where the
    /// original logs a caught error: `error` is the bare panic message instead
    /// of the summary. Never unwinds, as `log_with`.
    pub fn warn_agent(&self, logger: &dyn AgentLogger, message: &str, context: &[(&str, Value)]) {
        let mut fields = self.log_fields(context);
        fields.insert(
            "error".to_owned(),
            Opaque::from_value(Value::String(self.message.clone())),
        );
        log_or_fall_back(message, &fields, || logger.warn(message, Some(&fields)));
    }

    /// Writes the report to stderr without entering a boundary, whose
    /// thread-locals the hook may run after they are destroyed.
    fn log_uncontained(&self, message: &str) {
        uncontained_logger().error(&line_with_fields(message, &self.log_fields(&[])));
    }

    /// The fields of the report's log line, for a logger that takes fields.
    /// A context field cannot replace `error`, `location` or `backtrace`.
    pub fn log_fields(&self, context: &[(&str, Value)]) -> IndexMap<String, Opaque> {
        let location = self.location.clone().map_or(Value::Null, Value::String);
        let mut fields: AgentLogFields = [
            ("error", Value::String(self.summary())),
            ("location", location),
            ("backtrace", Value::String(self.backtrace.clone())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect();
        for (key, value) in context {
            fields
                .entry((*key).to_owned())
                .or_insert_with(|| Opaque::from_value(value.clone()));
        }
        fields
    }

    /// A single-line diagnostic without the stack or source location.
    pub fn summary(&self) -> String {
        let message = self.message.lines().next().unwrap_or_default();
        format!("{} panicked: {message}", self.site)
    }
}

struct CapturedPanic {
    message: String,
    location: Option<String>,
    backtrace: Backtrace,
}

impl CapturedPanic {
    fn into_report(self, site: &'static str) -> PanicReport {
        PanicReport {
            site,
            message: self.message,
            location: self.location,
            backtrace: self.backtrace.to_string(),
        }
    }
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
                message: payload_message(info.payload()).to_owned(),
                location: info.location().map(ToString::to_string),
                backtrace: Backtrace::force_capture(),
            };
            if !CONTAINED_DEPTH
                .try_with(Cell::get)
                .is_ok_and(|depth| depth > 0)
            {
                captured
                    .into_report("uncontained")
                    .log_uncontained("Uncontained panic");
                return;
            }
            // Nested boundaries set aside the capture of the panic they interrupt,
            // so a capture still held here belongs to a panic unwinding outside
            // any of them: this panic escapes a destructor during that unwind and
            // the process aborts. A plain catch_unwind inside the boundary also
            // leaves its capture behind, and a later panic in the same boundary
            // logs here as well.
            let _ = CAPTURED_PANIC.try_with(|slot| match slot.take() {
                Some(unwinding) => {
                    unwinding
                        .into_report("unwinding")
                        .log_uncontained("Unwinding panic");
                    captured
                        .into_report("uncontained")
                        .log_uncontained("Uncontained panic");
                }
                None => slot.set(Some(captured)),
            });
        }));
    });
}

/// Runs a logger call that may panic; when it does, the line and the logger's
/// own panic go to stderr instead, so the caller's cleanup after it still runs.
fn log_or_fall_back(message: &str, fields: &AgentLogFields, log: impl FnOnce()) {
    if let Err(failed) = contain_sync("panic_report.log", log) {
        uncontained_logger().error(&line_with_fields(message, fields));
        failed.log_uncontained("Logger panicked while logging a panic report");
    }
}

/// Ignores the configured level: like the default hook, a crash always prints.
fn uncontained_logger() -> impl Logger {
    ScopedLogger::with_sink("panic", LogLevel::Error, PanicStderr)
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

fn payload_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload")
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
            let message = payload_message(payload.as_ref()).to_owned();
            match CAPTURED_PANIC.take() {
                Some(captured) => CapturedPanic {
                    message,
                    ..captured
                },
                None => CapturedPanic {
                    message,
                    location: None,
                    backtrace: Backtrace::force_capture(),
                },
            }
            .into_report(site)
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
                if let Err(dropped) = contain_sync(this.site, || drop(this.future.take())) {
                    dropped.log(
                        &panic_logger("panic"),
                        "Panic while dropping a panicked future",
                    );
                }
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
        report.log(logger.as_ref(), "Background task panicked");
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
    cleanup: Cell<Option<F>>,
}

impl<F: FnOnce()> ScopeGuard<F> {
    /// Cleanup may run during unwinding and must not panic.
    pub fn new(cleanup: F) -> Self {
        Self {
            cleanup: Cell::new(Some(cleanup)),
        }
    }

    /// Takes `&self`, so a guard shared by reference, held in an `Rc` or moved
    /// into a closure can still be disarmed.
    pub fn disarm(&self) {
        drop(self.cleanup.take());
    }

    pub fn run_now(self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

impl<F: FnOnce()> Drop for ScopeGuard<F> {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.get_mut().take() {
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
///
/// Cancelling `stop` drops the iteration in flight. A loop whose admitted
/// iteration must finish during shutdown contains each callback in its own
/// loop instead, as the scheduled-prompt loop does.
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
                Err(report) => report.log(logger.as_ref(), "Background loop panicked"),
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
        #[cfg(any(test, feature = "test-support"))]
        imp::maybe_panic(site);
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = site;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub use imp::{FaultArmGuard, arm_once, arm_times};

    #[cfg(any(test, feature = "test-support"))]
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

    const CHILD: &str = "GARCON_TEST_PANIC_HOOK_CHILD";

    #[derive(Clone, Default)]
    struct Written(Rc<RefCell<Vec<(LogMethod, String)>>>);

    impl Sink for Written {
        fn write(&self, method: LogMethod, line: &str) {
            self.0.borrow_mut().push((method, line.to_owned()));
        }
    }

    struct PanicsOnDrop(&'static str);

    impl Drop for PanicsOnDrop {
        fn drop(&mut self) {
            panic!("{}", self.0);
        }
    }

    fn in_child() -> bool {
        std::env::var_os(CHILD).is_some()
    }

    /// The error of the one stderr line after `prefix`, whose fields must start
    /// with exactly error, location and backtrace.
    fn logged_error(stderr: &str, prefix: &str) -> String {
        let lines: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        let fields: IndexMap<String, Value> = garcon_js::json::from_str(lines[0]).unwrap();
        assert_eq!(
            fields.keys().collect::<Vec<_>>(),
            ["error", "location", "backtrace"],
            "{stderr}"
        );
        assert!(fields["location"].is_string(), "{stderr}");
        assert!(
            fields["backtrace"]
                .as_str()
                .is_some_and(|trace| !trace.is_empty()),
            "{stderr}"
        );
        fields["error"].as_str().unwrap().to_owned()
    }

    /// Reruns one test in a child process, where the hook is process-wide.
    fn run_child(test: &str, envs: &[(&str, &str)]) -> (bool, String) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("panic_containment::tests::{test}"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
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
    fn a_report_logs_error_location_and_backtrace_before_its_context_fields() {
        let logs = Written::default();
        let logger = ScopedLogger::with_sink("test", LogLevel::Error, logs.clone());
        let report = PanicReport {
            site: "test.fields",
            message: "first line\nsecond line".to_owned(),
            location: None,
            backtrace: "frames".to_owned(),
        };
        report.log_with(
            &logger,
            "Synthetic unit panicked",
            &[
                ("chatId", Value::from("chat-1")),
                ("error", Value::from("replaced")),
            ],
        );
        report.log(&logger, "Synthetic unit panicked");
        assert_eq!(
            *logs.0.borrow(),
            [
                (
                    LogMethod::Error,
                    r#"[test] Synthetic unit panicked {"error":"test.fields panicked: first line","location":null,"backtrace":"frames","chatId":"chat-1"}"#
                        .to_owned()
                ),
                (
                    LogMethod::Error,
                    r#"[test] Synthetic unit panicked {"error":"test.fields panicked: first line","location":null,"backtrace":"frames"}"#
                        .to_owned()
                ),
            ]
        );
    }

    #[derive(Default)]
    struct AgentLines(RefCell<Vec<(&'static str, String, String)>>);

    impl AgentLines {
        fn push(
            &self,
            level: &'static str,
            message: &str,
            fields: Option<&IndexMap<String, Opaque>>,
        ) {
            self.0.borrow_mut().push((
                level,
                message.to_owned(),
                serde_json::to_string(&fields).unwrap(),
            ));
        }
    }

    impl AgentLogger for AgentLines {
        fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
            self.push("debug", message, fields);
        }
        fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
            self.push("info", message, fields);
        }
        fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
            self.push("warn", message, fields);
        }
        fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
            self.push("error", message, fields);
        }
    }

    fn agent_report() -> PanicReport {
        PanicReport {
            site: "test.agent",
            message: "first line\nsecond line".to_owned(),
            location: Some("src/agent.rs:1:2".to_owned()),
            backtrace: "frames".to_owned(),
        }
    }

    #[test]
    fn a_provider_logger_gets_the_same_fields_and_a_warning_the_bare_message() {
        let lines = AgentLines::default();
        let report = agent_report();
        let context = [
            ("chatId", Value::from("chat-1")),
            ("error", Value::from("replaced")),
        ];
        report.log_agent(&lines, "Synthetic unit panicked", &context);
        report.warn_agent(&lines, "Synthetic event dropped", &context);
        assert_eq!(
            *lines.0.borrow(),
            [
                (
                    "error",
                    "Synthetic unit panicked".to_owned(),
                    r#"{"error":"test.agent panicked: first line","location":"src/agent.rs:1:2","backtrace":"frames","chatId":"chat-1"}"#
                        .to_owned()
                ),
                (
                    "warn",
                    "Synthetic event dropped".to_owned(),
                    r#"{"error":"first line\nsecond line","location":"src/agent.rs:1:2","backtrace":"frames","chatId":"chat-1"}"#
                        .to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_panicking_provider_logger_does_not_unwind_into_the_caller() {
        struct PanicsOnLog;

        impl AgentLogger for PanicsOnLog {
            fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
            fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
            fn warn(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
                panic!("synthetic warn failure");
            }
            fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {
                panic!("synthetic error failure");
            }
        }

        let report = agent_report();
        report.log_agent(&PanicsOnLog, "Synthetic unit panicked", &[]);
        report.warn_agent(&PanicsOnLog, "Synthetic event dropped", &[]);
    }

    #[test]
    fn a_guard_disarms_through_a_shared_reference() {
        let ran = Rc::new(Cell::new(0));
        let count = || {
            let ran = ran.clone();
            move || ran.set(ran.get() + 1)
        };
        let guard = Rc::new(defer(count()));
        let finish = {
            let guard = guard.clone();
            move || guard.disarm()
        };
        finish();
        drop(finish);
        drop(guard);
        assert_eq!(ran.get(), 0);

        let armed = Rc::new(defer(count()));
        drop(armed.clone());
        drop(armed);
        assert_eq!(ran.get(), 1);
    }

    #[test]
    fn installed_hook_emits_one_log_per_panic() {
        if !in_child() {
            let (success, stderr) = run_child(
                "installed_hook_emits_one_log_per_panic",
                &[
                    (LOG_LEVEL_VARIABLE, "error"),
                    ("GARCON_RS_TEST_PANIC_SITE", "test.external:1"),
                ],
            );
            assert!(success, "{stderr}");
            assert_eq!(stderr.matches("caught-hook-test").count(), 1, "{stderr}");
            assert_eq!(stderr.matches("unhandled-hook-test").count(), 1, "{stderr}");
            assert_eq!(
                logged_error(&stderr, "[test] handler "),
                "test.hook panicked: caught-hook-test"
            );
            assert_eq!(
                logged_error(&stderr, "[panic] Uncontained panic "),
                "uncontained panicked: unhandled-hook-test"
            );
            assert_eq!(stderr.matches(r#""backtrace":"#).count(), 2, "{stderr}");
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
        let injected = contain_sync("test.external", || test_fault::maybe_panic("test.external"));
        assert_eq!(injected.unwrap_err().message, "test fault at test.external");
        test_fault::maybe_panic("test.external");
    }

    #[test]
    fn uncontained_panic_prints_when_logging_is_silent() {
        if !in_child() {
            let (success, stderr) = run_child(
                "uncontained_panic_prints_when_logging_is_silent",
                &[(LOG_LEVEL_VARIABLE, "silent")],
            );
            assert!(success, "{stderr}");
            assert_eq!(
                logged_error(&stderr, "[panic] Uncontained panic "),
                "uncontained panicked: silent-crash-test"
            );
            return;
        }

        install_panic_hook();
        let _ = catch_unwind(|| panic!("silent-crash-test"));
    }

    #[test]
    fn panic_escaping_a_destructor_during_contained_unwind_prints_both_panics() {
        if !in_child() {
            let (success, stderr) = run_child(
                "panic_escaping_a_destructor_during_contained_unwind_prints_both_panics",
                &[(LOG_LEVEL_VARIABLE, "silent")],
            );
            assert!(!success, "{stderr}");
            let unwinding = stderr.find("[panic] Unwinding panic ").expect(&stderr);
            let escaping = stderr.find("[panic] Uncontained panic ").expect(&stderr);
            assert!(unwinding < escaping, "{stderr}");
            assert_eq!(
                logged_error(&stderr, "[panic] Unwinding panic "),
                "unwinding panicked: first-unwind-test"
            );
            assert_eq!(
                logged_error(&stderr, "[panic] Uncontained panic "),
                "uncontained panicked: drop-during-unwind-test"
            );
            assert_eq!(stderr.matches(r#""backtrace":"#).count(), 2, "{stderr}");
            return;
        }

        install_panic_hook();
        let _ = contain_sync("test.double", || {
            let _escapes = PanicsOnDrop("drop-during-unwind-test");
            panic!("first-unwind-test");
        });
    }

    #[test]
    fn a_panic_from_a_destroyed_thread_local_prints_before_the_abort() {
        thread_local! {
            static ESCAPES: PanicsOnDrop = const { PanicsOnDrop("thread-local-drop-test") };
        }

        if !in_child() {
            let (success, stderr) = run_child(
                "a_panic_from_a_destroyed_thread_local_prints_before_the_abort",
                &[(LOG_LEVEL_VARIABLE, "silent")],
            );
            assert!(!success, "{stderr}");
            assert_eq!(
                logged_error(&stderr, "[panic] Uncontained panic "),
                "uncontained panicked: thread-local-drop-test"
            );
            return;
        }

        install_panic_hook();
        let _ = std::thread::spawn(|| {
            // Destructors run in reverse order of registration, so this one runs
            // after the boundary's capture slot has been destroyed.
            ESCAPES.with(|_| ());
            let _ = contain_sync("test.thread_local", || ());
        })
        .join();
    }

    #[test]
    fn panic_dropping_a_panicked_future_is_logged() {
        struct PanicsOnPoll {
            _owned: PanicsOnDrop,
        }

        impl Future for PanicsOnPoll {
            type Output = ();

            fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
                panic!("poll-panic-test");
            }
        }

        if !in_child() {
            let (success, stderr) = run_child(
                "panic_dropping_a_panicked_future_is_logged",
                &[(LOG_LEVEL_VARIABLE, "error")],
            );
            assert!(success, "{stderr}");
            assert_eq!(
                stderr.matches("drop-after-poll-test").count(),
                1,
                "{stderr}"
            );
            assert_eq!(
                logged_error(&stderr, "[panic] Panic while dropping a panicked future "),
                "test.drop panicked: drop-after-poll-test"
            );
            assert!(!stderr.contains("poll-panic-test"), "{stderr}");
            return;
        }

        install_panic_hook();
        let mut future = pin!(contain_future(
            "test.drop",
            PanicsOnPoll {
                _owned: PanicsOnDrop("drop-after-poll-test"),
            },
        ));
        let cx = &mut Context::from_waker(std::task::Waker::noop());
        let Poll::Ready(Err(report)) = future.as_mut().poll(cx) else {
            panic!("poll panic was not returned");
        };
        assert_eq!(report.message, "poll-panic-test");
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

    #[tokio::test]
    async fn a_panicking_logger_does_not_skip_the_supervisor_policy() {
        struct PanicsOnError;

        impl Logger for PanicsOnError {
            fn debug(&self, _message: &str) {}
            fn info(&self, _message: &str) {}
            fn warn(&self, _message: &str) {}
            fn error(&self, _message: &str) {
                panic!("synthetic logger failure");
            }
        }

        tokio::task::LocalSet::new()
            .run_until(async {
                let shutdown = CancellationToken::new();
                let handle = spawn_supervised_loop(
                    "test.logger",
                    Rc::new(PanicsOnError),
                    CancellationToken::new(),
                    LoopPolicy::FatalShutdown {
                        shutdown: shutdown.clone(),
                    },
                    || -> std::future::Ready<LoopStep> { panic!("synthetic tick") },
                );
                handle.await.unwrap();
                assert!(shutdown.is_cancelled());
            })
            .await;
    }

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
