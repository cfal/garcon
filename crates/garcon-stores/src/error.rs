use std::{error::Error, fmt, io};

use garcon_base::{
    errors::NamedError,
    json_file_store::{AtomicWriteFailure, ReadJsonStateError, WriteFileError},
    stored_json::MalformedStoredJsonError,
};
use garcon_contract::{
    auth::AuthValidationError, executor_connection_url::InvalidUrl,
    template_tokens::TemplateExpansionError, ticket_validation::TicketValidationError,
};
use garcon_interface::{
    domain_error::DomainError, errors::AgentCallError, ticket_error::TicketDomainError,
};
use garcon_js::InvalidTimeValue;
use tokio::task::JoinError;

use crate::{
    api_providers::endpoint_resolver::ModelSelectionError,
    auth::store::AuthSnapshotChangedError,
    chat_boards::{
        errors::{ChatBoardCatalogCommittedUnknownError, ChatBoardDomainError},
        store::LoadChatBoardsError,
    },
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

        impl StoreError {
            fn as_dyn(&self) -> Option<&(dyn Error + 'static)> {
                match self {
                    $(Self::$variant(error) => Some(error.as_ref()),)*
                    Self::Message(_) => None,
                    Self::Erased(error) => Some(error.as_ref()),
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

macro_rules! store_error_variants {
    ($callback:ident) => {
        $callback! {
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
    };
}

store_error_variants!(store_error);

impl StoreError {
    fn find<T: Error + 'static>(&self) -> Option<&T> {
        self.as_dyn()?.downcast_ref()
    }

    pub fn auth_snapshot_changed(&self) -> bool {
        self.find::<AuthSnapshotChangedError>().is_some()
    }

    pub fn chat_board_committed_unknown(&self) -> bool {
        self.find::<ChatBoardCatalogCommittedUnknownError>()
            .is_some()
    }

    pub fn snippet_committed_unknown(&self) -> bool {
        self.find::<SnippetCatalogCommittedUnknownError>().is_some()
    }

    pub fn preamble_committed_unknown(&self) -> bool {
        self.find::<PreambleCatalogCommittedUnknownError>()
            .is_some()
    }

    pub fn canvas_error(&self) -> Option<&CanvasError> {
        self.find()
    }

    pub fn domain_error(&self) -> Option<&DomainError> {
        match self {
            Self::Domain(error) => Some(error),
            Self::Ticket(error) => Some(&***error),
            Self::Erased(error) => garcon_interface::domain_error::as_domain_error(error.as_ref()),
            Self::TicketValidation(_)
            | Self::ChatBoard(_)
            | Self::Snippet(_)
            | Self::Preamble(_)
            | Self::ScheduledPrompt(_)
            | Self::Canvas(_)
            | Self::ModelSelection(_)
            | Self::AgentCall(_)
            | Self::AuthValidation(_)
            | Self::AuthSnapshotChanged(_)
            | Self::ExecutorConfigUpgrade(_)
            | Self::InvalidUrl(_)
            | Self::UrlParse(_)
            | Self::Token(_)
            | Self::TemplateExpansion(_)
            | Self::LoadChatBoards(_)
            | Self::ChatBoardCommittedUnknown(_)
            | Self::SnippetCommittedUnknown(_)
            | Self::PreambleCommittedUnknown(_)
            | Self::InvalidTime(_)
            | Self::Named(_)
            | Self::MalformedStoredJson(_)
            | Self::ReadState(_)
            | Self::Write(_)
            | Self::AtomicWrite(_)
            | Self::Io(_)
            | Self::Json(_)
            | Self::Sqlite(_)
            | Self::Join(_)
            | Self::Message(_) => None,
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
    use garcon_interface::{
        diagnostics::error_metadata,
        errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    };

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

    macro_rules! variant_labels {
        ($($variant:ident($error:ty)),* $(,)?) => {
            const VARIANTS: &[&str] = &[$(stringify!($variant),)* "Message", "Erased"];

            fn variant_label(error: &StoreError) -> &'static str {
                match error {
                    $(StoreError::$variant(_) => stringify!($variant),)*
                    StoreError::Message(_) => "Message",
                    StoreError::Erased(_) => "Erased",
                }
            }
        };
    }

    store_error_variants!(variant_labels);

    type Expected = (&'static str, Option<&'static str>, Option<u16>);

    fn status(error: &(dyn Error + 'static)) -> Option<u16> {
        garcon_interface::domain_error::as_domain_error(error)
            .map(|error| error.status)
            .or_else(|| {
                error
                    .downcast_ref::<ChatBoardDomainError>()
                    .map(|error| error.status)
            })
            .or_else(|| {
                error
                    .downcast_ref::<SnippetDomainError>()
                    .map(|error| error.status)
            })
            .or_else(|| {
                error
                    .downcast_ref::<PreambleDomainError>()
                    .map(|error| error.status)
            })
            .or_else(|| {
                error
                    .downcast_ref::<ScheduledPromptDomainError>()
                    .map(|error| error.status)
            })
            .or_else(|| {
                error
                    .downcast_ref::<CanvasError>()
                    .map(|error| error.status)
            })
    }

    fn io_failure() -> io::Error {
        std::fs::read("/nonexistent-garcon-store-error-fixture").unwrap_err()
    }

    type Classified = (&'static str, fn() -> StoreError, fn(&StoreError) -> bool);

    #[test]
    fn each_classification_holds_for_the_typed_and_the_erased_form() {
        let classified: Vec<Classified> = vec![
            (
                "AuthSnapshotChanged",
                || AuthSnapshotChangedError.into(),
                StoreError::auth_snapshot_changed,
            ),
            (
                "ChatBoardCommittedUnknown",
                || ChatBoardCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                StoreError::chat_board_committed_unknown,
            ),
            (
                "SnippetCommittedUnknown",
                || SnippetCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                StoreError::snippet_committed_unknown,
            ),
            (
                "PreambleCommittedUnknown",
                || PreambleCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                StoreError::preamble_committed_unknown,
            ),
            (
                "Canvas",
                || CanvasError::new("CANVAS_CORRUPT", "Unreadable canvas", 422).into(),
                |error| {
                    error
                        .canvas_error()
                        .is_some_and(|error| (error.code, error.status) == ("CANVAS_CORRUPT", 422))
                },
            ),
        ];
        for (label, make, classify) in classified {
            let typed = make();
            assert!(!matches!(typed, StoreError::Erased(_)), "{label}");
            assert!(classify(&typed), "{label} typed");
            let erased = StoreError::Erased(make().into());
            assert!(classify(&erased), "{label} erased");
            assert!(!classify(&io_failure().into()), "{label} unrelated");
            assert!(
                !classify(&"Stored file is invalid".into()),
                "{label} message"
            );
        }
    }

    #[test]
    fn every_variant_erases_to_the_error_it_holds() {
        let cases: Vec<(&str, StoreError, IsOriginal, Expected)> = vec![
            (
                "Domain",
                DomainError::new_validation("Invalid input").into(),
                |error| error.is::<DomainError>(),
                (
                    "ValidationDomainError",
                    Some("VALIDATION_FAILED"),
                    Some(400),
                ),
            ),
            (
                "Ticket",
                crate::tickets::errors::ticket_error(ErrorCode::TICKET_NOT_FOUND, "Missing").into(),
                |error| error.is::<TicketDomainError>(),
                ("TicketDomainError", Some("TICKET_NOT_FOUND"), Some(404)),
            ),
            (
                "ChatBoard",
                ChatBoardDomainError::new("CHAT_BOARD_NOT_FOUND", "Missing", 404, false).into(),
                |error| error.is::<ChatBoardDomainError>(),
                (
                    "ChatBoardDomainError",
                    Some("CHAT_BOARD_NOT_FOUND"),
                    Some(404),
                ),
            ),
            (
                "Snippet",
                SnippetDomainError::new(SnippetErrorCode::VALIDATION_FAILED, "Invalid", 400).into(),
                |error| error.is::<SnippetDomainError>(),
                ("Error", None, Some(400)),
            ),
            (
                "Preamble",
                PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, "Invalid", 400)
                    .into(),
                |error| error.is::<PreambleDomainError>(),
                ("Error", None, Some(400)),
            ),
            (
                "ScheduledPrompt",
                ScheduledPromptDomainError::new("SCHEDULED_PROMPT_NOT_FOUND", "Missing", 404)
                    .into(),
                |error| error.is::<ScheduledPromptDomainError>(),
                ("Error", None, Some(404)),
            ),
            (
                "Canvas",
                CanvasError::new("CANVAS_INVALID", "Invalid canvas ID", 400).into(),
                |error| error.is::<CanvasError>(),
                ("Error", None, Some(400)),
            ),
            (
                "ModelSelection",
                ModelSelectionError::new("No model", ModelSelectionErrorCode::ModelNotFound).into(),
                |error| error.is::<ModelSelectionError>(),
                ("Error", None, None),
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
                ("AgentCallError", Some("INVALID_ENDPOINT"), None),
            ),
            (
                "AuthSnapshotChanged",
                AuthSnapshotChangedError.into(),
                |error| error.is::<AuthSnapshotChangedError>(),
                ("Error", None, None),
            ),
            (
                "ExecutorConfigUpgrade",
                ExecutorConfigUpgradeError {
                    message: "Upgrade the file".into(),
                    cause: None,
                }
                .into(),
                |error| error.is::<ExecutorConfigUpgradeError>(),
                ("Error", None, None),
            ),
            (
                "ChatBoardCommittedUnknown",
                ChatBoardCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<ChatBoardCatalogCommittedUnknownError>(),
                ("Error", None, None),
            ),
            (
                "SnippetCommittedUnknown",
                SnippetCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<SnippetCatalogCommittedUnknownError>(),
                ("Error", None, None),
            ),
            (
                "PreambleCommittedUnknown",
                PreambleCatalogCommittedUnknownError(Box::new(io_failure())).into(),
                |error| error.is::<PreambleCatalogCommittedUnknownError>(),
                ("Error", None, None),
            ),
            (
                "InvalidTime",
                InvalidTimeValue.into(),
                |error| error.is::<InvalidTimeValue>(),
                ("RangeError", None, None),
            ),
            (
                "Named",
                garcon_base::errors::abort_error_with_message("Stopped").into(),
                |error| error.is::<NamedError>(),
                ("AbortError", None, None),
            ),
            (
                "TicketValidation",
                TicketValidationError::new("Invalid ticket").into(),
                |error| error.is::<TicketValidationError>(),
                ("TicketValidationError", None, None),
            ),
            (
                "AuthValidation",
                AuthValidationError::new("Invalid credentials").into(),
                |error| error.is::<AuthValidationError>(),
                ("Error", None, None),
            ),
            (
                "InvalidUrl",
                garcon_contract::executor_connection_url::executor_connection_url("not a url", "")
                    .unwrap_err()
                    .into(),
                |error| error.is::<InvalidUrl>(),
                ("Error", None, None),
            ),
            (
                "UrlParse",
                url::Url::parse("not a url").unwrap_err().into(),
                |error| error.is::<url::ParseError>(),
                ("Error", None, None),
            ),
            (
                "Token",
                jsonwebtoken::errors::Error::from(jsonwebtoken::errors::ErrorKind::InvalidToken)
                    .into(),
                |error| error.is::<jsonwebtoken::errors::Error>(),
                ("Error", None, None),
            ),
            (
                "TemplateExpansion",
                TemplateExpansionError::MissingValue.into(),
                |error| error.is::<TemplateExpansionError>(),
                ("Error", None, None),
            ),
            (
                "LoadChatBoards",
                LoadChatBoardsError {
                    path: "chat-boards.json".into(),
                    cause: Box::new(io_failure()),
                }
                .into(),
                |error| error.is::<LoadChatBoardsError>(),
                ("Error", None, None),
            ),
            (
                "MalformedStoredJson",
                garcon_base::stored_json::parse_stored_json("{", "fixture.json")
                    .unwrap_err()
                    .into(),
                |error| error.is::<MalformedStoredJsonError>(),
                ("MalformedStoredJsonError", None, None),
            ),
            (
                "AtomicWrite",
                AtomicWriteFailure::new(false, Box::new(io_failure())).into(),
                |error| error.is::<AtomicWriteFailure>(),
                ("Error", None, None),
            ),
            (
                "Join",
                aborted_task().into(),
                |error| error.is::<JoinError>(),
                ("Error", None, None),
            ),
            (
                "Io",
                io_failure().into(),
                |error| error.is::<io::Error>(),
                ("Error", Some("ENOENT"), None),
            ),
            (
                "Json",
                serde_json::from_value::<String>(serde_json::json!(1))
                    .unwrap_err()
                    .into(),
                |error| error.is::<serde_json::Error>(),
                ("Error", None, None),
            ),
            (
                "Sqlite",
                rusqlite::Error::QueryReturnedNoRows.into(),
                |error| error.is::<rusqlite::Error>(),
                ("Error", None, None),
            ),
            (
                "ReadState",
                ReadJsonStateError::Io(io_failure()).into(),
                |error| error.is::<ReadJsonStateError>(),
                ("Error", Some("ENOENT"), None),
            ),
            (
                "Write",
                WriteFileError::Io(io_failure()).into(),
                |error| error.is::<WriteFileError>(),
                ("Error", Some("ENOENT"), None),
            ),
            (
                "Message",
                "Stored file is invalid".into(),
                |error| format!("{error:?}") == "\"Stored file is invalid\"",
                ("Error", None, None),
            ),
            (
                "Erased",
                StoreError::from(Box::<dyn Error>::from(io_failure())),
                |error| error.is::<io::Error>(),
                ("Error", Some("ENOENT"), None),
            ),
        ];
        let mut labels: Vec<&str> = cases.iter().map(|case| case.0).collect();
        labels.sort_unstable();
        let mut variants = VARIANTS.to_vec();
        variants.sort_unstable();
        assert_eq!(labels, variants);
        for (variant, error, is_original, expected) in cases {
            assert_eq!(variant_label(&error), variant);
            let message = error.to_string();
            let erased: Box<dyn Error> = error.into();
            assert!(is_original(erased.as_ref()), "{variant}");
            assert_eq!(erased.to_string(), message, "{variant}");
            let metadata = if erased.is::<ChatBoardDomainError>() {
                crate::diagnostics::store_diagnostic(erased.as_ref())
                    .unwrap()
                    .diagnostic_metadata()
            } else {
                error_metadata(erased.as_ref())
            };
            let resolved = (metadata.name, metadata.code, status(erased.as_ref()));
            assert_eq!(resolved, expected, "{variant}");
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
        let domain = garcon_interface::domain_error::as_domain_error(erased.as_ref()).unwrap();
        assert_eq!(
            (domain.code, domain.status, domain.retryable),
            (ErrorCode::EXECUTOR_NOT_FOUND, 404, false)
        );
    }
}
