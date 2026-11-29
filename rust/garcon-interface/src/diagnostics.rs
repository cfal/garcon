use std::{error::Error, fmt, rc::Rc};

#[derive(Clone, Copy, Debug)]
pub struct ErrorMetadata<'a> {
    pub name: &'a str,
    pub code: Option<&'a str>,
}

impl<'a> ErrorMetadata<'a> {
    pub const fn named(name: &'a str) -> Self {
        Self { name, code: None }
    }

    pub const fn coded(name: &'a str, code: &'a str) -> Self {
        Self {
            name,
            code: Some(code),
        }
    }
}

/// Explicitly preserves a typed error's metadata across the diagnostic boundary.
pub trait DiagnosticError: Error + 'static {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_>;
}

/// A foreign error with an explicit name and optional structured code.
#[derive(Debug)]
pub struct NamedError {
    pub name: String,
    pub message: String,
    pub code: Option<String>,
}

impl fmt::Display for NamedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for NamedError {}

impl DiagnosticError for NamedError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: &self.name,
            code: self.code.as_deref(),
        }
    }
}

/// The `AbortError` an aborted operation reports when nothing gave it a reason.
pub fn abort_error() -> Box<dyn Error> {
    Box::new(default_abort_error())
}

pub(crate) fn default_abort_error() -> NamedError {
    abort_error_with_message("The operation was aborted.")
}

/// An `AbortError` with the operation's own cancellation message.
pub fn abort_error_with_message(message: impl Into<String>) -> NamedError {
    NamedError {
        name: "AbortError".to_owned(),
        message: message.into(),
        code: None,
    }
}

/// Keeps one non-cloneable failure, and its diagnostics, for multiple waiters.
#[derive(Clone, Debug)]
pub struct SharedDiagnosticError {
    source: Rc<dyn Error>,
    name: String,
    code: Option<String>,
}

impl SharedDiagnosticError {
    pub fn new(source: Rc<dyn Error>, metadata: ErrorMetadata<'_>) -> Self {
        Self {
            source,
            name: metadata.name.to_owned(),
            code: metadata.code.map(str::to_owned),
        }
    }

    pub fn from_diagnostic(error: impl DiagnosticError) -> Self {
        let error = Rc::new(error);
        let metadata = error.diagnostic_metadata();
        Self::new(error.clone(), metadata)
    }
}

impl fmt::Display for SharedDiagnosticError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.source.as_ref(), formatter)
    }
}

impl Error for SharedDiagnosticError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

impl DiagnosticError for SharedDiagnosticError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: &self.name,
            code: self.code.as_deref(),
        }
    }
}
