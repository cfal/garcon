//! The local board and tag error shared by their store and mutation service.

use std::error::Error;

use garcon_contract::chat_boards::ChatBoardCatalog;

use crate::errors::{DiagnosticError, ErrorMetadata};

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ChatBoardDomainError {
    pub code: String,
    pub message: String,
    pub status: u16,
    pub retryable: bool,
    pub catalog: Option<ChatBoardCatalog>,
    pub current_tags: Option<Vec<String>>,
}

impl ChatBoardDomainError {
    pub fn new(code: &str, message: &str, status: u16, retryable: bool) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status,
            retryable,
            catalog: None,
            current_tags: None,
        }
    }
}

impl DiagnosticError for ChatBoardDomainError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "ChatBoardDomainError",
            code: Some(&self.code),
        }
    }
}

pub fn as_chat_board_error<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a ChatBoardDomainError> {
    error.downcast_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain_error::as_domain_error,
        errors::{ErrorInput, diagnostic_error_code, error_metadata},
    };

    #[test]
    fn retains_exact_metadata_and_local_code_through_error_erasure() {
        let mut conflict =
            ChatBoardDomainError::new("CHAT_TAG_REVISION_CONFLICT", "Tags changed", 409, true);
        conflict.current_tags = Some(vec!["review".into()]);
        let erased: Box<dyn Error> = Box::new(conflict);
        let metadata = error_metadata(erased.as_ref());
        assert_eq!(metadata.name, "ChatBoardDomainError");
        assert_eq!(metadata.code, Some("CHAT_TAG_REVISION_CONFLICT"));
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(erased.as_ref())),
            "CHAT_TAG_REVISION_CONFLICT"
        );
        assert!(as_domain_error(erased.as_ref()).is_none());
        let typed = as_chat_board_error(erased.as_ref()).unwrap();
        assert_eq!(typed.status, 409);
        assert!(typed.retryable);
        assert_eq!(typed.message, "Tags changed");
        assert_eq!(typed.current_tags.as_deref().unwrap(), ["review"]);
    }
}
