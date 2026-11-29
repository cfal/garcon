use std::{cell::OnceCell, error::Error, rc::Rc};

use tokio_util::sync::CancellationToken;

use crate::diagnostics::{SharedDiagnosticError, default_abort_error};

/// An `AbortController` together with the `AbortSignal` its callers hold. The
/// token ends waits; the reason is what `throwIfAborted()` throws.
#[derive(Debug, Clone, Default)]
pub struct AbortSignal {
    token: CancellationToken,
    reason: Rc<OnceCell<SharedDiagnosticError>>,
}

impl AbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// A signal that follows `token` and whose abort has no recorded reason.
    pub fn from_token(token: CancellationToken) -> Self {
        Self {
            token,
            reason: Rc::default(),
        }
    }

    /// `controller.abort(reason)`: the first reason is the one kept.
    pub fn abort(&self, reason: SharedDiagnosticError) {
        let _ = self.reason.set(reason);
        self.token.cancel();
    }

    pub fn aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// `signal.reason`: `None` while the signal is not aborted, and the
    /// default `AbortError` when it was aborted without a recorded reason.
    pub fn reason(&self) -> Option<SharedDiagnosticError> {
        self.aborted().then(|| self.abort_reason())
    }

    /// The reason of a signal that is known to be aborted.
    pub fn abort_reason(&self) -> SharedDiagnosticError {
        self.reason
            .get()
            .cloned()
            .unwrap_or_else(|| SharedDiagnosticError::from_diagnostic(default_abort_error()))
    }

    /// `signal.throwIfAborted()`.
    pub fn throw_if_aborted(&self) -> Result<(), Box<dyn Error>> {
        match self.reason() {
            Some(reason) => Err(reason.into()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{DiagnosticError, abort_error_with_message};

    #[test]
    fn clones_observe_the_first_abort_reason() {
        let signal = AbortSignal::new();
        let subscriber = signal.clone();
        assert!(subscriber.throw_if_aborted().is_ok());
        signal.abort(SharedDiagnosticError::from_diagnostic(
            abort_error_with_message("Stopped"),
        ));
        signal.abort(SharedDiagnosticError::from_diagnostic(
            abort_error_with_message("Later"),
        ));
        assert!(subscriber.token().is_cancelled());
        let reason = subscriber.reason().unwrap();
        assert_eq!(reason.to_string(), "Stopped");
        assert_eq!(reason.diagnostic_metadata().name, "AbortError");
    }

    #[test]
    fn a_bare_token_uses_the_default_abort_reason() {
        let token = CancellationToken::new();
        let signal = AbortSignal::from_token(token.clone());
        token.cancel();
        assert_eq!(
            signal.throw_if_aborted().unwrap_err().to_string(),
            "The operation was aborted."
        );
        assert_eq!(
            signal.abort_reason().diagnostic_metadata().name,
            "AbortError"
        );
    }
}
