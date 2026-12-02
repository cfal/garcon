//! Mirrors integration-tests/tests/server/executor-cli-response-limits.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, RuntimeEndpoint};
use garcon_execution::{
    command_ledger::{CommandLedger, CommandTerminalStatus, LedgerAcceptInput, LedgerAcceptResult},
    remote_client::cli_dispatcher::{CliRouteResponse, ControllerCliRoutes, DelegatedCliContext},
};
use garcon_http::{
    compose_routes::RouteMap,
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::{HttpRouteContext, Route, RouteBody, RouteMetadata, RouteResult},
    listener::RequestBody,
    routes::agent_turn_receipt::create_agent_turn_receipt_routes,
};
use garcon_interface::producer::AgentFinalResponse;
use garcon_js::{ManualClock, json::Opaque};
use garcon_link::{
    cli_protocol::{CLI_REPLY_BYTES, CliHttpRequest, cli_request_bytes},
    rpc_lane::RpcLane,
};
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Method, Request, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use remote_faults::cli::{CONTROLLER, bind_dispatcher, gateway};
use serde_json::{Value, json};
use tokio::net::TcpStream;

const CHUNK: usize = 64 * 1024;

#[derive(Default)]
struct ResponseState {
    large: Cell<bool>,
    pulls: Cell<usize>,
    cancelled: Cell<bool>,
}

struct Routes(Rc<ResponseState>);

struct Producer(Rc<ResponseState>);

impl Drop for Producer {
    fn drop(&mut self) {
        if self.0.pulls.get() < 2 * CLI_REPLY_BYTES / CHUNK {
            self.0.cancelled.set(true);
        }
    }
}

#[async_trait(?Send)]
impl ControllerCliRoutes for Routes {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        context.assert_current().unwrap();
        assert!(matches!(
            request.operation.as_str(),
            "GET /api/v1/chats/export" | "POST /api/v1/chats/run"
        ));
        let body = if self.0.large.get() {
            let producer = Producer(self.0.clone());
            let chunk = Bytes::from(vec![b'x'; CHUNK]);
            stream::unfold((producer, chunk), |(producer, chunk)| async move {
                let pull = producer.0.pulls.get();
                producer.0.pulls.set(pull + 1);
                let bytes = match pull {
                    0 => Bytes::from_static(b"{\"output\":\""),
                    n if n <= 2 * CLI_REPLY_BYTES / CHUNK => chunk.clone(),
                    n if n == 2 * CLI_REPLY_BYTES / CHUNK + 1 => Bytes::from_static(b"\"}"),
                    _ => return None,
                };
                Some((Ok(bytes), (producer, chunk)))
            })
            .boxed_local()
        } else {
            stream::iter([Ok(Bytes::from_static(br#"{"output":"small"}"#))]).boxed_local()
        };
        Some(CliRouteResponse {
            status: 200,
            retry_after: None,
            body: Some(body),
        })
    }
}

async fn request(endpoint: &RuntimeEndpoint, mutation: bool) -> (u16, Value) {
    let (method, path, body) = if mutation {
        (Method::POST, "/api/v1/chats/run", Bytes::from_static(b"{}"))
    } else {
        (Method::GET, "/api/v1/chats/export", Bytes::new())
    };
    request_with_body(endpoint, method, path, body).await
}

async fn request_with_body(
    endpoint: &RuntimeEndpoint,
    method: Method,
    path: &str,
    body: Bytes,
) -> (u16, Value) {
    let (status, _, body) = request_json(endpoint, method, path, body).await;
    (status, body)
}

async fn request_json(
    endpoint: &RuntimeEndpoint,
    method: Method,
    path: &str,
    body: Bytes,
) -> (u16, HeaderMap, Value) {
    let addr = endpoint.base_url.strip_prefix("http://").unwrap();
    let socket = TcpStream::connect(addr).await.unwrap();
    let (mut sender, conn) = http1::handshake(TokioIo::new(socket)).await.unwrap();
    let driver = tokio::task::spawn_local(conn);
    let response = sender
        .send_request(
            Request::builder()
                .method(method)
                .uri(path)
                .header("Host", addr)
                .header(
                    "Authorization",
                    format!("Bearer {}", endpoint.local_capability),
                )
                .header(CLI_SERVER_INSTANCE_HEADER, CONTROLLER)
                .header("Content-Type", "application/json")
                .body(Full::new(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    drop(sender);
    driver.await.unwrap().unwrap();
    (
        parts.status.as_u16(),
        parts.headers,
        garcon_js::json::from_slice(&bytes).unwrap(),
    )
}

remote_fault_test! {
async fn missing_cli_handler_returns_the_original_retryable_service_error() {
    let adapter = HttpControllerCliRoutes::new(&RouteMap::new());
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(adapter)),
        async |fixture| {
            let endpoint = gateway(fixture).await;
            let (status, headers, body) =
                request_json(&endpoint, Method::GET, "/api/v1/chats", Bytes::new()).await;
            assert_eq!(status, 503);
            assert_eq!(headers[header::CONTENT_TYPE], "application/json;charset=utf-8");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(headers[header::CONNECTION], "close");
            assert!(!headers.contains_key(header::RETRY_AFTER));
            assert_eq!(body, json!({
                "success": false, "error": "Controller CLI services are not initialized",
                "errorCode": "CLI_CONTROLLER_UNAVAILABLE", "retryable": true,
            }));
        },
    ).await;
}
}

async fn panicking_route() -> RouteResult {
    panic!("forwarded route panic")
}

remote_fault_test! {
async fn a_forwarded_route_panic_answers_the_unhandled_route_error() {
    let route = Route::new(RouteMetadata::default(), |_, _, _| panicking_route());
    let adapter = HttpControllerCliRoutes::new(&RouteMap::from([(
        "/api/v1/chats".into(),
        [(Method::GET, route)].into(),
    )]));
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(adapter)),
        async |fixture| {
            let endpoint = gateway(fixture).await;
            // The link and the dispatcher keep serving after each contained panic.
            for _ in 0..2 {
                let (status, headers, body) =
                    request_json(&endpoint, Method::GET, "/api/v1/chats", Bytes::new()).await;
                assert_eq!(status, 500);
                assert_eq!(headers[header::CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(body, json!({
                    "success": false, "error": "Internal server error",
                    "errorCode": "INTERNAL_ERROR", "retryable": true,
                }));
            }
        },
    ).await;
}
}

remote_fault_test! {
async fn forwarded_receipts_fit_escaped_output_without_losing_success() {
    const PATH: &str = "/api/v1/chats/turn-receipt";
    const CHAT: &str = "chat-1";
    const ENDING: &str = "retained ending";
    let ledger = Rc::new(CommandLedger::new(Default::default(), Rc::new(ManualClock::new(1_000))).unwrap());
    let mut turns = Vec::new();
    for (index, character) in ["x", "\0", "\u{1f600}"].into_iter().enumerate() {
        let turn = format!("turn-{index}");
        let input = LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: CHAT.into(),
            client_request_id: format!("request-{index}"),
            payload: Opaque::from_value(json!({})),
            turn_id: Some(turn.clone()),
            entry_id: None,
        };
        let LedgerAcceptResult::Accepted { record } = ledger.accept(&input).await.unwrap() else {
            panic!("expected a new turn receipt");
        };
        let text = character.repeat(64 * 1024) + ENDING;
        ledger.set_turn_result(CHAT, &turn, Some(&AgentFinalResponse::Text { text: text.clone() }))
            .await.unwrap();
        ledger.settle_terminal(&record.key, CommandTerminalStatus::Finished, []).await.unwrap();
        ledger.mark_public_terminal(CHAT, &turn, None).await.unwrap();
        turns.push((format!("{PATH}?chatId={CHAT}&turnId={turn}"), text));
    }
    let routes = create_agent_turn_receipt_routes(ledger);
    let direct = &routes[PATH][&Method::GET].handler;
    let adapter = HttpControllerCliRoutes::new(&routes);
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(adapter)),
        async |fixture| {
            let endpoint = gateway(fixture).await;
            for (path, original) in &turns {
                let (status, forwarded) = request_with_body(&endpoint, Method::GET, path, Bytes::new()).await;
                assert_eq!(status, 200, "{path}: {forwarded}");
                assert_eq!(forwarded["state"], "completed");
                assert_eq!(forwarded["output"]["availability"], "available");
                assert_eq!(forwarded["output"]["completeness"], "best-effort");
                let truncated = forwarded["output"]["text"].as_str().unwrap();
                assert!(truncated.starts_with("[CLI output truncated;"));
                assert!(truncated.ends_with(ENDING));
                assert!(!truncated.contains('\u{fffd}'));

                let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
                let request = Request::get(url.as_str())
                    .body(RequestBody::empty_for_test(Default::default())).unwrap();
                let direct = direct(
                    request, url,
                    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
                ).await.unwrap();
                assert_eq!(direct.status(), 200);
                let RouteBody::Buffered(Some(bytes)) = direct.body() else { panic!("expected a directly read receipt"); };
                let direct: Value = garcon_js::json::from_slice(bytes.as_ref()).unwrap();
                assert_eq!(direct["output"]["text"].as_str(), Some(original.as_str()));
            }
        },
    ).await;
}
}

remote_fault_test! {
async fn cli_http_gateway_rejects_and_cancels_oversized_replies_over_noise() {
    let state = Rc::new(ResponseState::default());
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(Routes(state.clone()))),
        async |fixture| {
            let endpoint = gateway(fixture).await;
            state.large.set(true);
            for (mutation, status, code) in [
                (false, 413, "CLI_RESULT_TOO_LARGE"),
                (true, 503, "CLI_OUTCOME_UNKNOWN"),
            ] {
                state.pulls.set(0);
                state.cancelled.set(false);
                let (actual_status, body) = request(&endpoint, mutation).await;
                assert_eq!(actual_status, status, "{body}");
                assert_eq!(body["errorCode"], code);
                assert!(state.cancelled.get());
                assert!(state.pulls.get() <= CLI_REPLY_BYTES / CHUNK + 2);
            }
            state.large.set(false);
            assert_eq!(
                request(&endpoint, false).await,
                (200, serde_json::json!({"output":"small"}))
            );
        },
    )
    .await;
}
}

remote_fault_test! {
async fn encoded_request_limits_precede_route_effects_and_raw_errors_stay_opaque() {
    let calls = Rc::new(Cell::new(0));
    let route = Route::new(RouteMetadata::default(), {
        let calls = calls.clone();
        move |_, _, _| {
            calls.update(|n| n + 1);
            async { Err(std::io::Error::other("Synthetic private filesystem detail").into()) }
        }
    });
    let adapter = HttpControllerCliRoutes::new(&RouteMap::from([
        ("/api/v1/chats/run".into(), [(Method::POST, route)].into()),
    ]));
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(adapter)),
        async |fixture| {
            calls.set(0);
            let endpoint = gateway(fixture).await;
            let cap = cli_request_bytes(RpcLane::Bulk);
            let raw = format!("{{\"command\":\"{}\"}}", "x".repeat(cap - 15));
            assert!(raw.len() < cap);
            let (status, rejected) = request_with_body(
                &endpoint, Method::POST, "/api/v1/chats/run", Bytes::from(raw),
            ).await;
            assert_eq!(status, 413, "{rejected}");
            assert_eq!(rejected["errorCode"], "CLI_REQUEST_TOO_LARGE");
            assert_eq!(calls.get(), 0);

            let (status, rejected) = request(&endpoint, true).await;
            assert_eq!(status, 500, "{rejected}");
            assert_eq!(rejected["error"], "Internal server error");
            assert!(!rejected.to_string().contains("Synthetic private filesystem detail"));
            assert_eq!(calls.get(), 1);
        },
    )
    .await;
}
}
