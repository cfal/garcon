use std::error::Error;

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::chat_boards::ChatBoardCatalog;

#[derive(Debug, thiserror::Error)]
#[error("The chat board catalog was committed, but its durability could not be confirmed.")]
pub struct ChatBoardCatalogCommittedUnknownError(#[source] pub(crate) Box<dyn Error>);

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
    use garcon_base::errors::ErrorInput;
    use garcon_interface::{diagnostics::diagnostic_error_code, domain_error::as_domain_error};

    use super::*;
    use crate::diagnostics::store_diagnostic;

    #[test]
    fn retains_exact_metadata_and_local_code_through_error_erasure() {
        let mut conflict =
            ChatBoardDomainError::new("CHAT_TAG_REVISION_CONFLICT", "Tags changed", 409, true);
        conflict.current_tags = Some(vec!["review".into()]);
        let erased: Box<dyn Error> = Box::new(conflict);
        let diagnostic = store_diagnostic(erased.as_ref()).unwrap();
        let metadata = diagnostic.diagnostic_metadata();
        assert_eq!(metadata.name, "ChatBoardDomainError");
        assert_eq!(metadata.code, Some("CHAT_TAG_REVISION_CONFLICT"));
        assert_eq!(
            diagnostic_error_code(ErrorInput::Diagnostic(diagnostic)),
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
