use std::error::Error;

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    preambles::{Preamble, PreambleErrorCode},
    public_refusal::PublicRefusal,
};

use super::{
    Result,
    catalog_budget::{Violation, composition_violation},
};

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct PreambleDomainError {
    pub code: PreambleErrorCode,
    pub message: String,
    pub status: u16,
    pub retryable: bool,
}

impl PreambleDomainError {
    pub fn unknown_reference(name: &str) -> Self {
        Self::new(
            PreambleErrorCode::NOT_FOUND,
            format!("No prompt or script is called {name:?}."),
            404,
        )
    }

    pub fn new(code: PreambleErrorCode, message: impl Into<String>, status: u16) -> Self {
        Self {
            code,
            message: message.into(),
            status,
            retryable: false,
        }
    }
}

pub fn preamble_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<PublicRefusal<'a>> {
    let domain = error.downcast_ref::<PreambleDomainError>()?;
    Some(PublicRefusal {
        status: domain.status,
        code: domain.code.as_str(),
        message: &domain.message,
        retryable: domain.retryable,
    })
}

impl DiagnosticError for PreambleDomainError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "PreambleDomainError",
            code: Some(self.code.as_str()),
        }
    }
}

pub(super) fn assert_catalog_composition(preambles: &[Preamble]) -> Result<()> {
    let Some(violation) = composition_violation(preambles)? else {
        return Ok(());
    };
    let (code, message, status, path) = match violation {
        Violation::InvalidExpansion => {
            return Err(PreambleDomainError::new(
                PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
                "The prompt cannot be expanded with these default arguments",
                422,
            )
            .into());
        }
        Violation::FileContextSeparator { project_path } => (
            PreambleErrorCode::VALIDATION_FAILED,
            "contain a reserved separator",
            400,
            project_path,
        ),
        Violation::CombinedLimit { project_path, .. } => (
            PreambleErrorCode::COMBINED_LIMIT_EXCEEDED,
            "exceed the maximum length",
            422,
            project_path,
        ),
    };
    let scope = path.as_deref().unwrap_or("the global scope");
    Err(PreambleDomainError::new(
        code,
        format!("Combined matching preambles {message} at {scope}"),
        status,
    )
    .into())
}

#[cfg(test)]
mod tests;
