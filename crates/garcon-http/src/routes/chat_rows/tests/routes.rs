use std::cell::Cell;

use garcon_contract::chat_row_contracts::{
    AddChatRowStatus, CHAT_ROW_CONTENT_MAX_BYTES, ChatRowCommandType,
};
use http::Request;
use serde_json::json;
use url::Url;

use crate::{
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

use super::*;

const PATH: &str = "/api/v1/chats/rows";
const CHAT: &str = "1787000000000000";

async fn call(routes: &RouteMap<Route>, method: Method, query: &str, input: Value) -> (u16, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&input).unwrap().into()),
            CancellationToken::new(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&method],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (
        reply.status().as_u16(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

async fn call_forwarded(
    routes: &RouteMap<Route>,
    query: &str,
    signal: CancellationToken,
) -> (u16, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}{query}")).unwrap();
    let call = ForwardedCall {
        path: PATH.into(),
        query: url
            .query_pairs()
            .map(|(key, value)| [key.into_owned(), value.into_owned()])
            .collect(),
        body: garcon_js::json::Opaque::from_value(Value::Null),
        signal,
    };
    let Some(reply) = routes[PATH][&Method::GET].handle_forwarded(
        call,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    ) else {
        panic!("the rows read must be a shared route");
    };
    let reply = invoke_shared_route(reply).await.unwrap();
    assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
    let body = reply.body().as_deref().expect("expected JSON");
    (
        reply.status().as_u16(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

type RowReply = (u16, Option<HeaderValue>, Value);

async fn post_synthetic(
    routes: &RouteMap<Route>,
    body: &garcon_js::json::Opaque,
    signal: CancellationToken,
) -> RowReply {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        garcon_js::json::to_vec(body).unwrap()
    };
    let request = Request::builder()
        .method(Method::POST)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(bytes.into()),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (
        reply.status().as_u16(),
        reply.headers().get(CACHE_CONTROL).cloned(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

async fn post_forwarded(
    routes: &RouteMap<Route>,
    body: garcon_js::json::Opaque,
    signal: CancellationToken,
) -> RowReply {
    let call = ForwardedCall {
        path: PATH.into(),
        query: Vec::new(),
        body,
        signal,
    };
    let Some(reply) = routes[PATH][&Method::POST].handle_forwarded(
        call,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    ) else {
        panic!("the row append must be a shared route");
    };
    let reply = invoke_shared_route(reply).await.unwrap();
    let body = reply.body().as_deref().expect("expected JSON");
    (
        reply.status().as_u16(),
        reply.headers().get(CACHE_CONTROL).cloned(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

fn change(content: &str) -> Value {
    json!({"clientRequestId":"request-1","clientMessageId":"message-1","chatId":CHAT,"transcriptViewId":"view-1",
        "presentation":{"style":"info"},"format":"markdown","disclosure":"collapsed","title":"  Consultation status  ","content":content})
}

#[test]
fn chat_row_failures_keep_their_original_envelopes_and_no_store() {
    let root = tempfile::tempdir().unwrap();
    let io = std::fs::read(root.path().join("missing")).unwrap_err();
    let cases: [(Box<dyn Error>, StatusCode, &str); 3] = [
        (
            parse_chat_row_body("{}").unwrap_err(),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"presentation is invalid","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
        (
            Box::new(DomainError::new_ownership_transfer_pending()),
            StatusCode::CONFLICT,
            r#"{"success":false,"error":"This chat is completing an agent handoff. Try again shortly.","errorCode":"OWNERSHIP_TRANSFER_PENDING","retryable":true}"#,
        ),
        (
            Box::new(io),
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        ),
    ];
    for (error, status, expected) in cases {
        let reply = no_store(Err(error)).unwrap();
        assert_eq!(reply.status(), status);
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
    }
}

#[tokio::test]
async fn returns_a_non_cacheable_lazy_target_without_using_a_history_reader() {
    let routes = chat_row_routes(
        async |id, signal| {
            assert_eq!(id, CHAT);
            assert!(!signal.is_cancelled());
            Ok(ChatRowTargetResponse {
                success: true,
                chat_id: id.to_owned(),
                transcript_view_id: "view-1".into(),
            })
        },
        async |_, _, _| panic!("a target read must not append"),
    );
    assert_eq!(
        call(
            &routes,
            Method::GET,
            &format!("?chatId={CHAT}"),
            Value::Null
        )
        .await,
        (
            200,
            json!({"success":true,"chatId":CHAT,"transcriptViewId":"view-1"})
        )
    );
}

#[tokio::test]
async fn validates_target_chat_ids_and_mutation_bodies_at_the_route_boundary() {
    let routes = chat_row_routes(
        async |_, _| panic!("invalid chat dispatched"),
        async |_, _, _| panic!("invalid mutation dispatched"),
    );
    for (method, query, input) in [
        (Method::GET, "", Value::Null),
        (Method::GET, "?chatId=bad", Value::Null),
        (
            Method::POST,
            "",
            json!({"type":"alert","content":"not supported"}),
        ),
        (
            Method::POST,
            "",
            change(&"\u{00e9}".repeat(CHAT_ROW_CONTENT_MAX_BYTES / 2 + 1)),
        ),
    ] {
        let (status, body) = call(&routes, method, query, input).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        assert_eq!(body["retryable"], false);
    }
}

#[tokio::test]
async fn passes_the_exact_typed_mutation_to_the_service_and_returns_its_durable_result() {
    let input = change("  exact content\n");
    let mut expected = input.clone();
    expected["title"] = json!("Consultation status");
    let calls = Rc::new(Cell::new(0));
    let dispatches = calls.clone();
    let routes = chat_row_routes(
        async |_, _| panic!("append must not call route target"),
        async move |input, signal, authority| {
            dispatches.set(dispatches.get() + 1);
            assert_eq!(serde_json::to_value(&input).unwrap(), expected);
            assert!(!signal.is_cancelled());
            assert!(authority.is_none());
            Ok(AddChatRowResponse {
                success: true,
                command_type: ChatRowCommandType::ChatRowAdd,
                client_request_id: input.client_request_id,
                client_message_id: input.client_message_id,
                chat_id: input.chat_id.to_string(),
                transcript_view_id: input.transcript_view_id,
                ordinal: 4,
                presentation: input.presentation,
                format: input.format,
                disclosure: input.disclosure,
                status: AddChatRowStatus::Appended,
                timestamp: "2026-08-18T00:00:00.000Z".into(),
            })
        },
    );
    assert_eq!(
        call(&routes, Method::POST, "", input).await,
        (
            200,
            json!({"success":true,"commandType":"chat-row-add",
        "clientRequestId":"request-1","clientMessageId":"message-1","chatId":CHAT,"transcriptViewId":"view-1","ordinal":4,
        "presentation":{"style":"info"},"format":"markdown","disclosure":"collapsed","status":"appended","timestamp":"2026-08-18T00:00:00.000Z"})
        )
    );
    assert_eq!(calls.get(), 1);
}

#[tokio::test]
async fn forwarded_target_reads_answer_like_http_target_reads() {
    let routes = chat_row_routes(
        async |id, signal| {
            let view = if signal.is_cancelled() {
                "cancelled"
            } else {
                "view-1"
            };
            Ok(ChatRowTargetResponse {
                success: true,
                chat_id: id.to_owned(),
                transcript_view_id: view.into(),
            })
        },
        async |_, _, _| panic!("a target read must not append"),
    );
    for query in [
        format!("?chatId={CHAT}"),
        format!("?chatId={CHAT}&chatId=bad"),
        String::new(),
        "?chatId=bad".to_owned(),
    ] {
        let http = call(&routes, Method::GET, &query, Value::Null).await;
        assert_eq!(
            call_forwarded(&routes, &query, CancellationToken::new()).await,
            http,
            "{query}"
        );
    }
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        call_forwarded(&routes, &format!("?chatId={CHAT}"), cancelled).await,
        (
            200,
            json!({"success":true,"chatId":CHAT,"transcriptViewId":"cancelled"})
        )
    );
}

#[tokio::test]
async fn forwarded_row_appends_answer_like_the_synthetic_requests_they_replace() {
    let routes = chat_row_routes(
        async |_, _| panic!("append must not call route target"),
        async |input, signal, _| {
            Ok(AddChatRowResponse {
                success: true,
                command_type: ChatRowCommandType::ChatRowAdd,
                client_request_id: input.client_request_id,
                client_message_id: input.client_message_id,
                chat_id: input.chat_id.to_string(),
                transcript_view_id: if signal.is_cancelled() {
                    "cancelled".into()
                } else {
                    input.transcript_view_id
                },
                ordinal: 4,
                presentation: input.presentation,
                format: input.format,
                disclosure: input.disclosure,
                status: AddChatRowStatus::Appended,
                timestamp: "2026-08-18T00:00:00.000Z".into(),
            })
        },
    );
    let nested = |depth: usize| {
        let title = format!("{}{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
        garcon_js::json::from_str_in_transcript_envelope::<garcon_js::json::Opaque>(&format!(
            r#"{{"chatId":"{CHAT}","title":{title}}}"#
        ))
        .unwrap()
    };
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let opaque = |value: Value| garcon_js::json::Opaque::from_value(value);
    for (body, signal, status) in [
        (
            opaque(change("  exact content\n")),
            CancellationToken::new(),
            200,
        ),
        (opaque(change("  exact content\n")), cancelled.clone(), 200),
        (opaque(Value::Null), CancellationToken::new(), 400),
        (opaque(json!("text")), CancellationToken::new(), 400),
        (opaque(json!([])), CancellationToken::new(), 400),
        (
            opaque(json!({"type":"alert","content":"not supported"})),
            CancellationToken::new(),
            400,
        ),
        (
            opaque(change(
                &"\u{00e9}".repeat(CHAT_ROW_CONTENT_MAX_BYTES / 2 + 1),
            )),
            CancellationToken::new(),
            400,
        ),
        (
            nested(garcon_js::json::MAX_JSON_DEPTH),
            CancellationToken::new(),
            400,
        ),
        (
            nested(garcon_js::json::MAX_JSON_DEPTH + 1),
            CancellationToken::new(),
            400,
        ),
    ] {
        let synthetic = post_synthetic(&routes, &body, signal.clone()).await;
        assert_eq!(synthetic.0, status, "{}", synthetic.2);
        assert_eq!(post_forwarded(&routes, body, signal).await, synthetic);
    }
    let (status, cache, reply) =
        post_forwarded(&routes, opaque(change("content")), cancelled).await;
    assert_eq!(
        (status, cache.as_ref().map(HeaderValue::as_bytes)),
        (200, Some(&b"no-store"[..]))
    );
    assert_eq!(reply["transcriptViewId"], "cancelled");
}

#[tokio::test]
async fn recorded_row_refusals_never_dispatch() {
    let routes = chat_row_routes(
        async |_, _| panic!("invalid chat dispatched"),
        async |_, _, _| panic!("invalid mutation dispatched"),
    );
    for (_, input) in crate::routes::recorded_refusals::inputs(
        "chat-row-contracts",
        &[("parseAddChatRowRequest", 47)],
    ) {
        let (status, body) = call(&routes, Method::POST, "", input.clone()).await;
        let (forwarded, _, other) =
            post_forwarded(&routes, input.into(), CancellationToken::new()).await;
        for (status, body) in [(status, body), (forwarded, other)] {
            assert_eq!(status, 400);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["success"], false);
        }
    }
}
