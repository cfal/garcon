use std::error::Error;

use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    chat_view::{ChatHistoryState, UnavailableChatHistoryResponse},
    error_codes::ErrorCode,
};
use garcon_ledger::{
    errors::{LedgerError, safe_fence_diagnostic, transcript_failure_metadata},
    view_reader::TranscriptHistoryReadError,
};
use http::StatusCode;
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::response, http_route_types::RouteResult, json_route::json_response,
    route_error::RouteError,
};

pub(super) enum HistoryResponseError {
    Read(TranscriptHistoryReadError),
    Render(Box<dyn Error>),
}

impl From<TranscriptHistoryReadError> for HistoryResponseError {
    fn from(error: TranscriptHistoryReadError) -> Self {
        Self::Read(error)
    }
}

pub(super) fn stale_transcript_view() -> RouteResult {
    RouteError::envelope(
        StatusCode::CONFLICT,
        ErrorCode::STALE_TRANSCRIPT_VIEW.as_str(),
        "Transcript view changed while paging",
        false,
    )
    .into_response()
}

pub(super) fn transcript_history_error(
    error: HistoryResponseError,
    chat_id: &str,
    signal: &CancellationToken,
) -> RouteResult {
    transcript_history_error_with_logger(error, chat_id, signal, &create_logger("routes:chats"))
}

pub(super) fn transcript_history_error_with_logger(
    error: HistoryResponseError,
    chat_id: &str,
    signal: &CancellationToken,
    logger: &dyn Logger,
) -> RouteResult {
    if signal.is_cancelled() {
        return Ok(response(StatusCode::from_u16(499)?, None));
    }
    route_failure(error, chat_id, logger)
}

fn route_failure(error: HistoryResponseError, chat_id: &str, logger: &dyn Logger) -> RouteResult {
    let unavailable = match &error {
        HistoryResponseError::Read(TranscriptHistoryReadError::Unavailable(error)) => Some(error),
        _ => None,
    };
    if let Some(unavailable) = unavailable
        && matches!(
            &unavailable.history_state,
            ChatHistoryState::Degraded { error_code, .. } if error_code == "LEDGER_FENCED"
        )
    {
        if let Some(cause) = unavailable.source() {
            logger.warn(&format!(
                "Transcript ledger read is fenced. {:?}",
                safe_fence_diagnostic(cause)
            ));
        } else {
            logger.warn("Transcript ledger read is fenced.");
        }
        return history_unavailable(chat_id, unavailable.history_state.clone());
    }
    let stale = matches!(
        &error,
        HistoryResponseError::Read(TranscriptHistoryReadError::Ledger(
            LedgerError::StaleView { .. }
        ))
    );
    let history = unavailable.map(|error| error.history_state.clone());
    let error: Box<dyn Error> = match error {
        HistoryResponseError::Read(error) => error.into(),
        HistoryResponseError::Render(error) => error,
    };
    let metadata = transcript_failure_metadata(error.as_ref());
    logger.error(&format!(
        "sessions: error reading messages for {chat_id}: class={} code={}",
        metadata.name,
        metadata.code.unwrap_or("UNKNOWN"),
    ));
    if stale {
        return stale_transcript_view();
    }
    if let Some(history) = history {
        return history_unavailable(chat_id, history);
    }
    RouteError::reported(error).into_response()
}

fn history_unavailable(chat_id: &str, history_state: ChatHistoryState) -> RouteResult {
    Ok(json_response(
        StatusCode::OK,
        &UnavailableChatHistoryResponse {
            history_state,
            chat_id: chat_id.to_owned(),
            messages: [],
        },
    )?)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};
    use garcon_interface::domain_error::DomainError;
    use serde_json::{Value, json};

    use super::*;
    use garcon_ledger::view_reader::TranscriptHistoryUnavailableError;

    #[derive(Default)]
    struct Logs(RefCell<Vec<(LogMethod, String)>>);

    impl Sink for Logs {
        fn write(&self, level: LogMethod, line: &str) {
            self.0.borrow_mut().push((level, line.to_owned()));
        }
    }

    #[test]
    fn logs_only_sanitized_fence_identifiers_and_never_the_underlying_cause_detail() {
        const CHAT: &str = "1000000000000001";
        const PRIVATE: &str = "/synthetic-private-path/ledger.sqlite";
        let cause = LedgerError::Fenced {
            chat_id: CHAT.into(),
            cause: DomainError::new_validation(format!("cannot open {PRIVATE}")).into(),
        };
        let error =
            TranscriptHistoryUnavailableError::new("LEDGER_FENCED", false, Some(cause.into()));
        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("routes:chats", LogLevel::Debug, &logs);
        let reply = route_failure(
            TranscriptHistoryReadError::Unavailable(Box::new(error)).into(),
            CHAT,
            &logger,
        )
        .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let body: Value = garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"chatId":CHAT,"messages":[],
            "historyState":{"kind":"degraded","errorCode":"LEDGER_FENCED","retryable":false}})
        );
        let records = logs.0.borrow();
        let [(level, line)] = records.as_slice() else {
            panic!("unexpected log events: {records:?}");
        };
        assert_eq!(*level, LogMethod::Warn);
        assert!(
            line.starts_with(
                "[routes:chats] Transcript ledger read is fenced. SafeFenceDiagnostic"
            )
        );
        assert!(line.contains(r#"cause_name: "ValidationDomainError""#));
        assert!(line.contains(r#"cause_code: "VALIDATION_FAILED""#));
        assert!(!line.contains(CHAT));
        assert!(!line.contains(PRIVATE));
    }

    #[test]
    fn tlv5_test_09_logs_only_typed_identifiers_for_a_generic_history_error() {
        const PRIVATE: &str = "synthetic-private-generic-history-error";
        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("routes:chats", LogLevel::Debug, &logs);
        let reply = route_failure(
            HistoryResponseError::Render(std::io::Error::other(PRIVATE).into()),
            "diagnostic-chat",
            &logger,
        )
        .unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: Value = garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap();
        assert_eq!(body["errorCode"], "INTERNAL_ERROR");
        assert!(!body.to_string().contains(PRIVATE));

        let typed = DomainError::new_validation(format!("cannot read {PRIVATE}"));
        route_failure(
            TranscriptHistoryReadError::Domain(typed).into(),
            "diagnostic-chat",
            &logger,
        )
        .unwrap();
        let records = logs.0.borrow();
        let [(generic_level, generic), (typed_level, typed)] = records.as_slice() else {
            panic!("unexpected log events: {records:?}");
        };
        assert_eq!(*generic_level, LogMethod::Error);
        assert_eq!(*typed_level, LogMethod::Error);
        assert_eq!(
            generic,
            "[routes:chats] sessions: error reading messages for diagnostic-chat: class=Error code=UNKNOWN"
        );
        assert_eq!(
            typed,
            "[routes:chats] sessions: error reading messages for diagnostic-chat: class=ValidationDomainError code=VALIDATION_FAILED"
        );
    }

    #[test]
    fn history_failure_replies_keep_their_original_bytes() {
        const CHAT: &str = "1000000000000001";
        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("routes:chats", LogLevel::Debug, &logs);
        let root = tempfile::tempdir().unwrap();
        let io = std::fs::read(root.path().join("missing")).unwrap_err();
        let cases: [(Box<dyn Error>, StatusCode, &str); 4] = [
            (
                Box::new(LedgerError::StaleView {
                    chat_id: CHAT.into(),
                    requested_view_id: "old".into(),
                    current_view_id: "new".into(),
                }),
                StatusCode::CONFLICT,
                r#"{"success":false,"error":"Transcript view changed while paging","errorCode":"STALE_TRANSCRIPT_VIEW","retryable":false}"#,
            ),
            (
                Box::new(TranscriptHistoryUnavailableError::new(
                    "LEDGER_FENCED",
                    false,
                    None,
                )),
                StatusCode::OK,
                r#"{"historyState":{"kind":"degraded","errorCode":"LEDGER_FENCED","retryable":false},"chatId":"1000000000000001","messages":[]}"#,
            ),
            (
                Box::new(DomainError::new_validation("synthetic history refusal")),
                StatusCode::BAD_REQUEST,
                r#"{"success":false,"error":"synthetic history refusal","errorCode":"VALIDATION_FAILED","retryable":false}"#,
            ),
            (
                Box::new(io),
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            ),
        ];
        for (error, status, expected) in cases {
            let reply = route_failure(
                TranscriptHistoryReadError::from_adoption(error).into(),
                CHAT,
                &logger,
            )
            .unwrap();
            assert_eq!(reply.status(), status);
            assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
        }
    }
}
