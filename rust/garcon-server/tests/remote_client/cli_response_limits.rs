//! Mirrors integration-tests/tests/server/executor-cli-response-limits.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, RuntimeEndpoint};
use garcon_execution::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use garcon_http::{
    compose_routes::RouteMap,
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::{Route, RouteMetadata},
};
use garcon_link::{
    cli_protocol::{CLI_REPLY_BYTES, CliHttpRequest, cli_request_bytes},
    rpc_lane::RpcLane,
};
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use remote_faults::cli::{CONTROLLER, bind_dispatcher, gateway};
use serde_json::Value;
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
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    drop(sender);
    driver.await.unwrap().unwrap();
    (status, garcon_js::json::from_slice(&bytes).unwrap())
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
    ]), None);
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
