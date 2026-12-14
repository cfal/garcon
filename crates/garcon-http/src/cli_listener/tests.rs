use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_contract::server_runtime::{CLI_SERVER_INSTANCE_HEADER, CliContext};
use garcon_ipc::{Endpoint, RuntimeKind};
use http::Method;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::spawn_local,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{CliListener, CliListenerOptions};
use crate::{
    compose_routes::RouteMap,
    controller_cli_routes::HttpControllerCliRoutes,
    http_route_types::{Route, RouteMetadata, RouteResult},
    listener::panic_child,
};

const TEST: &str = "cli_listener::tests::a_panicking_local_route_is_reported_once_by_the_listener";
const CONTROLLER: &str = "synthetic-controller";
const PANIC: &str = "synthetic CLI route panic";

async fn panicking(_: Url) -> RouteResult {
    panic!("{PANIC}")
}

fn routes() -> HttpControllerCliRoutes {
    let route = Route::new(RouteMetadata::default(), |_, url, _| panicking(url));
    HttpControllerCliRoutes::new(&RouteMap::from([(
        "/api/v1/chats".into(),
        [(Method::GET, route)].into(),
    )]))
}

async fn panicking_route_reply() -> String {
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
    let mut stream = endpoint.connect(None).await.unwrap().stream;
    let request = format!(
        "GET /api/v1/chats HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{CLI_SERVER_INSTANCE_HEADER}: {CONTROLLER}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    stop.cancel();
    serving.await.unwrap().unwrap();
    String::from_utf8(raw).unwrap()
}

#[test]
fn a_panicking_local_route_is_reported_once_by_the_listener() {
    if let Some(stderr) = panic_child::stderr_of(TEST) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        let reported = panic_child::report(
            "Unhandled route error",
            &format!("http.cli_local_route panicked: {PANIC}"),
        );
        assert_eq!(stderr.matches(&reported).count(), 1, "{stderr}");
        assert_eq!(stderr.matches("[panic]").count(), 0, "{stderr}");
        return;
    }
    let raw = panic_child::run_local(panicking_route_reply());
    assert!(raw.starts_with("HTTP/1.1 500 "), "{raw}");
}
