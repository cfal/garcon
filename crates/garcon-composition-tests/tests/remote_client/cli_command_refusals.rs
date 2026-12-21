use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc, time::Duration};

use bytes::Bytes;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, CliContext};
use garcon_http::{
    cli_listener::{CliListener, CliListenerOptions},
    compose_routes::RouteMap,
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::{Route, RouteMetadata},
};
use garcon_ipc::{Endpoint, RuntimeKind};
use garcon_stores::api_providers::endpoint_resolver::{
    ModelSelectionError, ModelSelectionErrorCode,
};
use hyper::{Method, Response, StatusCode, header::CONTENT_TYPE};
use remote_faults::cli::{CONTROLLER, bind_dispatcher};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::{LocalSet, spawn_local},
};
use tokio_util::sync::CancellationToken;

const RUN_CONTROL_REFUSAL: &str = r#"{"success":false,"error":"Synthetic handoff needs an idle chat","errorCode":"AGENT_HANDOFF_REQUIRES_IDLE","retryable":true,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const START_PROJECT_REFUSAL: &str = r#"{"success":false,"error":"Synthetic missing project","errorCode":"PROJECT_UNAVAILABLE","retryable":false}"#;
const MODEL_SELECTION_REFUSAL: &str = r#"{"success":false,"error":"Model is not exposed by endpoint synthetic_endpoint: synthetic-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#;
const ORIGIN_REFUSAL: &str = r#"{"success":false,"error":"Forwarded chat starts must have CLI origin","errorCode":"CLI_ACCESS_DENIED","retryable":false}"#;

const STARTS_WITHOUT_CLI_ORIGIN: [&str; 2] = [
    r#"{"executorId":"local"}"#,
    r#"{"executorId":"local","origin":"interactive"}"#,
];

const REFUSALS: [(&str, &str, &str); 2] = [
    ("/api/v1/chats/run", "{}", RUN_CONTROL_REFUSAL),
    (
        "/api/v1/chats/start",
        r#"{"executorId":"local","origin":"cli"}"#,
        START_PROJECT_REFUSAL,
    ),
];

fn routes() -> HttpControllerCliRoutes {
    HttpControllerCliRoutes::new(&RouteMap::from(REFUSALS.map(|(path, _, body)| {
        let route = Route::shared(RouteMetadata::default(), move |_, _| async move {
            let mut reply = Response::new(Some(Bytes::from_static(body.as_bytes())));
            *reply.status_mut() = StatusCode::CONFLICT;
            reply.headers_mut().insert(
                CONTENT_TYPE,
                "application/json;charset=utf-8".parse().unwrap(),
            );
            Ok(reply)
        });
        (path.into(), [(Method::POST, route)].into())
    })))
}

fn model_selection_routes() -> HttpControllerCliRoutes {
    let route = Route::shared(RouteMetadata::default(), |_, _| async {
        Err(ModelSelectionError::new(
            "Model is not exposed by endpoint synthetic_endpoint: synthetic-model",
            ModelSelectionErrorCode::ModelNotFound,
        )
        .into())
    });
    HttpControllerCliRoutes::new(&RouteMap::from([(
        "/api/v1/chats/start".into(),
        [(Method::POST, route)].into(),
    )]))
}

fn counting_start_routes(calls: Rc<Cell<usize>>) -> HttpControllerCliRoutes {
    let route = Route::shared(RouteMetadata::default(), move |_, _| {
        calls.set(calls.get() + 1);
        async { Ok(Response::new(Some(Bytes::from_static(b"{}")))) }
    });
    HttpControllerCliRoutes::new(&RouteMap::from([(
        "/api/v1/chats/start".into(),
        [(Method::POST, route)].into(),
    )]))
}

async fn post(endpoint: &Endpoint, path: &str, body: &str) -> (u16, Vec<(String, String)>, String) {
    let mut stream = endpoint.connect(None).await.unwrap().stream;
    let length = body.len();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{CLI_SERVER_INSTANCE_HEADER}: {CONTROLLER}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap()[9..12].parse().unwrap();
    let headers = lines
        .map(|line| line.split_once(": ").unwrap())
        .filter(|(name, _)| !name.eq_ignore_ascii_case("date"))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    (status, headers, body.to_owned())
}

fn reply_headers(body: &str) -> Vec<(String, String)> {
    let length = body.len().to_string();
    [
        ("content-type", "application/json;charset=utf-8"),
        ("cache-control", "no-store"),
        ("connection", "close"),
        ("content-length", length.as_str()),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .to_vec()
}

async fn assert_refusals(endpoint: &Endpoint, transport: &str) {
    for (path, request, body) in REFUSALS {
        let reply = post(endpoint, path, request).await;
        assert_eq!(
            reply,
            (409, reply_headers(body), body.to_owned()),
            "{transport} {path}"
        );
    }
}

async fn assert_model_selection_refusal(endpoint: &Endpoint, transport: &str) {
    let reply = post(
        endpoint,
        "/api/v1/chats/start",
        r#"{"executorId":"local","origin":"cli"}"#,
    )
    .await;
    assert_eq!(
        reply,
        (
            422,
            reply_headers(MODEL_SELECTION_REFUSAL),
            MODEL_SELECTION_REFUSAL.to_owned()
        ),
        "{transport}"
    );
}

async fn on_the_direct_listener(
    routes: HttpControllerCliRoutes,
    check: impl AsyncFnOnce(&Endpoint),
) {
    let workspace = tempfile::tempdir().unwrap();
    let listener = CliListener::bind(
        workspace.path(),
        CliContext {
            server_instance_id: CONTROLLER.into(),
            default_executor_id: "local".into(),
            workspace_name: None,
        },
        CliListenerOptions {
            web_origin: "http://127.0.0.1".parse().unwrap(),
            body_limit: 32 * 1024,
            idle_timeout: Duration::from_secs(10),
            quiescing: Rc::new(Cell::new(false)),
            routes: Rc::new(routes),
            activities: Rc::new(ActivityTracker::default()),
        },
    )
    .await
    .unwrap();
    let stop = CancellationToken::new();
    let serving = spawn_local(listener.serve(stop.clone()));
    let endpoint = Endpoint::resolve(workspace.path(), RuntimeKind::Controller)
        .await
        .unwrap();
    check(&endpoint).await;
    stop.cancel();
    serving.await.unwrap().unwrap();
}

remote_fault_test! {
async fn run_and_start_refusals_keep_their_wire_bytes_on_both_cli_transports() {
    LocalSet::new()
        .run_until(on_the_direct_listener(routes(), async |endpoint| {
            assert_refusals(endpoint, "direct").await;
        }))
        .await;
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(routes())),
        async |fixture| {
            let endpoint = fixture.start_cli_gateway().await;
            assert_refusals(&endpoint, "forwarded").await;
        },
    )
    .await;
}
}

remote_fault_test! {
async fn a_model_selection_refusal_keeps_its_wire_bytes_on_both_cli_transports() {
    LocalSet::new()
        .run_until(on_the_direct_listener(model_selection_routes(), async |endpoint| {
            assert_model_selection_refusal(endpoint, "direct").await;
        }))
        .await;
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(model_selection_routes())),
        async |fixture| {
            let endpoint = fixture.start_cli_gateway().await;
            assert_model_selection_refusal(&endpoint, "forwarded").await;
        },
    )
    .await;
}
}

remote_fault_test! {
async fn forwarded_starts_without_cli_origin_are_refused_before_the_route_on_both_dial_directions() {
    let calls = Rc::new(Cell::new(0));
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(counting_start_routes(calls.clone()))),
        async |fixture| {
            let endpoint = fixture.start_cli_gateway().await;
            for request in STARTS_WITHOUT_CLI_ORIGIN {
                assert_eq!(
                    post(&endpoint, "/api/v1/chats/start", request).await,
                    (403, reply_headers(ORIGIN_REFUSAL), ORIGIN_REFUSAL.to_owned()),
                    "forwarded {request}"
                );
            }
        },
    )
    .await;
    assert_eq!(calls.get(), 0);
}
}
