use std::error::Error;

use garcon_base::{
    errors::{DiagnosticError, ErrorInput},
    task_worker::TaskFailure,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::{diagnostics::error_metadata, domain_error::DomainError};
use garcon_stores::{chat_boards::errors::ChatBoardDomainError, diagnostics::store_diagnostic};

use crate::{chat_transient_feed::TransientControlActionError, store::RegistryError};

pub fn transcript_work_busy(label: &str) -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::TRANSCRIPT_WORK_BUSY,
        format!("{label} capacity is full. Try again later."),
        503,
        true,
    )
    .into()
}

pub(crate) fn task_failure(error: &(dyn Error + 'static)) -> TaskFailure {
    TaskFailure::with_code(error.to_string(), error_metadata(error).code)
}

pub(crate) fn chat_diagnostic<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a dyn DiagnosticError> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return Some(error);
            })*
        };
    }
    diagnostic!(RegistryError, TransientControlActionError);
    None
}

pub(crate) fn chat_error_input<'a>(error: &'a (dyn Error + 'static)) -> ErrorInput<'a> {
    let diagnostic = if error.is::<ChatBoardDomainError>() {
        store_diagnostic(error)
    } else {
        chat_diagnostic(error)
    };
    match diagnostic {
        Some(diagnostic) => ErrorInput::Diagnostic(diagnostic),
        None => ErrorInput::Error(error),
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::{
        chat_id::{ChatId, InvalidChatIdError, InvalidChatIdValue},
        error_codes::ErrorCode,
    };
    use garcon_interface::{
        diagnostics::{diagnostic_error_code, error_metadata},
        domain_error::DomainError,
    };
    use garcon_stores::api_providers::endpoint_resolver::{
        ModelSelectionError, ModelSelectionErrorCode,
    };

    use super::*;
    use crate::registry_entry_codec::RegistryCodecError;

    #[test]
    fn every_chat_diagnostic_error_keeps_its_name_and_code_once_erased() {
        let chat_id = ChatId::parse_str("1000000000000001").unwrap();
        let cases: Vec<(Box<dyn Error>, &str, Option<&str>)> = vec![
            (
                Box::new(RegistryError::DurabilityUnknown(chat_id)),
                "ChatRegistryDurabilityUnknownError",
                None,
            ),
            (
                Box::new(RegistryError::Codec(RegistryCodecError::ChatId(
                    InvalidChatIdError::new(InvalidChatIdValue::Undefined),
                ))),
                "InvalidChatIdError",
                None,
            ),
            (
                Box::new(RegistryError::Domain(DomainError::new_validation(
                    "Invalid chat",
                ))),
                "ValidationDomainError",
                Some("VALIDATION_FAILED"),
            ),
            (
                Box::new(RegistryError::Invalid("Invalid registry".into())),
                "Error",
                None,
            ),
            (
                Box::new(TransientControlActionError::ServerRestarted),
                "TransientControlActionError",
                Some("TRANSIENT_CONTROL_SERVER_RESTARTED"),
            ),
            (
                Box::new(TransientControlActionError::Stale),
                "TransientControlActionError",
                Some("TRANSIENT_CONTROL_STALE"),
            ),
        ];
        for (error, name, code) in &cases {
            let metadata = chat_diagnostic(error.as_ref())
                .unwrap_or_else(|| panic!("{name} is not resolved"))
                .diagnostic_metadata();
            assert_eq!((metadata.name, metadata.code), (*name, *code));
        }
        let unrelated: Box<dyn Error> = Box::new(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Unrelated",
            400,
            false,
        ));
        assert!(chat_diagnostic(unrelated.as_ref()).is_none());
    }

    #[test]
    fn chat_error_input_reports_chat_errors_and_falls_back_to_base() {
        let registry: Box<dyn Error> = Box::new(RegistryError::DurabilityUnknown(
            ChatId::parse_str("1000000000000001").unwrap(),
        ));
        assert_eq!(
            diagnostic_error_code(chat_error_input(registry.as_ref())),
            "ChatRegistryDurabilityUnknownError"
        );
        let control: Box<dyn Error> = Box::new(TransientControlActionError::Stale);
        assert_eq!(
            diagnostic_error_code(chat_error_input(control.as_ref())),
            "TRANSIENT_CONTROL_STALE"
        );
        let unknown: Box<dyn Error> = "unknown".into();
        assert_eq!(
            diagnostic_error_code(chat_error_input(unknown.as_ref())),
            "Error"
        );
    }

    #[test]
    fn task_failures_keep_the_code_the_composed_resolver_reads() {
        let malformed = garcon_js::json::from_str::<serde_json::Value>("{").unwrap_err();
        let malformed_message = malformed.to_string();
        let cases: [(Box<dyn Error>, &str, Option<&str>); 4] = [
            (
                transcript_work_busy("Synthetic export"),
                "Synthetic export capacity is full. Try again later.",
                Some("TRANSCRIPT_WORK_BUSY"),
            ),
            (
                Box::new(garcon_base::keyed_lock::LockAborted),
                "The operation was aborted.",
                None,
            ),
            (
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Synthetic missing file",
                )),
                "Synthetic missing file",
                Some("ENOENT"),
            ),
            (Box::new(malformed), &malformed_message, None),
        ];
        for (error, message, code) in cases {
            let failure = task_failure(error.as_ref());
            assert_eq!(
                (failure.message.as_str(), failure.code.as_deref()),
                (message, code)
            );
        }
    }

    #[test]
    fn chat_error_input_preserves_erased_board_diagnostics() {
        let error: Box<dyn Error> = Box::new(ChatBoardDomainError::new(
            "CHAT_BOARD_REVISION_CONFLICT",
            "Board changed",
            409,
            true,
        ));
        let input = chat_error_input(error.as_ref());
        let metadata = match input {
            ErrorInput::Diagnostic(error) => error.diagnostic_metadata(),
            ErrorInput::Error(error) => error_metadata(error),
            _ => panic!("expected an erased error"),
        };
        assert_eq!(metadata.name, "ChatBoardDomainError");
        assert_eq!(diagnostic_error_code(input), "CHAT_BOARD_REVISION_CONFLICT");
        let unrelated: Box<dyn Error> = Box::new(ModelSelectionError::new(
            "No model",
            ModelSelectionErrorCode::ModelNotFound,
        ));
        assert_eq!(
            diagnostic_error_code(chat_error_input(unrelated.as_ref())),
            "Error"
        );
    }
}
