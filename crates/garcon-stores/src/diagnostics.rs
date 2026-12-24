use std::error::Error;

use garcon_base::errors::DiagnosticError;

use crate::{
    api_providers::endpoint_resolver::ModelSelectionError,
    chat_boards::errors::ChatBoardDomainError,
    chat_canvas::store::CanvasError,
    preambles::{errors::PreambleDomainError, store::PreambleCatalogCommittedUnknownError},
    scheduled_prompts::store::ScheduledPromptDomainError,
    snippets::{errors::SnippetDomainError, store::SnippetCatalogCommittedUnknownError},
};

pub fn store_diagnostic<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a dyn DiagnosticError> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return Some(error);
            })*
        };
    }
    diagnostic!(
        CanvasError,
        ChatBoardDomainError,
        ModelSelectionError,
        PreambleCatalogCommittedUnknownError,
        PreambleDomainError,
        ScheduledPromptDomainError,
        SnippetCatalogCommittedUnknownError,
        SnippetDomainError,
    );
    None
}

#[cfg(test)]
mod tests {
    use garcon_contract::{preambles::PreambleErrorCode, snippets::SnippetErrorCode};

    use super::*;
    use crate::api_providers::endpoint_resolver::ModelSelectionErrorCode;
    use crate::error::StoreError;

    fn erased<E>(error: E) -> Box<dyn Error>
    where
        StoreError: From<E>,
    {
        StoreError::from(error).into()
    }

    fn cause() -> Box<dyn Error> {
        std::io::Error::from(std::io::ErrorKind::NotFound).into()
    }

    #[test]
    fn every_store_diagnostic_error_keeps_its_name_and_code_once_erased() {
        let cases: Vec<(Box<dyn Error>, &str, Option<&str>)> = vec![
            (
                erased(CanvasError::new("CANVAS_INVALID", "Invalid canvas ID", 400)),
                "CanvasError",
                Some("CANVAS_INVALID"),
            ),
            (
                erased(ChatBoardDomainError::new(
                    "CHAT_BOARD_NOT_FOUND",
                    "Missing",
                    404,
                    false,
                )),
                "ChatBoardDomainError",
                Some("CHAT_BOARD_NOT_FOUND"),
            ),
            (
                erased(ModelSelectionError::new(
                    "No model",
                    ModelSelectionErrorCode::ModelNotFound,
                )),
                "ModelSelectionError",
                Some("MODEL_NOT_FOUND"),
            ),
            (
                erased(PreambleCatalogCommittedUnknownError(cause())),
                "PreambleCatalogCommittedUnknownError",
                None,
            ),
            (
                erased(PreambleDomainError::new(
                    PreambleErrorCode::VALIDATION_FAILED,
                    "Invalid",
                    400,
                )),
                "PreambleDomainError",
                Some("PREAMBLE_VALIDATION_FAILED"),
            ),
            (
                erased(ScheduledPromptDomainError::new(
                    "SCHEDULED_PROMPT_NOT_FOUND",
                    "Missing",
                    404,
                )),
                "ScheduledPromptDomainError",
                Some("SCHEDULED_PROMPT_NOT_FOUND"),
            ),
            (
                erased(SnippetCatalogCommittedUnknownError(cause())),
                "SnippetCatalogCommittedUnknownError",
                None,
            ),
            (
                erased(SnippetDomainError::new(
                    SnippetErrorCode::VALIDATION_FAILED,
                    "Invalid",
                    400,
                )),
                "SnippetDomainError",
                Some("SNIPPET_VALIDATION_FAILED"),
            ),
        ];
        for (error, name, code) in &cases {
            let metadata = store_diagnostic(error.as_ref())
                .unwrap_or_else(|| panic!("{name} is not resolved"))
                .diagnostic_metadata();
            assert_eq!((metadata.name, metadata.code), (*name, *code));
        }
        assert!(store_diagnostic(&*cause()).is_none());
    }
}
