use std::error::Error;

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{public_refusal::PublicRefusal, snippets::SnippetErrorCode};

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct SnippetDomainError {
    pub code: SnippetErrorCode,
    pub message: String,
    pub status: u16,
    pub retryable: bool,
}

impl SnippetDomainError {
    pub fn new(code: SnippetErrorCode, message: impl Into<String>, status: u16) -> Self {
        Self {
            code,
            message: message.into(),
            status,
            retryable: false,
        }
    }
}

pub fn snippet_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<PublicRefusal<'a>> {
    let domain = error.downcast_ref::<SnippetDomainError>()?;
    Some(PublicRefusal {
        status: domain.status,
        code: domain.code.as_str(),
        message: &domain.message,
        retryable: domain.retryable,
    })
}

impl DiagnosticError for SnippetDomainError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "SnippetDomainError",
            code: Some(self.code.as_str()),
        }
    }
}

#[cfg(test)]
mod tests;
