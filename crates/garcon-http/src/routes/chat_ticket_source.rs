use std::{error::Error, rc::Rc};

use garcon_chats::{chat_message_reader::TicketSourceReader, store::ChatRegistry};
use garcon_contract::{
    error_codes::ErrorCode, ticket_validation::ticket_source, tickets::TicketSource,
};
use garcon_interface::domain_error::DomainError;
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::response,
    http_route_types::{Route, RouteMetadata, RouteResult},
    json_route::json_response,
    route_error::RouteError,
};

pub fn create_chat_ticket_source_routes(
    registry: Rc<ChatRegistry>,
    reader: Rc<dyn TicketSourceReader>,
) -> RouteMap<Route> {
    ticket_source_routes(move |id| registry.has_chat(id), reader)
}

fn ticket_source_routes(
    has_chat: impl Fn(&str) -> bool + 'static,
    reader: Rc<dyn TicketSourceReader>,
) -> RouteMap<Route> {
    let has_chat = Rc::new(has_chat);
    let get = Route::new(
        RouteMetadata {
            no_store: true,
            ..Default::default()
        },
        move |request, url, _| {
            let has_chat = has_chat.clone();
            let reader = reader.clone();
            async move {
                let signal = request.body().cancellation();
                let result = resolve(&url, signal, &*has_chat, reader.as_ref()).await;
                let mut reply = if signal.is_cancelled() {
                    response(StatusCode::from_u16(499)?, None)
                } else {
                    match result {
                        Ok(reply) => reply,
                        Err(error) => route_failure(error).into_response()?,
                    }
                };
                reply
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                Ok(reply)
            }
        },
    )
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/ticket-source".into(),
        [(Method::GET, get)].into(),
    )])
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    RouteError::reported(error)
}

async fn resolve(
    url: &Url,
    signal: &CancellationToken,
    has_chat: impl Fn(&str) -> bool,
    reader: &dyn TicketSourceReader,
) -> RouteResult {
    let source = parse_source_query(url)?;
    if signal.is_cancelled() {
        return Ok(response(StatusCode::from_u16(499)?, None));
    }
    let not_found = || {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    };
    if !has_chat(&source.chat_id) {
        return Err(not_found().into());
    }
    let result = reader.resolve_ticket_source(&source, signal).await?;
    if signal.is_cancelled() {
        return Ok(response(StatusCode::from_u16(499)?, None));
    }
    if !has_chat(&source.chat_id) {
        return Err(not_found().into());
    }
    Ok(json_response(StatusCode::OK, &result)?)
}

fn parse_source_query(url: &Url) -> Result<TicketSource, DomainError> {
    let mut raw = Map::new();
    for (key, value) in url.query_pairs() {
        if raw.contains_key(key.as_ref()) {
            return Err(DomainError::new_validation("Duplicate source field"));
        }
        let value = if key == "ordinal"
            && !value.starts_with('0')
            && !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_digit())
        {
            value
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::Null, Value::Number)
        } else {
            Value::String(value.into_owned())
        };
        raw.insert(key.into_owned(), value);
    }
    ticket_source(&Value::Object(raw))
        .map_err(|error| DomainError::new_validation(error.to_string()))
}

#[cfg(test)]
mod tests {
    mod http_boundary;
    use std::cell::Cell;

    use garcon_contract::ticket_source_navigation::TicketSourceResolution;
    use garcon_interface::resources::ExecutorResult;

    use super::*;

    struct Reader<'a> {
        exists: &'a Cell<bool>,
        remove: bool,
        cancel: bool,
    }

    #[async_trait::async_trait(?Send)]
    impl TicketSourceReader for Reader<'_> {
        async fn resolve_ticket_source(
            &self,
            source: &TicketSource,
            signal: &CancellationToken,
        ) -> ExecutorResult<TicketSourceResolution> {
            assert_eq!(source.ordinal, 7);
            if self.cancel {
                signal.cancel();
            } else if self.remove {
                self.exists.set(false);
            }
            Ok(TicketSourceResolution::Found {
                target: TicketSource {
                    ordinal: 9,
                    ..source.clone()
                },
            })
        }
    }

    #[tokio::test]
    async fn reports_invalid_and_missing_sources_with_the_original_envelopes() {
        let valid = "http://fixture/api/v1/chats/ticket-source?chatId=1000000000000001&transcriptViewId=11111111-1111-4111-8111-111111111111&ordinal=7";
        let duplicate = Url::parse(&format!("{valid}&ordinal=8")).unwrap();
        let exists = Cell::new(false);
        let reader = Reader {
            exists: &exists,
            remove: false,
            cancel: false,
        };
        let missing = resolve(
            &Url::parse(valid).unwrap(),
            &CancellationToken::new(),
            |_| exists.get(),
            &reader,
        )
        .await
        .unwrap_err();
        for (error, status, expected) in [
            (
                parse_source_query(&duplicate).unwrap_err().into(),
                StatusCode::BAD_REQUEST,
                r#"{"success":false,"error":"Duplicate source field","errorCode":"VALIDATION_FAILED","retryable":false}"#,
            ),
            (
                missing,
                StatusCode::NOT_FOUND,
                r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
            ),
        ] {
            let reply = route_failure(error).into_response().unwrap();
            assert_eq!(reply.status(), status);
            assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
        }
    }

    #[test]
    fn reports_unexpected_ticket_source_failures_as_internal_errors() {
        let root = tempfile::tempdir().unwrap();
        let error = std::fs::read(root.path().join("missing")).unwrap_err();
        let reply = route_failure(error.into()).into_response().unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            reply.body().as_deref(),
            Some(
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#
                    .as_bytes()
            )
        );
    }

    #[tokio::test]
    async fn fences_a_reply_when_the_chat_disappears_or_the_request_is_cancelled() {
        let url = Url::parse("http://fixture/api/v1/chats/ticket-source?chatId=1000000000000001&transcriptViewId=11111111-1111-4111-8111-111111111111&ordinal=7").unwrap();
        let exists = Cell::new(true);
        let signal = CancellationToken::new();
        let live = Reader {
            exists: &exists,
            remove: false,
            cancel: false,
        };
        let found = resolve(&url, &signal, |_| exists.get(), &live)
            .await
            .unwrap();
        let body: Value = garcon_js::json::from_slice(found.body().as_ref().unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"kind":"found","target":{
                "chatId":"1000000000000001", "transcriptViewId":"11111111-1111-4111-8111-111111111111", "ordinal":9
            }})
        );
        let error = resolve(
            &url,
            &signal,
            |_| exists.get(),
            &Reader {
                remove: true,
                ..live
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::SESSION_NOT_FOUND
        );
        exists.set(true);
        let reply = resolve(
            &url,
            &signal,
            |_| exists.get(),
            &Reader {
                cancel: true,
                ..live
            },
        )
        .await
        .unwrap();
        assert_eq!(reply.status().as_u16(), 499);
        assert!(reply.body().is_none());
    }
}
