#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct GitDomainError {
    pub code: String,
    pub message: String,
}

impl GitDomainError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}
