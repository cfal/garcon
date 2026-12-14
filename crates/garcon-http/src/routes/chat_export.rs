use std::rc::Rc;

use garcon_chats::transcript_export::{TranscriptExportRequest, TranscriptExportService};
use garcon_contract::{
    chat_export_contracts::{
        TranscriptExportFormat, canonical_transcript_export_categories,
        is_transcript_export_category, is_transcript_export_format,
    },
    chat_id::ChatId,
};
use garcon_interface::domain_error::DomainError;
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap, http_route::response, http_route_types::Route,
    route_error::RouteError,
};

use super::executor_target::QuerySource;

pub const CHAT_EXPORT_PATH: &str = "/api/v1/chats/export";

pub fn create_chat_export_routes(service: &Rc<TranscriptExportService>) -> RouteMap<Route> {
    let service = Rc::clone(service);
    let get = export_route(async move |query, signal| service.export(query, signal).await);
    RouteMap::from([(CHAT_EXPORT_PATH.into(), [(Method::GET, get)].into())])
}

fn export_route(
    export: impl AsyncFn(
        TranscriptExportRequest,
        &CancellationToken,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>>
    + 'static,
) -> Route {
    let export = Rc::new(export);
    Route::shared(Default::default(), move |request, _| {
        let export = Rc::clone(&export);
        async move {
            let result = async {
                let query = export_query(&request)?;
                export(query, request.cancellation()).await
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
    .workspace_mutation()
}

fn export_query(query: &impl QuerySource) -> Result<TranscriptExportRequest, DomainError> {
    let mut ids = query
        .query_pairs()
        .filter_map(|(key, value)| (key == "chatId").then_some(value));
    let raw_id = ids
        .next()
        .filter(|id| !id.is_empty())
        .filter(|_| ids.next().is_none())
        .ok_or_else(|| {
            DomainError::new_validation("chatId query parameter is required exactly once")
        })?;
    let mut formats = query
        .query_pairs()
        .filter_map(|(key, value)| (key == "format").then_some(value));
    let raw_format = formats.next();
    if formats.next().is_some() {
        return Err(DomainError::new_validation(
            "format query parameter must be provided at most once",
        ));
    }
    let format = raw_format
        .map(|value| {
            is_transcript_export_format(&Value::String(value.into_owned()))
                .ok_or_else(|| DomainError::new_validation("format must be markdown or xml"))
        })
        .transpose()?
        .unwrap_or(TranscriptExportFormat::Markdown);
    let exclusions = query.query_pairs().filter_map(|(key, value)| (key == "exclude").then_some(value)).map(|value| {
        is_transcript_export_category(&Value::String(value.into_owned())).ok_or_else(|| DomainError::new_validation("exclude must be one of: tool-calls, tool-results, reasoning, permissions, diagnostics, handoffs"))
    }).collect::<Result<Vec<_>, _>>()?;
    let chat_id =
        ChatId::parse_str(&raw_id).map_err(|e| DomainError::new_validation(e.to_string()))?;
    Ok(TranscriptExportRequest {
        chat_id,
        format,
        exclusions: canonical_transcript_export_categories(exclusions),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        chat_export_contracts::TranscriptExportCategory, error_codes::ErrorCode,
    };
    use http::Request;
    use serde_json::json;
    use url::Url;

    use crate::{
        http_route::{invoke_raw_route, invoke_shared_route},
        http_route_types::{ForwardedDispatch, HttpRouteContext, RouteBody},
        listener::{RequestBody, panic_child},
        route_request::ForwardedCall,
    };

    const CHAT: &str = "1787505989127000";
    const UNEXPECTED: &str = "synthetic export failure";

    async fn get_raw(
        route: &Route,
        query: &str,
        signal: CancellationToken,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let url = Url::parse(&format!("http://localhost{CHAT_EXPORT_PATH}?{query}")).unwrap();
        let request = Request::builder()
            .uri(url.as_str())
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                signal,
            ))
            .unwrap();
        let reply = invoke_raw_route(
            route,
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), reply.headers().clone(), bytes.to_vec())
    }

    async fn get(
        route: &Route,
        query: &str,
        signal: CancellationToken,
    ) -> (StatusCode, http::HeaderMap, Value) {
        let (status, headers, bytes) = get_raw(route, query, signal).await;
        (
            status,
            headers,
            garcon_js::json::from_slice(&bytes).unwrap(),
        )
    }

    async fn get_forwarded(
        route: &Route,
        query: &str,
        signal: CancellationToken,
    ) -> (StatusCode, Value) {
        let url = Url::parse(&format!("http://localhost{CHAT_EXPORT_PATH}?{query}")).unwrap();
        let call = ForwardedCall {
            path: CHAT_EXPORT_PATH.into(),
            query: url
                .query_pairs()
                .map(|(key, value)| [key.into_owned(), value.into_owned()])
                .collect(),
            body: garcon_js::json::Opaque::from_value(Value::Null),
            signal,
        };
        let ForwardedDispatch::Shared(reply) = route.handle_forwarded(
            call,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        ) else {
            panic!("the export route must be a shared route");
        };
        let reply = invoke_shared_route(reply).await.unwrap();
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        let body = reply.body().as_deref().expect("expected JSON");
        (reply.status(), garcon_js::json::from_slice(body).unwrap())
    }

    fn exported(request: TranscriptExportRequest) -> Vec<u8> {
        serde_json::to_vec(&json!({"success":true,"chatId":request.chat_id,"format":request.format,
            "transcriptViewId":"view-1","lastOrdinal":0,"entryCount":0,"totalEntryCount":0,
            "generatedAt":"2026-08-23T00:00:00.000Z","exclusions":request.exclusions,"omitted":[],"document":"# Empty\n"
        })).unwrap()
    }

    #[tokio::test]
    async fn returns_a_non_cacheable_authenticated_export_with_canonical_exclusions() {
        let signal = CancellationToken::new();
        let route = export_route({
            let signal = signal.clone();
            async move |request: TranscriptExportRequest, forwarded: &CancellationToken| {
                assert_eq!(request.chat_id.to_string(), CHAT);
                assert_eq!(request.format, TranscriptExportFormat::Xml);
                assert_eq!(
                    request.exclusions,
                    [
                        TranscriptExportCategory::ToolCalls,
                        TranscriptExportCategory::Handoffs
                    ]
                );
                assert!(!forwarded.is_cancelled());
                signal.cancel();
                assert!(forwarded.is_cancelled());
                Ok(exported(request))
            }
        });
        assert!(!route.metadata.no_auth);
        let (status, headers, body) = get(
            &route,
            &format!(
                "chatId={CHAT}&format=xml&exclude=handoffs&exclude=tool-calls&exclude=tool-calls"
            ),
            signal,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[CACHE_CONTROL], "no-store");
        assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
        assert_eq!(body["success"], true);
        assert_eq!(body["format"], "xml");
        assert_eq!(body["exclusions"], json!(["tool-calls", "handoffs"]));
    }

    #[tokio::test]
    async fn forwarded_exports_read_the_same_query_and_signal_as_http_exports() {
        let route = export_route(
            async |request: TranscriptExportRequest, signal: &CancellationToken| {
                Ok(serde_json::to_vec(&json!({
                    "chatId": request.chat_id,
                    "format": request.format,
                    "exclusions": request.exclusions,
                    "cancelled": signal.is_cancelled(),
                }))
                .unwrap())
            },
        );
        for (query, cancelled, status) in [
            (format!("chatId={CHAT}"), false, StatusCode::OK),
            (
                format!("chatId={CHAT}&format=xml&exclude=handoffs&exclude=tool-calls"),
                false,
                StatusCode::OK,
            ),
            (format!("chatId={CHAT}"), true, StatusCode::OK),
            (
                format!("chatId={CHAT}&chatId={CHAT}"),
                false,
                StatusCode::BAD_REQUEST,
            ),
            (
                format!("chatId={CHAT}&format=xml&format=markdown"),
                false,
                StatusCode::BAD_REQUEST,
            ),
            (
                format!("chatId={CHAT}&exclude="),
                false,
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let signal = || {
                let signal = CancellationToken::new();
                if cancelled {
                    signal.cancel();
                }
                signal
            };
            let (actual, _, body) = get(&route, &query, signal()).await;
            assert_eq!(actual, status, "{query} {body}");
            if actual == StatusCode::OK {
                assert_eq!(body["cancelled"], cancelled, "{query}");
            }
            assert_eq!(
                get_forwarded(&route, &query, signal()).await,
                (actual, body),
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn defaults_to_markdown_with_no_exclusions() {
        let route = export_route(async |request: TranscriptExportRequest, _| {
            assert_eq!(request.chat_id.to_string(), CHAT);
            assert_eq!(request.format, TranscriptExportFormat::Markdown);
            assert!(request.exclusions.is_empty());
            Ok(exported(request))
        });
        let (status, _, body) =
            get(&route, &format!("chatId={CHAT}"), CancellationToken::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["format"], "markdown");
    }

    #[tokio::test]
    async fn rejects_malformed_query_parameters_before_invoking_the_service() {
        let route = export_route(async |_, _| panic!("invalid query must not reach export"));
        for query in [
            String::new(),
            "chatId=bad".into(),
            format!("chatId={CHAT}&chatId={CHAT}"),
        ]
        .into_iter()
        .chain(
            [
                "format=json",
                "format=xml&format=markdown",
                "exclude=tools",
                "exclude=tool-calls,tool-results",
                "exclude=",
            ]
            .map(|suffix| format!("chatId={CHAT}&{suffix}")),
        ) {
            let (status, headers, body) = get(&route, &query, CancellationToken::new()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(headers[CACHE_CONTROL], "no-store");
            assert_eq!(body["success"], false);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["retryable"], false);
        }
    }

    #[tokio::test]
    async fn preserves_typed_service_failures_for_missing_raced_and_unavailable_transcripts() {
        for (code, message, status, retryable) in [
            (
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            ),
            (
                ErrorCode::SOURCE_REVISION_CHANGED,
                "View changed",
                409,
                true,
            ),
            (
                ErrorCode::TRANSCRIPT_UNAVAILABLE,
                "Transcript unavailable",
                422,
                false,
            ),
        ] {
            let route = export_route(async move |_, _| {
                Err(DomainError::new(code, message, status, retryable).into())
            });
            let (actual, headers, body) =
                get(&route, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(actual.as_u16(), status);
            assert_eq!(headers[CACHE_CONTROL], "no-store");
            assert_eq!(
                body,
                json!({"success":false,"errorCode":code.as_str(),"error":message,"retryable":retryable})
            );
        }
    }

    #[tokio::test]
    async fn export_failures_keep_their_reply_bytes_status_and_headers() {
        let cases = [
            (
                String::new(),
                None,
                StatusCode::BAD_REQUEST,
                r#"{"success":false,"error":"chatId query parameter is required exactly once","errorCode":"VALIDATION_FAILED","retryable":false}"#,
            ),
            (
                format!("chatId={CHAT}"),
                Some(ErrorCode::SESSION_NOT_FOUND),
                StatusCode::NOT_FOUND,
                r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
            ),
            (
                format!("chatId={CHAT}"),
                None,
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
            ),
        ];
        for (query, domain, status, body) in cases {
            let route = export_route(async move |_, _| match domain {
                Some(code) => Err(DomainError::new(code, "Session not found", 404, false).into()),
                None => Err(UNEXPECTED.into()),
            });
            let (actual, headers, bytes) = get_raw(&route, &query, CancellationToken::new()).await;
            assert_eq!(actual, status, "{query}");
            assert_eq!(headers.len(), 2, "{headers:?}");
            assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
            assert_eq!(headers[CACHE_CONTROL], "no-store");
            assert_eq!(String::from_utf8(bytes).unwrap(), body);
        }
    }

    #[test]
    fn export_reports_an_unexpected_failure_once() {
        if let Some(stderr) = panic_child::stderr_of(
            "routes::chat_export::tests::export_reports_an_unexpected_failure_once",
        ) {
            let expected = format!("[http:error] Unhandled route error: {UNEXPECTED}");
            assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
            assert_eq!(
                stderr.matches("Unhandled route error").count(),
                1,
                "{stderr}"
            );
            return;
        }
        panic_child::run_local(async {
            let route = export_route(async |_, _| Err(UNEXPECTED.into()));
            let (status, _, _) =
                get_raw(&route, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        });
    }

    fn query(query: &str) -> Result<TranscriptExportRequest, DomainError> {
        export_query(&Url::parse(&format!("http://localhost{CHAT_EXPORT_PATH}?{query}")).unwrap())
    }

    #[test]
    fn validates_query_fields_in_original_order_and_canonicalizes_exclusions() {
        let request =
            query("chatId=1795856400000000&exclude=handoffs&exclude=reasoning&exclude=handoffs")
                .unwrap();
        assert_eq!(request.format, TranscriptExportFormat::Markdown);
        assert_eq!(
            request.exclusions,
            [
                TranscriptExportCategory::Reasoning,
                TranscriptExportCategory::Handoffs
            ]
        );
        for (raw, message) in [
            (
                "chatId=&format=bad",
                "chatId query parameter is required exactly once",
            ),
            (
                "chatId=bad&format=xml&format=",
                "format query parameter must be provided at most once",
            ),
            (
                "chatId=bad&format=&exclude=bad",
                "format must be markdown or xml",
            ),
            (
                "chatId=bad&exclude=BAD",
                "exclude must be one of: tool-calls, tool-results, reasoning, permissions, diagnostics, handoffs",
            ),
            (
                "chatId=bad",
                "Chat ID must be a valid 16-digit Unix-microsecond timestamp",
            ),
        ] {
            assert_eq!(query(raw).err().unwrap().message, message);
        }
    }
}
