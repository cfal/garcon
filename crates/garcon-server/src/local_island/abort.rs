use std::{
    future::Future,
    sync::{Arc, OnceLock},
};

use garcon_interface::{
    abort_signal::AbortSignal,
    diagnostics::{SharedDiagnosticError, abort_error_with_message},
};
use tokio_util::sync::CancellationToken;

use super::OwnedExecutorError;

/// Cross-thread sibling of the local provider signal. The first reason wins.
/// The local signal remains thread-affine until providers move off the island.
#[derive(Debug, Clone, Default)]
pub struct ExecutorAbortSignal {
    token: CancellationToken,
    reason: Arc<OnceLock<Arc<OwnedExecutorError>>>,
}

impl ExecutorAbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self, reason: OwnedExecutorError) {
        let _ = self.reason.set(Arc::new(reason));
        self.token.cancel();
    }

    pub fn is_aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Adapts while the executor owns the operation; no thread-affine reason crosses.
    pub(super) async fn with_local<T, F: Future<Output = T>>(
        &self,
        run: impl FnOnce(AbortSignal) -> F,
    ) -> T {
        let local = AbortSignal::new();
        if self.is_aborted() {
            self.abort_local(&local);
            return run(local).await;
        }
        let mut work = std::pin::pin!(run(local.clone()));
        tokio::select! {
            biased;
            () = self.token.cancelled() => {
                self.abort_local(&local);
                work.await
            }
            result = &mut work => result,
        }
    }

    fn abort_local(&self, local: &AbortSignal) {
        // Abort publishes the reason before it cancels the private token.
        local.abort(self.reason.get().map_or_else(
            || {
                SharedDiagnosticError::from_diagnostic(abort_error_with_message(
                    "The operation was aborted.",
                ))
            },
            OwnedExecutorError::shared_reason,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::errors::{NamedError, error_metadata};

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
            signal
                .with_local(async |local| {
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
