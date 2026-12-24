use std::error::Error;

use garcon_base::{
    errors::{DiagnosticError, ErrorMetadata, NamedError, SharedDiagnosticError},
    panic_containment::PanicReport,
};

pub(crate) fn error(name: &str, message: impl Into<String>) -> Box<dyn Error> {
    NamedError {
        name: name.to_owned(),
        message: message.into(),
        code: None,
    }
    .into()
}

pub(crate) fn shared_error(name: &str, message: impl Into<String>) -> SharedDiagnosticError {
    SharedDiagnosticError::from_diagnostic(NamedError {
        name: name.to_owned(),
        message: message.into(),
        code: None,
    })
}

pub(crate) fn error_of<'a, T: Error + 'static>(error: &'a (dyn Error + 'static)) -> Option<&'a T> {
    match error.downcast_ref::<SharedDiagnosticError>() {
        Some(shared) => shared.source()?.downcast_ref::<T>(),
        None => error.downcast_ref::<T>(),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{}", .0.summary())]
pub(crate) struct ContainedPanic(pub PanicReport);

impl DiagnosticError for ContainedPanic {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("Error")
    }
}
