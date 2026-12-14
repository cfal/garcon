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
use hyper::{Method, Response, StatusCode, header::CONTENT_TYPE};
use remote_faults::cli::{CONTROLLER, bind_dispatcher};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::{LocalSet, spawn_local},
};
use tokio_util::sync::CancellationToken;

const RUN_CONTROL_REFUSAL: &str = r#"{"success":false,"error":"Synthetic handoff needs an idle chat","errorCode":"AGENT_HANDOFF_REQUIRES_IDLE","retryable":true,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const START_PROJECT_REFUSAL: &str = r#"{"success":false,"error":"Synthetic missing project","errorCode":"PROJECT_UNAVAILABLE","retryable":false}"#;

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

async fn assert_refusals(endpoint: &Endpoint, transport: &str) {
    for (path, request, body) in REFUSALS {
        let length = body.len().to_string();
        let expected = [
            ("content-type", "application/json;charset=utf-8"),
            ("cache-control", "no-store"),
            ("connection", "close"),
            ("content-length", length.as_str()),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        let reply = post(endpoint, path, request).await;
        assert_eq!(
            reply,
            (409, expected.to_vec(), body.to_owned()),
            "{transport} {path}"
        );
    }
}

async fn direct_refusals() {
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
            routes: Rc::new(routes()),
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
    assert_refusals(&endpoint, "direct").await;
    stop.cancel();
    serving.await.unwrap().unwrap();
}

remote_fault_test! {
async fn run_and_start_refusals_keep_their_wire_bytes_on_both_cli_transports() {
    LocalSet::new().run_until(direct_refusals()).await;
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
