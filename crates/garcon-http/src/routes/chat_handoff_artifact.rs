use std::{error::Error, rc::Rc};

use garcon_chats::handoff_artifact::HandoffArtifactService;
use garcon_contract::{
    chat_handoff_artifact_contracts::ChatHandoffArtifactRequest,
    chat_id::ChatId,
    handoff_sizing::{HANDOFF_CONTEXT_WINDOW_MAX_TOKENS, HANDOFF_CONTEXT_WINDOW_MIN_TOKENS},
};
use garcon_interface::domain_error::DomainError;
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap, http_route::response, http_route_types::Route,
    route_error::RouteError,
};

use super::executor_target::QuerySource;

pub const CHAT_HANDOFF_ARTIFACT_PATH: &str = "/api/v1/chats/handoff-artifact";

pub fn create_chat_handoff_artifact_routes(
    service: &Rc<HandoffArtifactService>,
) -> RouteMap<Route> {
    let service = Rc::clone(service);
    artifact_routes(async move |query, signal| service.create(query, signal).await)
}

fn artifact_routes(
    create: impl AsyncFn(
        ChatHandoffArtifactRequest,
        &CancellationToken,
    ) -> Result<Vec<u8>, Box<dyn Error>>
    + 'static,
) -> RouteMap<Route> {
    let create = Rc::new(create);
    let get = Route::shared(Default::default(), move |request, _| {
        let create = Rc::clone(&create);
        async move {
            let result = async {
                let query = artifact_query(&request)?;
                create(query, request.cancellation()).await
            }
            .await;
            let mut reply = match result {
                Ok(body) => {
                    let mut reply = response(StatusCode::OK, Some(body.into()));
                    reply.headers_mut().insert(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/json;charset=utf-8"),
                    );
                    reply
                }
                Err(error) => RouteError::reported(error).into_response()?,
            };
            reply
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(reply)
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        CHAT_HANDOFF_ARTIFACT_PATH.into(),
        [(Method::GET, get)].into(),
    )])
}

fn artifact_query(query: &impl QuerySource) -> Result<ChatHandoffArtifactRequest, DomainError> {
    let required_parameter = |name: &str| {
        let mut values = query
            .query_pairs()
            .filter_map(|(key, value)| (key == name).then_some(value));
        values
            .next()
            .filter(|value| !value.is_empty())
            .filter(|_| values.next().is_none())
            .ok_or_else(|| {
                DomainError::new_validation(format!(
                    "{name} query parameter is required exactly once"
                ))
            })
    };
    let id = required_parameter("chatId")?;
    let chat_id =
        ChatId::parse_str(&id).map_err(|error| DomainError::new_validation(error.to_string()))?;
    let tokens = required_parameter("contextWindowTokens")?;
    if !tokens.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DomainError::new_validation(
            "contextWindowTokens must be a base-10 integer",
        ));
    }
    let context_window_tokens = tokens.parse::<u32>().ok().filter(|tokens|
        (HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS).contains(tokens)
    ).ok_or_else(|| DomainError::new_validation(format!(
        "contextWindowTokens must be between {HANDOFF_CONTEXT_WINDOW_MIN_TOKENS} and {HANDOFF_CONTEXT_WINDOW_MAX_TOKENS}"
    )))?;
    Ok(ChatHandoffArtifactRequest {
        chat_id,
        context_window_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        http_route::{invoke_raw_route, invoke_shared_route},
        http_route_types::{ForwardedDispatch, HttpRouteContext, RouteBody},
        listener::{RequestBody, panic_child},
        route_request::ForwardedCall,
    };
    use garcon_contract::error_codes::ErrorCode;
    use http::HeaderMap;
    use serde_json::{Value, json};
    use url::Url;

    const CHAT: &str = "1787505989127000";

    async fn reply(routes: &RouteMap<Route>, query: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let url = Url::parse(&format!(
            "http://localhost{CHAT_HANDOFF_ARTIFACT_PATH}{query}"
        ))
        .unwrap();
        let request = http::Request::get(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes[CHAT_HANDOFF_ARTIFACT_PATH][&Method::GET],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), reply.headers().clone(), body.to_vec())
    }

    async fn get(routes: &RouteMap<Route>, query: &str) -> (StatusCode, Value) {
        let (status, headers, body) = reply(routes, query).await;
        assert_eq!(headers[CACHE_CONTROL], "no-store");
        (status, garcon_js::json::from_slice(&body).unwrap())
    }

    async fn get_forwarded(
        routes: &RouteMap<Route>,
        query: &str,
        signal: CancellationToken,
    ) -> (StatusCode, Value) {
        let url = Url::parse(&format!(
            "http://localhost{CHAT_HANDOFF_ARTIFACT_PATH}{query}"
        ))
        .unwrap();
        let call = ForwardedCall {
            path: CHAT_HANDOFF_ARTIFACT_PATH.into(),
            query: url
                .query_pairs()
                .map(|(key, value)| [key.into_owned(), value.into_owned()])
                .collect(),
            body: garcon_js::json::Opaque::from_value(Value::Null),
            signal,
        };
        let ForwardedDispatch::Shared(reply) = routes[CHAT_HANDOFF_ARTIFACT_PATH][&Method::GET]
            .handle_forwarded(
                call,
                HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
            )
        else {
            panic!("the handoff artifact route must be a shared route");
        };
        let reply = invoke_shared_route(reply).await.unwrap();
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        let body = reply.body().as_deref().expect("expected JSON");
        (reply.status(), garcon_js::json::from_slice(body).unwrap())
    }

    #[tokio::test]
    async fn forwarded_artifacts_read_the_same_query_and_signal_as_http_artifacts() {
        let routes = artifact_routes(async |request, signal| {
            Ok(serde_json::to_vec(&json!({
                "chatId": request.chat_id.as_str(),
                "contextWindowTokens": request.context_window_tokens,
                "cancelled": signal.is_cancelled(),
            }))
            .unwrap())
        });
        let valid = format!("?chatId={CHAT}&contextWindowTokens=131072");
        for (query, status) in [
            (valid.clone(), StatusCode::OK),
            (
                format!("?contextWindowTokens=131072&chatId={CHAT}"),
                StatusCode::OK,
            ),
            (format!("?chatId={CHAT}"), StatusCode::BAD_REQUEST),
            (
                format!("?chatId={CHAT}&chatId={CHAT}&contextWindowTokens=131072"),
                StatusCode::BAD_REQUEST,
            ),
            (
                format!("?chatId={CHAT}&contextWindowTokens=1e5"),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let http = get(&routes, &query).await;
            assert_eq!(http.0, status, "{query} {}", http.1);
            assert_eq!(
                get_forwarded(&routes, &query, CancellationToken::new()).await,
                http,
                "{query}"
            );
        }
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let (status, body) = get_forwarded(&routes, &valid, cancelled).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["cancelled"], true);
    }

    #[tokio::test]
    async fn returns_one_authenticated_non_cacheable_read_only_artifact() {
        let calls = Rc::new(std::cell::Cell::new(0));
        let dispatched = calls.clone();
        let payload = json!({
            "success":true,"chatId":CHAT,"transcriptViewId":"view-1","lastOrdinal":0,
            "generatedAt":"2026-08-26T00:00:00.000Z","contextWindowTokens":131072,
            "usableTokenBudget":98304,"estimatedTokens":10,"fold":"handoff-v1","gapUnit":"eligible-entry",
            "sourceEntryCount":0,"eligibleEntryCount":0,"excludedEntryCounts":[],"includedEntryCount":0,
            "budgetOmittedEntryCount":0,"abridgedEntryCount":0,"gapCount":0,"projectionTruncated":false,
            "documentCodeUnits":20,"document":"<handoff-artifact/>\n",
        });
        let bytes = serde_json::to_vec(&payload).unwrap();
        let routes = artifact_routes(async move |request, signal| {
            assert_eq!(request.chat_id.as_str(), CHAT);
            assert_eq!(request.context_window_tokens, 131072);
            assert!(!signal.is_cancelled());
            dispatched.set(dispatched.get() + 1);
            Ok(bytes.clone())
        });
        assert!(
            !routes[CHAT_HANDOFF_ARTIFACT_PATH][&Method::GET]
                .metadata
                .no_auth
        );
        assert_eq!(routes[CHAT_HANDOFF_ARTIFACT_PATH].len(), 1);
        assert_eq!(
            get(
                &routes,
                &format!("?chatId={CHAT}&contextWindowTokens=131072")
            )
            .await,
            (StatusCode::OK, payload)
        );
        assert_eq!(calls.get(), 1);
    }

    #[tokio::test]
    async fn rejects_malformed_parameters_before_invoking_the_service() {
        let routes = artifact_routes(async |_, _| panic!("invalid input reached renderer"));
        for query in [
            String::new(),
            "?chatId=bad&contextWindowTokens=500000".into(),
            format!("?chatId={CHAT}&chatId={CHAT}&contextWindowTokens=500000"),
            format!("?chatId={CHAT}"),
            format!("?chatId={CHAT}&contextWindowTokens=500000&contextWindowTokens=200000"),
        ]
        .into_iter()
        .chain(
            ["", "1.5", "1e5", "200k", "1023", "10000001"]
                .map(|tokens| format!("?chatId={CHAT}&contextWindowTokens={tokens}")),
        ) {
            let (status, body) = get(&routes, &query).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["success"], false);
            assert_eq!(body["retryable"], false);
        }
    }

    #[tokio::test]
    async fn preserves_typed_service_failures_with_no_store_caching() {
        for (status, code, message, retryable) in [
            (
                404,
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                false,
            ),
            (
                409,
                ErrorCode::SOURCE_REVISION_CHANGED,
                "View changed",
                true,
            ),
        ] {
            let routes = artifact_routes(async move |_, _| {
                Err(DomainError::new(code, message, status, retryable).into())
            });
            let (actual, body) = get(
                &routes,
                &format!("?chatId={CHAT}&contextWindowTokens=500000"),
            )
            .await;
            assert_eq!(actual.as_u16(), status);
            assert_eq!(
                body,
                json!({"success":false,"error":message,"errorCode":code.as_str(),"retryable":retryable})
            );
        }
    }

    #[test]
    fn checks_chat_id_before_the_context_window_and_requires_a_single_decimal_integer() {
        let query = |params: &str| {
            artifact_query(
                &Url::parse(&format!(
                    "http://localhost{CHAT_HANDOFF_ARTIFACT_PATH}?{params}"
                ))
                .unwrap(),
            )
        };
        assert_eq!(
            query("chatId=1000000000000001&contextWindowTokens=000001024")
                .unwrap()
                .context_window_tokens,
            1024
        );
        for (params, expected) in [
            (
                "chatId=invalid",
                "Chat ID must be a valid 16-digit Unix-microsecond timestamp",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=1024&contextWindowTokens=2048",
                "contextWindowTokens query parameter is required exactly once",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=1e5",
                "contextWindowTokens must be a base-10 integer",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=999999999999999999999",
                "contextWindowTokens must be between 1024 and 10000000",
            ),
        ] {
            assert_eq!(query(params).unwrap_err().message, expected);
        }
    }

    const UNEXPECTED: &str = "synthetic artifact renderer failure";

    struct ArtifactFailure {
        query: &'static str,
        failure: fn() -> Box<dyn Error>,
        status: StatusCode,
        body: &'static str,
    }

    fn artifact_failures() -> [ArtifactFailure; 4] {
        [
            ArtifactFailure {
                query: "?contextWindowTokens=500000",
                failure: || panic!("invalid input reached renderer"),
                status: StatusCode::BAD_REQUEST,
                body: r#"{"success":false,"error":"chatId query parameter is required exactly once","errorCode":"VALIDATION_FAILED","retryable":false}"#,
            },
            ArtifactFailure {
                query: "?chatId=1787505989127000&contextWindowTokens=500000",
                failure: || {
                    DomainError::new(
                        ErrorCode::SESSION_NOT_FOUND,
                        "Session not found",
                        404,
                        false,
                    )
                    .into()
                },
                status: StatusCode::NOT_FOUND,
                body: r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
            },
            ArtifactFailure {
                query: "?chatId=1787505989127000&contextWindowTokens=500000",
                failure: || {
                    DomainError::new(
                        ErrorCode::SOURCE_REVISION_CHANGED,
                        "View changed",
                        409,
                        true,
                    )
                    .into()
                },
                status: StatusCode::CONFLICT,
                body: r#"{"success":false,"error":"View changed","errorCode":"SOURCE_REVISION_CHANGED","retryable":true}"#,
            },
            ArtifactFailure {
                query: "?chatId=1787505989127000&contextWindowTokens=500000",
                failure: || std::io::Error::other(UNEXPECTED).into(),
                status: StatusCode::INTERNAL_SERVER_ERROR,
                body: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            },
        ]
    }

    async fn artifact_failure_reply(case: &ArtifactFailure) -> (StatusCode, HeaderMap, String) {
        let failure = case.failure;
        let routes = artifact_routes(async move |_, _| Err(failure()));
        let (status, headers, body) = reply(&routes, case.query).await;
        (status, headers, String::from_utf8(body).unwrap())
    }

    #[tokio::test]
    async fn artifact_failures_keep_their_reply_bytes_status_and_headers() {
        for case in artifact_failures() {
            let (status, headers, body) = artifact_failure_reply(&case).await;
            assert_eq!(status, case.status, "{body}");
            assert_eq!(headers.len(), 2, "{headers:?}");
            assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
            assert_eq!(headers[CACHE_CONTROL], "no-store");
            assert_eq!(body, case.body);
        }
    }

    #[test]
    fn artifact_failures_report_only_the_unexpected_one() {
        if let Some(stderr) = panic_child::stderr_of(
            "routes::chat_handoff_artifact::tests::artifact_failures_report_only_the_unexpected_one",
        ) {
            let unexpected = format!("[http:error] Unhandled route error: {UNEXPECTED}");
            assert_eq!(stderr.matches(&unexpected).count(), 1, "{stderr}");
            assert_eq!(
                stderr.matches("Unhandled route error").count(),
                1,
                "{stderr}"
            );
            return;
        }
        panic_child::run_local(async {
            for case in artifact_failures() {
                artifact_failure_reply(&case).await;
            }
        });
    }
}
