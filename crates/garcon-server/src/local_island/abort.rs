use std::future::Future;

use garcon_executor_facade::ExecutorAbortSignal;
use garcon_interface::{
    abort_signal::AbortSignal,
    diagnostics::{SharedDiagnosticError, abort_error_with_message},
};

/// Transitional adapter until the provider signal can cross threads in Step 7.
pub(super) async fn with_local<T, F: Future<Output = T>>(
    signal: &ExecutorAbortSignal,
    run: impl FnOnce(AbortSignal) -> F,
) -> T {
    let local = AbortSignal::new();
    let abort_local = || {
        local.abort(signal.reason().map_or_else(
            || {
                SharedDiagnosticError::from_diagnostic(abort_error_with_message(
                    "The operation was aborted.",
                ))
            },
            |reason| reason.shared_reason(),
        ));
    };
    if signal.is_aborted() {
        abort_local();
        return run(local).await;
    }
    let mut work = std::pin::pin!(run(local.clone()));
    tokio::select! {
        biased;
        () = signal.cancelled() => {
            abort_local();
            work.await
        }
        result = &mut work => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::errors::{NamedError, error_metadata};
    use garcon_executor_facade::OwnedExecutorError;

    fn reason(message: &str) -> OwnedExecutorError {
        OwnedExecutorError::from_local(Box::new(NamedError {
            name: "AbortError".into(),
            code: Some("USER_STOP".into()),
            message: message.into(),
        }))
    }

    #[tokio::test]
    async fn local_adapter_preserves_first_reason_before_or_during_work() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<ExecutorAbortSignal>();

        for pre_aborted in [false, true] {
            let signal = ExecutorAbortSignal::new();
            let (entered, wait) = tokio::sync::oneshot::channel();
            let abort = |signal: &ExecutorAbortSignal| {
                signal.abort(reason("first"));
                signal.abort(reason("second"));
            };
            if pre_aborted {
                abort(&signal);
            }
            let caller = tokio::spawn({
                let signal = signal.clone();
                async move {
                    wait.await.unwrap();
                    if !pre_aborted {
                        abort(&signal);
                    }
                }
            });
            with_local(&signal, async |local| {
                assert_eq!(local.aborted(), pre_aborted);
                let _ = entered.send(());
                local.token().cancelled().await;
                let error = local.throw_if_aborted().unwrap_err();
                assert_eq!(error.to_string(), "first");
                let metadata = error_metadata(error.as_ref());
                assert_eq!(
                    (metadata.name, metadata.code),
                    ("AbortError", Some("USER_STOP"))
                );
                assert!(error.source().unwrap().is::<NamedError>());
            })
            .await;
            caller.await.unwrap();
        }
    }
}
