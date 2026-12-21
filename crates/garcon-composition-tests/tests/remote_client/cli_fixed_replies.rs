use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_base::{event_loop_stalls::ActivityTracker, http_body::MalformedJsonError};
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, CliContext};
use garcon_execution::execution_errors::server_shutting_down_error;
use garcon_http::{
    cli_listener::{CliListener, CliListenerOptions},
    compose_routes::RouteMap,
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::{Route, RouteMetadata, RouteResult},
    route_request::RouteRequest,
};
use garcon_ipc::{Endpoint, RuntimeKind};
use hyper::Method;
use remote_faults::cli::{CONTROLLER, bind_dispatcher};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::{LocalSet, spawn_local},
};
use tokio_util::sync::CancellationToken;

const MALFORMED_JSON_REPLY: &str = r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const LONE_SURROGATE_REPLY: &str = r#"{"success":false,"error":"Request body is not well-formed Unicode.","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const SHUTTING_DOWN_REPLY: &str = r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#;
const INTERNAL_ERROR_REPLY: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;
const CONTROLLER_CHANGED_REPLY: &str = r#"{"success":false,"error":"Garcon restarted; start a new CLI invocation","errorCode":"CLI_CONTROLLER_CHANGED","retryable":false}"#;

const ROUTE_FAILURES: [(&str, u16, &str); 4] = [
    ("malformed", 400, MALFORMED_JSON_REPLY),
    ("lone-surrogate", 400, LONE_SURROGATE_REPLY),
    ("closing", 503, SHUTTING_DOWN_REPLY),
    ("unhandled", 500, INTERNAL_ERROR_REPLY),
];

const JSON: (&str, &str) = ("content-type", "application/json;charset=utf-8");
const NO_STORE: (&str, &str) = ("cache-control", "no-store");

async fn failing(request: RouteRequest) -> RouteResult {
    let failure = request
        .query_pairs()
        .find(|(name, _)| name == "fail")
        .map(|(_, value)| value.into_owned());
    match failure.as_deref() {
        Some("malformed") => Err(Box::new(MalformedJsonError::Syntax)),
        Some("lone-surrogate") => Err(Box::new(MalformedJsonError::LoneSurrogate)),
        Some("closing") => Err(Box::new(server_shutting_down_error())),
        Some("unhandled") => Err("synthetic forwarded failure".into()),
        _ => panic!("fixed reply route panic"),
    }
}

fn routes() -> HttpControllerCliRoutes {
    let route = Route::shared(RouteMetadata::default(), |request, _| failing(request));
    HttpControllerCliRoutes::new(&RouteMap::from([(
        "/api/v1/preambles".into(),
        [(Method::GET, route)].into(),
    )]))
}

struct WireReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl WireReply {
    fn assert(&self, label: &str, status: u16, body: &str, leading: &[(&str, &str)]) {
        assert_eq!(self.status, status, "{label}");
        assert_eq!(self.body, body, "{label}");
        assert!(
            self.headers.iter().any(|(name, _)| name == "date"),
            "{label}"
        );
        let length = body.len().to_string();
        let mut expected = leading.to_vec();
        expected.extend([("connection", "close"), ("content-length", length.as_str())]);
        let actual: Vec<_> = self
            .headers
            .iter()
            .filter(|(name, _)| name != "date")
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        assert_eq!(actual, expected, "{label}");
    }
}

async fn exchange(endpoint: &Endpoint, path: &str, instance: &str) -> WireReply {
    let mut stream = endpoint.connect(None).await.unwrap().stream;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{CLI_SERVER_INSTANCE_HEADER}: {instance}\r\nContent-Type: application/json\r\n\r\n"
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
    let status = lines
        .next()
        .unwrap()
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    WireReply {
        status,
        headers,
        body: body.to_owned(),
    }
}

async fn controller_cli_listener_replies() {
    let workspace = tempfile::tempdir().unwrap();
    let quiescing = Rc::new(Cell::new(false));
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
            quiescing: quiescing.clone(),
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
    for (failure, status, body) in ROUTE_FAILURES {
        exchange(
            &endpoint,
            &format!("/api/v1/preambles?fail={failure}"),
            CONTROLLER,
        )
        .await
        .assert(failure, status, body, &[JSON, NO_STORE]);
    }
    exchange(&endpoint, "/api/v1/preambles?fail=panic", CONTROLLER)
        .await
        .assert("panic", 500, INTERNAL_ERROR_REPLY, &[JSON, NO_STORE]);
    exchange(&endpoint, "/api/v1/preambles?fail=malformed", "obsolete")
        .await
        .assert(
            "stale route",
            409,
            CONTROLLER_CHANGED_REPLY,
            &[JSON, NO_STORE],
        );
    exchange(&endpoint, "/api/v1/cli/context", "obsolete")
        .await
        .assert(
            "stale context",
            409,
            CONTROLLER_CHANGED_REPLY,
            &[JSON, NO_STORE],
        );
    quiescing.set(true);
    exchange(&endpoint, "/api/v1/preambles?fail=malformed", CONTROLLER)
        .await
        .assert("quiescing", 503, SHUTTING_DOWN_REPLY, &[JSON, NO_STORE]);
    stop.cancel();
    serving.await.unwrap().unwrap();
}

remote_fault_test! {
async fn fixed_replies_keep_their_wire_bytes_on_both_cli_transports() {
    LocalSet::new().run_until(controller_cli_listener_replies()).await;
    remote_faults::in_both_directions_with_reverse_requests(
        bind_dispatcher(Rc::new(routes())),
        async |fixture| {
            let endpoint = fixture.start_cli_gateway().await;
            for (failure, status, body) in ROUTE_FAILURES {
                exchange(&endpoint, &format!("/api/v1/preambles?fail={failure}"), CONTROLLER)
                    .await
                    .assert(failure, status, body, &[JSON, NO_STORE]);
            }
            exchange(&endpoint, "/api/v1/preambles?fail=panic", CONTROLLER)
                .await
                .assert("forwarded panic", 500, INTERNAL_ERROR_REPLY, &[JSON, NO_STORE]);
        },
    )
    .await;
}
}
