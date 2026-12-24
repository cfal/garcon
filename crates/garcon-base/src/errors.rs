use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use std::io;
use std::rc::Rc;

use garcon_js::{InvalidTimeValue, json::to_js_string};
use serde_json::Value;

use crate::{
    http_body::MalformedJsonError,
    json_file_store::{
        AtomicJsonWriteError, CorruptStateFileError, ReadJsonStateError, WriteFileError,
    },
    keyed_lock::LockAborted,
    path_boundary::{ProjectBoundaryError, ProjectPathError},
    stored_json::MalformedStoredJsonError,
    workspace_lease::{
        AcquireWorkspaceLeaseError, LockHeldError, WorkspaceInUseError, WorkspaceLeaseCompromised,
    },
};

mod node_io_codes;

pub const TIMEOUT_ERROR_NAME: &str = "TimeoutError";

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

pub trait DiagnosticError: Error + 'static {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_>;
}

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

pub fn abort_error() -> Box<dyn Error> {
    Box::new(default_abort_error())
}

pub fn default_abort_error() -> NamedError {
    abort_error_with_message("The operation was aborted.")
}

pub fn abort_error_with_message(message: impl Into<String>) -> NamedError {
    NamedError {
        name: "AbortError".to_owned(),
        message: message.into(),
        code: None,
    }
}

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

#[derive(Clone, Copy)]
pub enum ErrorInput<'a> {
    Error(&'a (dyn Error + 'static)),
    Diagnostic(&'a dyn DiagnosticError),
    Json(&'a Value),
    Undefined,
}

impl<'a> ErrorInput<'a> {
    pub fn as_error(self) -> Option<&'a (dyn Error + 'static)> {
        match self {
            Self::Error(error) => Some(error),
            Self::Diagnostic(error) => Some(error),
            _ => None,
        }
    }
}

pub fn timeout_error() -> Box<dyn Error> {
    Box::new(NamedError {
        name: TIMEOUT_ERROR_NAME.to_owned(),
        message: "The operation timed out.".to_owned(),
        code: None,
    })
}

pub fn error_message<'a>(error: ErrorInput<'a>, fallback: Option<&'a str>) -> Cow<'a, str> {
    match error {
        ErrorInput::Error(error) => Cow::Owned(error.to_string()),
        ErrorInput::Diagnostic(error) => Cow::Owned(error.to_string()),
        ErrorInput::Json(value) => value
            .get("message")
            .and_then(Value::as_str)
            .or(fallback)
            .map(Cow::Borrowed)
            .unwrap_or_else(|| js_string(error)),
        ErrorInput::Undefined => Cow::Borrowed(fallback.unwrap_or("undefined")),
    }
}

pub fn base_error_metadata<'a>(error: &'a (dyn Error + 'static)) -> ErrorMetadata<'a> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return error.diagnostic_metadata();
            })*
        };
    }
    diagnostic!(
        LockHeldError,
        WorkspaceInUseError,
        WorkspaceLeaseCompromised,
        AcquireWorkspaceLeaseError,
        ProjectPathError,
        ProjectBoundaryError,
        ReadJsonStateError,
        WriteFileError,
        AtomicJsonWriteError,
        CorruptStateFileError,
        MalformedJsonError,
        MalformedStoredJsonError,
        LockAborted,
        SharedDiagnosticError,
        NamedError,
    );
    if let Some(error) = error.downcast_ref::<io::Error>() {
        return io_error_metadata(error);
    }
    if error.is::<InvalidTimeValue>() {
        return ErrorMetadata::named(INVALID_TIME_VALUE_NAME);
    }
    ErrorMetadata::named("Error")
}

pub(crate) const INVALID_TIME_VALUE_NAME: &str = "RangeError";

pub(crate) fn io_error_metadata(error: &io::Error) -> ErrorMetadata<'static> {
    ErrorMetadata {
        name: "Error",
        code: node_io_codes::node_io_code(error),
    }
}

pub fn js_string(error: ErrorInput<'_>) -> Cow<'_, str> {
    match error {
        ErrorInput::Error(error) => Cow::Owned(error.to_string()),
        ErrorInput::Diagnostic(error) => Cow::Owned(error.to_string()),
        ErrorInput::Undefined => Cow::Borrowed("undefined"),
        ErrorInput::Json(value) => to_js_string(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_native_and_structural_messages_and_only_then_falls_back() {
        let native = std::io::Error::other("native failure");
        assert_eq!(
            error_message(ErrorInput::Error(&native), Some("unused")),
            "native failure"
        );
        let value = json!({"message":"structured failure"});
        assert_eq!(
            error_message(ErrorInput::Json(&value), None),
            "structured failure"
        );
        let code_only = json!({"code":"FAILED"});
        assert_eq!(
            error_message(ErrorInput::Json(&code_only), Some("Operation failed.")),
            "Operation failed."
        );
        assert_eq!(
            error_message(ErrorInput::Json(&code_only), None),
            "[object Object]"
        );
    }
}
