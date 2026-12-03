use std::error::Error;

use garcon_base::{
    errors::{DiagnosticError, ErrorMetadata, NamedError, SharedDiagnosticError},
    panic_containment::PanicReport,
};

/// Creates a named diagnostic error.
pub fn error(name: &str, message: impl Into<String>) -> Box<dyn Error> {
    NamedError {
        name: name.to_owned(),
        message: message.into(),
        code: None,
    }
    .into()
}

/// Shares a named diagnostic error among its waiters.
pub fn shared_error(name: &str, message: impl Into<String>) -> SharedDiagnosticError {
    SharedDiagnosticError::from_diagnostic(NamedError {
        name: name.to_owned(),
        message: message.into(),
        code: None,
    })
}

/// Downcasts a raw or shared diagnostic error.
pub fn error_of<'a, T: Error + 'static>(error: &'a (dyn Error + 'static)) -> Option<&'a T> {
    match error.downcast_ref::<SharedDiagnosticError>() {
        Some(shared) => shared.source()?.downcast_ref::<T>(),
        None => error.downcast_ref::<T>(),
    }
}

/// A contained panic carried as a failure, so the owner that handles the
/// failure can log where the panic happened.
#[derive(Debug, thiserror::Error)]
#[error("{}", .0.summary())]
pub struct ContainedPanic(pub PanicReport);

impl DiagnosticError for ContainedPanic {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("Error")
    }
}
