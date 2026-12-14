use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use futures::future::pending;
use garcon_base::errors::{DiagnosticError, ErrorMetadata, SharedDiagnosticError as SharedError};
use garcon_base::event_loop::microtask_hop;
use garcon_interface::abort_signal::AbortSignal;
use tokio::task::JoinError;

use crate::errors::error;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct OpenCodeTimeoutError {
    message: String,
}

impl OpenCodeTimeoutError {
    pub fn new(label: &str, timeout: Duration) -> Self {
        Self {
            message: format!("{label} timed out after {}ms", timeout.as_millis()),
        }
    }
}

impl DiagnosticError for OpenCodeTimeoutError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "OpenCodeTimeoutError",
            code: None,
        }
    }
}

type Operation<T, E> = Pin<Box<dyn Future<Output = Result<Result<T, E>, JoinError>>>>;

pub(super) async fn await_promise<F: Future>(operation: F) -> F::Output {
    let mut operation = std::pin::pin!(operation);
    let mut first_poll = true;
    let (result, immediately_ready) = std::future::poll_fn(|cx| {
        let first = std::mem::take(&mut first_poll);
        operation.as_mut().poll(cx).map(|result| (result, first))
    })
    .await;
    if immediately_ready {
        microtask_hop().await;
    }
    result
}

pub async fn with_abortable_timeout<T, E, Fut>(
    operation: impl FnOnce(AbortSignal) -> Fut,
    timeout: Option<Duration>,
    label: &str,
    caller_signal: Option<&AbortSignal>,
) -> Result<T, Box<dyn Error>>
where
    Fut: Future<Output = Result<T, E>> + 'static,
    E: Into<Box<dyn Error>> + 'static,
    T: 'static,
{
    let controller = AbortSignal::new();
    if let Some(caller) = caller_signal.filter(|caller| caller.aborted()) {
        controller.abort(caller.abort_reason());
    }
    let mut work: Operation<T, E> = match (!controller.aborted()).then(|| {
        let signal = controller.clone();
        Box::pin(operation(signal))
    }) {
        Some(mut work) => match futures::poll!(&mut work) {
            Poll::Ready(result) => Box::pin(async move { Ok(result) }),
            Poll::Pending => Box::pin(tokio::task::spawn_local(work)),
        },
        None => Box::pin(pending()),
    };
    let mut timer: Pin<Box<dyn Future<Output = Duration>>> = match timeout {
        Some(timeout) => Box::pin(async move {
            tokio::time::sleep(deadline_delay(timeout)).await;
            timeout
        }),
        None => Box::pin(pending()),
    };
    let mut caller: Pin<Box<dyn Future<Output = ()> + '_>> = match caller_signal {
        Some(signal) => Box::pin(signal.token().cancelled()),
        None => Box::pin(pending()),
    };
    tokio::select! {
        biased;
        result = &mut work => result
            .map_err(|joined| error("Error", joined.to_string()))?
            .map_err(Into::into),
        timeout = &mut timer => {
            let failure = SharedError::from_diagnostic(OpenCodeTimeoutError::new(label, timeout));
            controller.abort(failure.clone());
            Err(failure.into())
        }
        () = &mut caller => {
            if let Some(caller) = caller_signal {
                controller.abort(caller.abort_reason());
            }
            Err(controller.abort_reason().into())
        }
    }
}

pub(super) fn deadline_delay(delay: Duration) -> Duration {
    delay.clamp(Duration::from_millis(1), Duration::from_secs(1_000_000_000))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use tokio::task::LocalSet;

    use super::*;
    use crate::errors::shared_error;

    #[test]
    fn delays_wait_at_least_a_millisecond_and_huge_delays_are_bounded() {
        assert_eq!(
            deadline_delay(Duration::MAX),
            Duration::from_secs(1_000_000_000)
        );
        for delay in [Duration::ZERO, Duration::from_micros(999)] {
            assert_eq!(deadline_delay(delay), Duration::from_millis(1));
        }
        assert_eq!(
            deadline_delay(Duration::from_millis(40)),
            Duration::from_millis(40)
        );
    }

    #[test]
    fn a_timeout_names_its_label_and_its_delay_in_milliseconds() {
        assert_eq!(
            OpenCodeTimeoutError::new("OpenCode startup", Duration::from_secs(15)).to_string(),
            "OpenCode startup timed out after 15000ms"
        );
        assert_eq!(
            OpenCodeTimeoutError::new("probe", Duration::ZERO).to_string(),
            "probe timed out after 0ms"
        );
    }

    async fn settle(value: &'static str) -> Result<&'static str, Box<dyn Error>> {
        Ok(value)
    }

    async fn waiting(
        signal: AbortSignal,
        observed: Rc<Cell<Option<String>>>,
    ) -> Result<(), Box<dyn Error>> {
        signal.token().cancelled().await;
        observed.set(signal.reason().map(|reason| reason.to_string()));
        Err(error("Error", "request aborted"))
    }

    #[tokio::test]
    async fn returns_what_the_operation_returns_with_or_without_a_timeout() {
        LocalSet::new()
            .run_until(async {
                for timeout in [Some(Duration::from_secs(1)), None] {
                    let value = with_abortable_timeout(
                        |_| Box::pin(settle("done")),
                        timeout,
                        "probe",
                        None,
                    )
                    .await;
                    assert_eq!(value.expect("the operation succeeds"), "done");
                }
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_ends_the_wait_and_aborts_the_operation_with_the_timeout_error() {
        LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Cell::new(None));
                let result = with_abortable_timeout(
                    |signal| waiting(signal, Rc::clone(&observed)),
                    Some(Duration::from_millis(50)),
                    "OpenCode probe",
                    None,
                )
                .await;
                let error = result.unwrap_err();
                assert_eq!(error.to_string(), "OpenCode probe timed out after 50ms");
                assert_eq!(
                    garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
                    "OpenCodeTimeoutError"
                );
                assert!(crate::errors::error_of::<OpenCodeTimeoutError>(error.as_ref()).is_some());
                tokio::task::yield_now().await;
                assert_eq!(
                    observed.take(),
                    Some("OpenCode probe timed out after 50ms".to_owned())
                );
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_callers_abort_ends_the_wait_with_the_callers_reason() {
        LocalSet::new()
            .run_until(async {
                let caller = AbortSignal::new();
                tokio::task::spawn_local({
                    let caller = caller.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        caller.abort(shared_error("Error", "route retired"));
                    }
                });
                let observed = Rc::new(Cell::new(None));
                let result = with_abortable_timeout(
                    |signal| waiting(signal, Rc::clone(&observed)),
                    Some(Duration::from_secs(60)),
                    "probe",
                    Some(&caller),
                )
                .await;
                assert_eq!(result.unwrap_err().to_string(), "route retired");
                tokio::task::yield_now().await;
                assert_eq!(observed.take(), Some("route retired".to_owned()));
            })
            .await;
    }

    #[tokio::test]
    async fn an_already_aborted_caller_keeps_the_operation_from_being_entered() {
        LocalSet::new()
            .run_until(async {
                let caller = AbortSignal::new();
                caller.abort(shared_error("Error", "already stopped"));
                let entered = Rc::new(Cell::new(false));
                let result = with_abortable_timeout(
                    {
                        let entered = Rc::clone(&entered);
                        move |_| {
                            entered.set(true);
                            Box::pin(settle("late"))
                        }
                    },
                    None,
                    "probe",
                    Some(&caller),
                )
                .await;
                assert_eq!(result.unwrap_err().to_string(), "already stopped");
                assert!(!entered.get());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_operation_keeps_running_after_a_timeout() {
        LocalSet::new()
            .run_until(async {
                let (release, released) = tokio::sync::oneshot::channel::<()>();
                let cleaned_up = Rc::new(Cell::new(false));
                let result = with_abortable_timeout(
                    {
                        let cleaned_up = Rc::clone(&cleaned_up);
                        move |_| {
                            Box::pin(async move {
                                let _ = released.await;
                                cleaned_up.set(true);
                                Ok::<(), Box<dyn Error>>(())
                            })
                        }
                    },
                    Some(Duration::from_millis(10)),
                    "probe",
                    None,
                )
                .await;
                assert!(result.is_err());
                assert!(!cleaned_up.get());
                release.send(()).expect("the operation still waits");
                tokio::task::yield_now().await;
                assert!(cleaned_up.get());
            })
            .await;
    }
}
