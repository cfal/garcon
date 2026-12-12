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
    pub fn log(&self, logger: &dyn Logger, message: &str) {
        self.log_with(logger, message, &[]);
    }

    pub fn log_with(&self, logger: &dyn Logger, message: &str, context: &[(&str, Value)]) {
        let fields = self.log_fields(context);
        log_or_fall_back(message, &fields, || {
            logger.error(&line_with_fields(message, &fields));
        });
    }

    pub fn log_agent(&self, logger: &dyn AgentLogger, message: &str, context: &[(&str, Value)]) {
        let fields = self.log_fields(context);
        log_or_fall_back(message, &fields, || logger.error(message, Some(&fields)));
    }

    pub fn warn_agent(&self, logger: &dyn AgentLogger, message: &str, context: &[(&str, Value)]) {
        let mut fields = self.log_fields(context);
        fields.insert(
            "error".to_owned(),
            Opaque::from_value(Value::String(self.message.clone())),
        );
        log_or_fall_back(message, &fields, || logger.warn(message, Some(&fields)));
    }

    fn log_uncontained(&self, message: &str) {
        uncontained_logger().error(&line_with_fields(message, &self.log_fields(&[])));
    }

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

fn log_or_fall_back(message: &str, fields: &AgentLogFields, log: impl FnOnce()) {
    if let Err(failed) = contain_sync("panic_report.log", log) {
        uncontained_logger().error(&line_with_fields(message, fields));
        failed.log_uncontained("Logger panicked while logging a panic report");
    }
}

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

pub fn contain_sync<T>(site: &'static str, f: impl FnOnce() -> T) -> Result<T, PanicReport> {
    CONTAINED_DEPTH.with(|depth| {
        let previous_depth = depth.replace(depth.get() + 1);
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
    pub fn new(cleanup: F) -> Self {
        Self {
            cleanup: Cell::new(Some(cleanup)),
        }
    }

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
}

pub enum LoopStep {
    Continue,
    Done,
}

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

pub mod test_fault;

#[cfg(test)]
mod tests;
