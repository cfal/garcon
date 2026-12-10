use std::{error::Error, fmt, io};

use garcon_base::{
    chat_board_error::ChatBoardDomainError,
    domain_error::DomainError,
    errors::NamedError,
    executor_connection_url::InvalidUrl,
    json_file_store::{AtomicWriteFailure, ReadJsonStateError, WriteFileError},
    stored_json::MalformedStoredJsonError,
    ticket_error::TicketDomainError,
};
use garcon_contract::{
    auth::AuthValidationError, template_tokens::TemplateExpansionError,
    ticket_validation::TicketValidationError,
};
use garcon_interface::errors::AgentCallError;
use garcon_js::InvalidTimeValue;
use tokio::task::JoinError;

use crate::{
    api_providers::endpoint_resolver::ModelSelectionError,
    auth::store::AuthSnapshotChangedError,
    chat_boards::{errors::ChatBoardCatalogCommittedUnknownError, store::LoadChatBoardsError},
    chat_canvas::store::CanvasError,
    executors::config_store::ExecutorConfigUpgradeError,
    preambles::{errors::PreambleDomainError, store::PreambleCatalogCommittedUnknownError},
    scheduled_prompts::store::ScheduledPromptDomainError,
    snippets::{errors::SnippetDomainError, store::SnippetCatalogCommittedUnknownError},
};

pub type StoreResult<T> = Result<T, StoreError>;

macro_rules! store_error {
    ($(#[$meta:meta])* $($variant:ident($error:ty)),* $(,)?) => {
        $(#[$meta])*
        #[derive(Debug)]
        pub enum StoreError {
            $($variant(Box<$error>),)*
            Message(String),
            Erased(Box<dyn Error>),
        }

        impl fmt::Display for StoreError {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $(Self::$variant(error) => fmt::Display::fmt(error, formatter),)*
                    Self::Message(message) => formatter.write_str(message),
                    Self::Erased(error) => fmt::Display::fmt(error, formatter),
                }
            }
        }

        impl From<StoreError> for Box<dyn Error> {
            fn from(error: StoreError) -> Self {
                match error {
                    $(StoreError::$variant(error) => error,)*
                    StoreError::Message(message) => message.into(),
                    StoreError::Erased(error) => error,
                }
            }
        }

        $(impl From<$error> for StoreError {
            fn from(error: $error) -> Self {
                Self::$variant(Box::new(error))
            }
        })*
    };
}

store_error! {
    Domain(DomainError),
    Ticket(TicketDomainError),
    TicketValidation(TicketValidationError),
    ChatBoard(ChatBoardDomainError),
    Snippet(SnippetDomainError),
    Preamble(PreambleDomainError),
    ScheduledPrompt(ScheduledPromptDomainError),
    Canvas(CanvasError),
    ModelSelection(ModelSelectionError),
    AgentCall(AgentCallError),
    AuthValidation(AuthValidationError),
    AuthSnapshotChanged(AuthSnapshotChangedError),
    ExecutorConfigUpgrade(ExecutorConfigUpgradeError),
    InvalidUrl(InvalidUrl),
    UrlParse(url::ParseError),
    Token(jsonwebtoken::errors::Error),
    TemplateExpansion(TemplateExpansionError),
    LoadChatBoards(LoadChatBoardsError),
    ChatBoardCommittedUnknown(ChatBoardCatalogCommittedUnknownError),
    SnippetCommittedUnknown(SnippetCatalogCommittedUnknownError),
    PreambleCommittedUnknown(PreambleCatalogCommittedUnknownError),
    InvalidTime(InvalidTimeValue),
    Named(NamedError),
    MalformedStoredJson(MalformedStoredJsonError),
    ReadState(ReadJsonStateError),
    Write(WriteFileError),
    AtomicWrite(AtomicWriteFailure),
    Io(io::Error),
    Json(serde_json::Error),
    Sqlite(rusqlite::Error),
    Join(JoinError),
}

impl StoreError {
    pub fn domain_error(&self) -> Option<&DomainError> {
        match self {
            Self::Domain(error) => Some(error),
            Self::Ticket(error) => Some(&***error),
            Self::Erased(error) => garcon_base::domain_error::as_domain_error(error.as_ref()),
            _ => None,
        }
    }
}

impl From<String> for StoreError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<Box<dyn Error>> for StoreError {
    fn from(error: Box<dyn Error>) -> Self {
        Self::Erased(error)
    }
}

impl From<&str> for StoreError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::{
        error_codes::ErrorCode, preambles::PreambleErrorCode, snippets::SnippetErrorCode,
    };
    use garcon_interface::errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode};

    use super::*;
    use crate::api_providers::endpoint_resolver::ModelSelectionErrorCode;

    trait NotAnError<Marker> {
        fn check() {}
    }
    impl<T: ?Sized> NotAnError<()> for T {}
    impl<T: ?Sized + Error> NotAnError<u8> for T {}
    const _: fn() = <StoreError as NotAnError<_>>::check;

    type IsOriginal = fn(&(dyn Error + 'static)) -> bool;

    fn aborted_task() -> JoinError {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let task = tokio::spawn(std::future::pending::<()>());
                task.abort();
                task.await.unwrap_err()
            })
    }

    fn variant_label(error: &StoreError) -> &'static str {
        match error {
            StoreError::Domain(_) => "Domain",
            StoreError::Ticket(_) => "Ticket",
            StoreError::TicketValidation(_) => "TicketValidation",
            StoreError::ChatBoard(_) => "ChatBoard",
            StoreError::Snippet(_) => "Snippet",
            StoreError::Preamble(_) => "Preamble",
            StoreError::ScheduledPrompt(_) => "ScheduledPrompt",
            StoreError::Canvas(_) => "Canvas",
            StoreError::ModelSelection(_) => "ModelSelection",
            StoreError::AgentCall(_) => "AgentCall",
            StoreError::AuthValidation(_) => "AuthValidation",
            StoreError::AuthSnapshotChanged(_) => "AuthSnapshotChanged",
            StoreError::ExecutorConfigUpgrade(_) => "ExecutorConfigUpgrade",
            StoreError::InvalidUrl(_) => "InvalidUrl",
            StoreError::UrlParse(_) => "UrlParse",
            StoreError::Token(_) => "Token",
            StoreError::TemplateExpansion(_) => "TemplateExpansion",
            StoreError::LoadChatBoards(_) => "LoadChatBoards",
            StoreError::ChatBoardCommittedUnknown(_) => "ChatBoardCommittedUnknown",
            StoreError::SnippetCommittedUnknown(_) => "SnippetCommittedUnknown",
            StoreError::PreambleCommittedUnknown(_) => "PreambleCommittedUnknown",
            StoreError::InvalidTime(_) => "InvalidTime",
            StoreError::Named(_) => "Named",
            StoreError::MalformedStoredJson(_) => "MalformedStoredJson",
            StoreError::ReadState(_) => "ReadState",
            StoreError::Write(_) => "Write",
            StoreError::AtomicWrite(_) => "AtomicWrite",
            StoreError::Io(_) => "Io",
            StoreError::Json(_) => "Json",
            StoreError::Sqlite(_) => "Sqlite",
            StoreError::Join(_) => "Join",
            StoreError::Message(_) => "Message",
            StoreError::Erased(_) => "Erased",
        }
    }

    fn io_failure() -> io::Error {
        std::fs::read("/nonexistent-garcon-store-error-fixture").unwrap_err()
    }

    #[test]
    fn every_variant_erases_to_the_error_it_holds() {
        let cases: Vec<(&str, StoreError, IsOriginal)> = vec![
            (
                "Domain",
                DomainError::new_validation("Invalid input").into(),
                |error| error.is::<DomainError>(),
            ),
            (
                "Ticket",
                crate::tickets::errors::ticket_error(ErrorCode::TICKET_NOT_FOUND, "Missing").into(),
                |error| error.is::<TicketDomainError>(),
            ),
            (
                "ChatBoard",
                ChatBoardDomainError::new("CHAT_BOARD_NOT_FOUND", "Missing", 404, false).into(),
                |error| error.is::<ChatBoardDomainError>(),
            ),
            (
                "Snippet",
                SnippetDomainError::new(SnippetErrorCode::VALIDATION_FAILED, "Invalid", 400).into(),
                |error| error.is::<SnippetDomainError>(),
            ),
            (
                "Preamble",
                PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, "Invalid", 400)
                    .into(),
                |error| error.is::<PreambleDomainError>(),
            ),
            (
                "ScheduledPrompt",
                ScheduledPromptDomainError::new("SCHEDULED_PROMPT_NOT_FOUND", "Missing", 404)
                    .into(),
                |error| error.is::<ScheduledPromptDomainError>(),
            ),
            (
                "Canvas",
                CanvasError::new("CANVAS_INVALID", "Invalid canvas ID", 400).into(),
                |error| error.is::<CanvasError>(),
            ),
            (
                "ModelSelection",
                ModelSelectionError::new("No model", ModelSelectionErrorCode::ModelNotFound).into(),
                |error| error.is::<ModelSelectionError>(),
            ),
            (
                "AgentCall",
                AgentCallError::with_code(
                    AgentDeliveryOutcome::Rejected,
                    "Rejected",
                    AgentIntegrationErrorCode::INVALID_ENDPOINT,
                )
                .into(),
                |error| error.is::<AgentCallError>(),
            ),
            (
                "AuthSnapshotChanged",
                AuthSnapshotChangedError.into(),
                |error| error.is::<AuthSnapshotChangedError>(),
            ),
            (
                "ExecutorConfigUpgrade",
                ExecutorConfigUpgradeError {
                    message: "Upgrade the file".into(),
                    cause: None,
                }
                .into(),
                |error| error.is::<ExecutorConfigUpgradeError>(),
            ),
            (
                "ChatBoardCommittedUnknown",
                ChatBoardCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<ChatBoardCatalogCommittedUnknownError>(),
            ),
            (
                "SnippetCommittedUnknown",
                SnippetCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<SnippetCatalogCommittedUnknownError>(),
            ),
            (
                "PreambleCommittedUnknown",
                PreambleCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<PreambleCatalogCommittedUnknownError>(),
            ),
            ("InvalidTime", InvalidTimeValue.into(), |error| {
                error.is::<InvalidTimeValue>()
            }),
            (
                "Named",
                garcon_base::errors::abort_error_with_message("Stopped").into(),
                |error| error.is::<NamedError>(),
            ),
            (
                "TicketValidation",
                TicketValidationError::new("Invalid ticket").into(),
                |error| error.is::<TicketValidationError>(),
            ),
            (
                "AuthValidation",
                AuthValidationError::new("Invalid credentials").into(),
                |error| error.is::<AuthValidationError>(),
            ),
            (
                "InvalidUrl",
                garcon_base::executor_connection_url::executor_connection_url("not a url", "")
                    .unwrap_err()
                    .into(),
                |error| error.is::<InvalidUrl>(),
            ),
            (
                "UrlParse",
                url::Url::parse("not a url").unwrap_err().into(),
                |error| error.is::<url::ParseError>(),
            ),
            (
                "Token",
                jsonwebtoken::errors::Error::from(jsonwebtoken::errors::ErrorKind::InvalidToken)
                    .into(),
                |error| error.is::<jsonwebtoken::errors::Error>(),
            ),
            (
                "TemplateExpansion",
                TemplateExpansionError::MissingValue.into(),
                |error| error.is::<TemplateExpansionError>(),
            ),
            (
                "LoadChatBoards",
                LoadChatBoardsError {
                    path: "chat-boards.json".into(),
                    cause: Box::new(io_failure()),
                }
                .into(),
                |error| error.is::<LoadChatBoardsError>(),
            ),
            (
                "MalformedStoredJson",
                garcon_base::stored_json::parse_stored_json("{", "fixture.json")
                    .unwrap_err()
                    .into(),
                |error| error.is::<MalformedStoredJsonError>(),
            ),
            (
                "AtomicWrite",
                AtomicWriteFailure::new(false, Box::new(io_failure())).into(),
                |error| error.is::<AtomicWriteFailure>(),
            ),
            ("Join", aborted_task().into(), |error| {
                error.is::<JoinError>()
            }),
            ("Io", io_failure().into(), |error| error.is::<io::Error>()),
            (
                "Json",
                serde_json::from_value::<String>(serde_json::json!(1))
                    .unwrap_err()
                    .into(),
                |error| error.is::<serde_json::Error>(),
            ),
            (
                "Sqlite",
                rusqlite::Error::QueryReturnedNoRows.into(),
                |error| error.is::<rusqlite::Error>(),
            ),
            (
                "ReadState",
                ReadJsonStateError::Io(io_failure()).into(),
                |error| error.is::<ReadJsonStateError>(),
            ),
            ("Write", WriteFileError::Io(io_failure()).into(), |error| {
                error.is::<WriteFileError>()
            }),
            ("Message", "Stored file is invalid".into(), |error| {
                format!("{error:?}") == "\"Stored file is invalid\""
            }),
            (
                "Erased",
                StoreError::from(Box::<dyn Error>::from(io_failure())),
                |error| error.is::<io::Error>(),
            ),
        ];
        for (variant, error, is_original) in cases {
            assert_eq!(variant_label(&error), variant);
            let message = error.to_string();
            let erased: Box<dyn Error> = error.into();
            assert!(is_original(erased.as_ref()), "{variant}");
            assert_eq!(erased.to_string(), message, "{variant}");
        }
    }

    #[test]
    fn erasure_keeps_the_domain_fields_callers_answer_with() {
        let erased: Box<dyn Error> = StoreError::from(DomainError::new(
            ErrorCode::EXECUTOR_NOT_FOUND,
            "Executor not found",
            404,
            false,
        ))
        .into();
        let domain = garcon_base::domain_error::as_domain_error(erased.as_ref()).unwrap();
        assert_eq!(
            (domain.code, domain.status, domain.retryable),
            (ErrorCode::EXECUTOR_NOT_FOUND, 404, false)
        );
    }
}
