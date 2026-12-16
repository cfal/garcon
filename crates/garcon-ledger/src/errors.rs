use std::{error::Error, fmt, io, sync::Arc};

use garcon_base::{
    errors::{DiagnosticError, ErrorMetadata},
    stored_json::MalformedStoredJsonError,
};
use garcon_contract::{
    async_user_questions::InvalidAsyncQuestionReply, preamble_prefix::PreamblePrefixTooLong,
    template_tokens::TemplateExpansionError,
};
use garcon_interface::{
    diagnostics::error_metadata, errors::executor_disconnect::as_agent_call_error,
};
use garcon_interface::{domain_error::as_domain_error, errors::AgentIntegrationError};
use serde::Serialize;

use crate::{
    blocking_store::ProbeFailure,
    blocks::BlockError,
    failure_fences::SharedLedgerFailure,
    sqlite_operations::{QueryFailure, SqliteError, TransactionFailure, sqlite_error_metadata},
};

#[derive(Debug)]
pub(crate) struct BlockReadFailure(pub Arc<io::Error>);

impl fmt::Display for BlockReadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Transcript block BLOB read failed: {}", self.0)
    }
}

impl Error for BlockReadFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(io_or_sqlite_cause(&self.0))
    }
}

pub(crate) fn io_or_sqlite_cause(error: &io::Error) -> &(dyn Error + 'static) {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rusqlite::Error>())
        .map_or(error as &dyn Error, |cause| cause)
}

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error("{0}")]
    Ledger(String),
    #[error("Transcript ledger is fenced for chat {chat_id}")]
    Fenced {
        chat_id: String,
        #[source]
        cause: Box<dyn Error>,
    },
    #[error("Transcript ledger has no current view for chat {chat_id}")]
    ViewNotInitialized { chat_id: String },
    #[error("Transcript view {requested_view_id} was replaced by {current_view_id}")]
    StaleView {
        chat_id: String,
        requested_view_id: String,
        current_view_id: String,
    },
    #[error("{0}")]
    InvalidReplayRequest(String),
    #[error("Client message {client_message_id} was already submitted with different content")]
    SubmissionConflict { client_message_id: String },
    #[error("{0}")]
    Schema(String),
    #[error("Transcript ledger for chat {chat_id} closed during a bulk operation")]
    BulkOperationAbandoned { chat_id: String },
    #[error("Transcript ledger checkpoint did not complete")]
    IncompleteCheckpoint {
        busy_frames: i64,
        log_frames: i64,
        checkpointed_frames: i64,
    },
    #[error("This permission request is no longer actionable")]
    PermissionNotActionable,
    #[error("Transcript ledger for chat {chat_id} is a read-only legacy ledger")]
    LegacyLedgerReadOnly { chat_id: String },
}

impl DiagnosticError for LedgerError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        let name = match self {
            Self::Ledger(_) => "LedgerError",
            Self::Fenced { .. } => "LedgerFencedError",
            Self::ViewNotInitialized { .. } => "TranscriptViewNotInitializedError",
            Self::StaleView { .. } => "StaleTranscriptViewError",
            Self::InvalidReplayRequest(_) => "InvalidTranscriptReplayRequestError",
            Self::SubmissionConflict { .. } => "SubmissionConflictError",
            Self::Schema(_) => "LedgerSchemaError",
            Self::BulkOperationAbandoned { .. } => "LedgerBulkOperationAbandonedError",
            Self::IncompleteCheckpoint { .. } => "IncompleteLedgerCheckpointError",
            Self::PermissionNotActionable => "PermissionNotActionableError",
            Self::LegacyLedgerReadOnly { .. } => "LegacyLedgerReadOnlyError",
        };
        ErrorMetadata { name, code: None }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Transcript producer sink is closed")]
pub struct TranscriptSinkClosedError;

impl DiagnosticError for TranscriptSinkClosedError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "TranscriptSinkClosedError",
            code: None,
        }
    }
}

pub const UNDECODABLE_LEDGER_ROW: &str = "UNDECODABLE_LEDGER_ROW";

#[derive(Debug, thiserror::Error)]
#[error("Stored transcript row is invalid")]
pub struct UndecodableLedgerRowError {
    #[source]
    pub cause: LedgerCodecError,
}

impl DiagnosticError for UndecodableLedgerRowError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "UndecodableLedgerRowError",
            code: Some(UNDECODABLE_LEDGER_ROW),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LedgerCodecError {
    #[error("{0}")]
    Type(String),
    #[error("Invalid agent switch executor")]
    InvalidAgentSwitchExecutor,
    #[error(transparent)]
    MalformedStoredJson(#[from] MalformedStoredJsonError),
    #[error(transparent)]
    InvalidAsyncQuestionReply(#[from] InvalidAsyncQuestionReply),
    #[error(transparent)]
    Serialize(#[from] serde_json::Error),
    #[error(transparent)]
    Block(#[from] BlockError),
}

impl LedgerCodecError {
    pub fn is_domain_error(&self) -> bool {
        match self {
            Self::Type(_) | Self::InvalidAsyncQuestionReply(_) | Self::Serialize(_) => true,
            Self::InvalidAgentSwitchExecutor | Self::MalformedStoredJson(_) | Self::Block(_) => {
                false
            }
        }
    }
}

impl DiagnosticError for LedgerCodecError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        let name = match self {
            Self::Type(_) | Self::InvalidAsyncQuestionReply(_) | Self::Serialize(_) => "TypeError",
            Self::InvalidAgentSwitchExecutor => "Error",
            Self::MalformedStoredJson(_) => "MalformedStoredJsonError",
            Self::Block(_) => "CorruptTranscriptBlockError",
        };
        ErrorMetadata { name, code: None }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeFenceDiagnostic {
    pub cause_name: String,
    pub cause_code: String,
}

impl LedgerError {
    pub fn is_bulk_operation_abandoned(error: &(dyn Error + 'static)) -> bool {
        matches!(
            error.downcast_ref(),
            Some(LedgerError::BulkOperationAbandoned { .. })
        )
    }
}

pub fn safe_fence_diagnostic(error: &(dyn Error + 'static)) -> SafeFenceDiagnostic {
    let cause = match error.downcast_ref::<LedgerError>() {
        Some(LedgerError::Fenced { cause, .. }) => Some(cause.as_ref()),
        _ => None,
    };
    let metadata = cause.map(cause_metadata);
    SafeFenceDiagnostic {
        cause_name: safe_name(metadata.map(|m| m.name))
            .unwrap_or(UNKNOWN_FIELD)
            .into(),
        cause_code: safe_code(metadata.and_then(|m| m.code))
            .unwrap_or(UNKNOWN_FIELD)
            .into(),
    }
}

pub fn transcript_failure_metadata<'a>(error: &'a (dyn Error + 'static)) -> ErrorMetadata<'a> {
    if let Some(error) = as_domain_error(error) {
        return ErrorMetadata::coded(error.kind.name(), error.code.as_str());
    }
    if let Some(error) = as_agent_call_error(error) {
        return ErrorMetadata::coded("AgentCallError", error.code.as_str());
    }
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        return ErrorMetadata::coded("AgentIntegrationError", error.code.as_str());
    }
    let metadata = cause_metadata(error);
    ErrorMetadata {
        name: safe_name(Some(metadata.name)).unwrap_or("UnknownError"),
        code: safe_code(metadata.code),
    }
}

fn ledger_diagnostic<'a>(error: &'a (dyn Error + 'static)) -> Option<ErrorMetadata<'a>> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return Some(error.diagnostic_metadata());
            })*
        };
    }
    diagnostic!(
        LedgerCodecError,
        LedgerError,
        SqliteError,
        TranscriptSinkClosedError,
        UndecodableLedgerRowError,
    );
    None
}

fn cause_metadata<'a>(cause: &'a (dyn Error + 'static)) -> ErrorMetadata<'a> {
    if let Some(error) = cause.downcast_ref::<rusqlite::Error>() {
        return sqlite_error_metadata(error);
    }
    if (cause.is::<BlockReadFailure>() || cause.is::<ProbeFailure>())
        && let Some(source) = cause.source()
    {
        return cause_metadata(source);
    }
    if let Some(error) = cause.downcast_ref::<QueryFailure>() {
        return cause_metadata(error.0.as_ref());
    }
    if let Some(error) = cause.downcast_ref::<TransactionFailure>() {
        return cause_metadata(error.cause.as_ref());
    }
    if let Some(error) = cause.downcast_ref::<SharedLedgerFailure>()
        && let Some(source) = error.source()
    {
        return cause_metadata(source);
    }
    if let Some(metadata) = ledger_diagnostic(cause) {
        return metadata;
    }
    if let Some(error) = cause.downcast_ref::<TemplateExpansionError>() {
        let name = match error {
            TemplateExpansionError::TooLong(_) => "TemplateExpansionTooLongError",
            TemplateExpansionError::MissingValue => "TypeError",
        };
        return ErrorMetadata { name, code: None };
    }
    if cause.is::<PreamblePrefixTooLong>() {
        return ErrorMetadata {
            name: "RangeError",
            code: None,
        };
    }
    error_metadata(cause)
}

const UNKNOWN_FIELD: &str = "UNKNOWN";

fn safe_name(value: Option<&str>) -> Option<&str> {
    safe_identifier(value, u8::is_ascii_alphabetic, |b| {
        b.is_ascii_alphanumeric()
    })
}

fn safe_code(value: Option<&str>) -> Option<&str> {
    safe_identifier(value, u8::is_ascii_uppercase, |b| {
        b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'
    })
}

fn safe_identifier(
    value: Option<&str>,
    first: impl Fn(&u8) -> bool,
    rest: impl Fn(u8) -> bool,
) -> Option<&str> {
    value.filter(|value| {
        value.len() <= 64
            && value.as_bytes().first().is_some_and(first)
            && value.bytes().skip(1).all(rest)
    })
}

#[cfg(test)]
mod tests {
    use garcon_base::stored_json::parse_stored_json;
    use garcon_interface::producer::AgentProducerEvent;
    use garcon_js::Number;
    use rusqlite::Connection;

    use super::*;
    use crate::{
        blocks::{BlockDecoder, BlockExtent},
        codec::{StoredLedgerRow, decode_ledger_row, decode_stored_ledger_row},
        producer_lease::ProducerLease,
        sqlite_operations::{get_transaction_rollback_failure, run_query},
        staging_views::StagingViews,
    };

    fn variant(error: &LedgerCodecError) -> usize {
        match error {
            LedgerCodecError::Type(_) => 0,
            LedgerCodecError::InvalidAgentSwitchExecutor => 1,
            LedgerCodecError::MalformedStoredJson(_) => 2,
            LedgerCodecError::InvalidAsyncQuestionReply(_) => 3,
            LedgerCodecError::Serialize(_) => 4,
            LedgerCodecError::Block(_) => 5,
        }
    }

    #[test]
    fn a_codec_error_is_a_domain_error_exactly_when_its_name_is_type_error() {
        let cases = [
            (
                LedgerCodecError::Type("Stored chat message is invalid".into()),
                "TypeError",
            ),
            (LedgerCodecError::InvalidAgentSwitchExecutor, "Error"),
            (
                LedgerCodecError::MalformedStoredJson(
                    parse_stored_json("{", "Ledger payload").unwrap_err(),
                ),
                "MalformedStoredJsonError",
            ),
            (
                LedgerCodecError::InvalidAsyncQuestionReply(InvalidAsyncQuestionReply::Reply),
                "TypeError",
            ),
            (
                LedgerCodecError::Serialize(
                    garcon_js::json::from_str::<serde_json::Value>("{").unwrap_err(),
                ),
                "TypeError",
            ),
            (
                LedgerCodecError::Block(crate::blocks::BlockError::Truncated),
                "CorruptTranscriptBlockError",
            ),
        ];
        let mut covered: Vec<_> = cases.iter().map(|(error, _)| variant(error)).collect();
        covered.sort_unstable();
        assert_eq!(covered, [0, 1, 2, 3, 4, 5], "every variant has a case");
        for (error, name) in &cases {
            assert_eq!(error.diagnostic_metadata().name, *name, "{error:?}");
            assert_eq!(error.is_domain_error(), *name == "TypeError", "{error:?}");
        }
    }

    #[test]
    fn only_an_abandoned_bulk_operation_interrupts_a_combined_read() {
        let abandoned = LedgerError::BulkOperationAbandoned {
            chat_id: "chat".into(),
        };
        assert!(LedgerError::is_bulk_operation_abandoned(&abandoned));
        assert!(!LedgerError::is_bulk_operation_abandoned(
            &LedgerError::Schema(abandoned.to_string())
        ));
        assert!(!LedgerError::is_bulk_operation_abandoned(
            &io::Error::other(abandoned.to_string())
        ));
    }

    #[test]
    fn transcript_failure_metadata_keeps_typed_ledger_identifiers_through_wrappers() {
        let row = StoredLedgerRow {
            view_id: "synthetic-view".into(),
            ordinal: Number(1.0),
            kind: "user-input".into(),
            at: "2026-01-01T00:00:00.000Z".into(),
            client_message_id: None,
            payload_json: "{".into(),
        };
        let closed_sink = ProducerLease::new(|_, _| Ok(()), |_| Ok(()));
        closed_sink.close().unwrap();
        let closed = closed_sink
            .sink()
            .publish(AgentProducerEvent::Rows { rows: vec![] })
            .unwrap_err();
        assert!(closed.is::<TranscriptSinkClosedError>());

        let staging = StagingViews::default();
        let generation = staging.generation("synthetic");
        staging.abandon("synthetic");
        let abandoned: Box<dyn std::error::Error> = staging
            .assert_generation("synthetic", generation)
            .unwrap_err()
            .into();
        assert!(abandoned.is::<LedgerError>());

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE witness (id INTEGER PRIMARY KEY); INSERT INTO witness VALUES (1)",
        )
        .unwrap();
        let query_failure = || {
            let error: Box<dyn Error> =
                run_query(&db, |db| db.execute("INSERT INTO witness VALUES (1)", []))
                    .unwrap_err()
                    .into();
            assert!(
                error
                    .source()
                    .is_some_and(|cause| cause.is::<SqliteError>())
            );
            error
        };
        let undecodable =
            || -> UndecodableLedgerRowError { decode_stored_ledger_row(&row).unwrap_err() };
        let transaction = TransactionFailure {
            cause: undecodable().into(),
            rollback_failure: query_failure(),
        };
        let rollback = get_transaction_rollback_failure(&transaction).unwrap();
        assert_eq!(
            transcript_failure_metadata(rollback).code,
            Some("SQLITE_CONSTRAINT_PRIMARYKEY")
        );
        let raw_sqlite = || {
            db.execute("INSERT INTO witness VALUES (1)", [])
                .unwrap_err()
        };
        let corrupt_block = || {
            LedgerCodecError::from(
                BlockDecoder::default()
                    .open(
                        BlockExtent {
                            start_ordinal: 1,
                            end_ordinal: 1,
                            raw_bytes: 32,
                        },
                        &[0],
                    )
                    .unwrap_err(),
            )
        };
        let cases: [(Box<dyn Error>, &str, Option<&str>); 12] = [
            (
                Box::new(transaction),
                "UndecodableLedgerRowError",
                Some("UNDECODABLE_LEDGER_ROW"),
            ),
            (
                query_failure(),
                "SQLiteError",
                Some("SQLITE_CONSTRAINT_PRIMARYKEY"),
            ),
            (
                raw_sqlite().into(),
                "SQLiteError",
                Some("SQLITE_CONSTRAINT_PRIMARYKEY"),
            ),
            (
                Box::new(BlockReadFailure(Arc::new(io::Error::other(raw_sqlite())))),
                "SQLiteError",
                Some("SQLITE_CONSTRAINT_PRIMARYKEY"),
            ),
            (io::Error::other(raw_sqlite()).into(), "Error", None),
            (
                Box::new(SharedLedgerFailure::new(closed)),
                "TranscriptSinkClosedError",
                None,
            ),
            (
                undecodable().into(),
                "UndecodableLedgerRowError",
                Some("UNDECODABLE_LEDGER_ROW"),
            ),
            (abandoned, "LedgerBulkOperationAbandonedError", None),
            (
                Box::new(LedgerError::LegacyLedgerReadOnly {
                    chat_id: "synthetic".into(),
                }),
                "LegacyLedgerReadOnlyError",
                None,
            ),
            (
                decode_ledger_row(&row).unwrap_err().into(),
                "MalformedStoredJsonError",
                None,
            ),
            (corrupt_block().into(), "CorruptTranscriptBlockError", None),
            (
                Box::new(UndecodableLedgerRowError {
                    cause: corrupt_block(),
                }),
                "UndecodableLedgerRowError",
                Some("UNDECODABLE_LEDGER_ROW"),
            ),
        ];
        for (error, name, code) in cases {
            let metadata = transcript_failure_metadata(error.as_ref());
            assert_eq!((metadata.name, metadata.code), (name, code), "{error:?}");
            let fence = LedgerError::Fenced {
                chat_id: "synthetic".into(),
                cause: error,
            };
            let diagnostic = safe_fence_diagnostic(&fence);
            assert_eq!(diagnostic.cause_name, name);
            assert_eq!(diagnostic.cause_code, code.unwrap_or("UNKNOWN"));
        }
    }

    #[test]
    fn transcript_failure_metadata_drops_untyped_or_unsafe_identifiers() {
        #[derive(Debug, thiserror::Error)]
        #[error("Opaque wrapper")]
        struct OpaqueWrapper(#[source] Box<dyn Error>);

        let erased: Box<dyn Error> = "SYNTHETIC_PRIVATE_MESSAGE".into();
        let metadata = transcript_failure_metadata(erased.as_ref());
        assert_eq!((metadata.name, metadata.code), ("Error", None));

        let unsafe_identifiers = garcon_base::errors::NamedError {
            name: "Synthetic private name".into(),
            message: "SYNTHETIC_PRIVATE_MESSAGE".into(),
            code: Some("synthetic-private-code".into()),
        };
        let metadata = transcript_failure_metadata(&unsafe_identifiers);
        assert_eq!((metadata.name, metadata.code), ("UnknownError", None));

        let fence = LedgerError::Fenced {
            chat_id: "synthetic".into(),
            cause: unsafe_identifiers.into(),
        };
        let diagnostic = safe_fence_diagnostic(&fence);
        assert_eq!(diagnostic.cause_name, "UNKNOWN");
        assert_eq!(diagnostic.cause_code, "UNKNOWN");
        let metadata = transcript_failure_metadata(&fence);
        assert_eq!((metadata.name, metadata.code), ("LedgerFencedError", None));

        let safe_identifiers = garcon_base::errors::NamedError {
            name: "SyntheticNamedError".into(),
            message: "SYNTHETIC_PRIVATE_MESSAGE".into(),
            code: Some("SYNTHETIC_CODE".into()),
        };
        let metadata = transcript_failure_metadata(&safe_identifiers);
        assert_eq!(
            (metadata.name, metadata.code),
            ("SyntheticNamedError", Some("SYNTHETIC_CODE"))
        );
        let wrapped = OpaqueWrapper(safe_identifiers.into());
        let metadata = transcript_failure_metadata(&wrapped);
        assert_eq!((metadata.name, metadata.code), ("Error", None));
    }
}
