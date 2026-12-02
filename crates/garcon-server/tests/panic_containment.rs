//! Planted route panics through the real binary answer the original's 500,
//! log one line each, and leave the connection and the listener serving.
#![cfg(unix)]

use std::{process::Stdio, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request,
    client::conn::http1::{SendRequest, handshake},
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    task::JoinHandle,
};

struct Server {
    child: Child,
    port: u16,
    errors: JoinHandle<String>,
    _root: TempDir,
}

impl Server {
    async fn start(fault: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        for directory in ["config", "workspace", "project", "home"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_garcon-server"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root.path().join("home"))
            .env(
                "GARCON_WEB_BUILD_DIR",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../parity/fixtures/web-build"
                ),
            )
            .env("GARCON_RS_TEST_PANIC_SITE", format!("{fault}:1"))
            .args(["--port", "0", "--bind-address", "0.0.0.0", "--disable-auth"])
            .arg("--config-dir")
            .arg(root.path().join("config"))
            .arg("--workspace-dir")
            .arg(root.path().join("workspace"))
            .arg("--project-base-dir")
            .arg(root.path().join("project"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut errors = child.stderr.take().unwrap();
        let errors = tokio::spawn(async move {
            let mut text = String::new();
            errors.read_to_string(&mut text).await.unwrap();
            text
        });
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut output = String::new();
        let port = loop {
            let start = output.len();
            assert_ne!(
                stdout.read_line(&mut output).await.unwrap(),
                0,
                "controller exited: {output}"
            );
            if let Some((_, address)) = output[start..].split_once("Started at ") {
                break url::Url::parse(address.trim()).unwrap().port().unwrap();
            }
        };
        tokio::spawn(async move { tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await });
        Self {
            child,
            port,
            errors,
            _root: root,
        }
    }

    async fn connect(&self) -> SendRequest<Full<Bytes>> {
        let socket = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let (sender, connection) = handshake(TokioIo::new(socket)).await.unwrap();
        tokio::spawn(connection);
        sender
    }

    /// Stops the server with SIGTERM and returns what it wrote to stderr.
    async fn stop(mut self) -> String {
        let pid = i32::try_from(self.child.id().unwrap()).unwrap();
        // SAFETY: kill takes no pointers, and the unreaped child keeps pid from being reused.
        let status = unsafe { libc::kill(pid, libc::SIGTERM) };
        assert_eq!(status, 0);
        let exit = tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("SIGTERM shuts the server down")
            .unwrap();
        let errors = self.errors.await.unwrap();
        assert!(exit.success(), "{exit:?}: {errors}");
        errors
    }
}

async fn send(
    connection: &mut SendRequest<Full<Bytes>>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    connection.ready().await.unwrap();
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Full::new(body.map_or_else(Bytes::new, |body| {
            Bytes::from(serde_json::to_vec(&body).unwrap())
        })))
        .unwrap();
    let response = connection.send_request(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, garcon_js::json::from_slice(&body).unwrap())
}

fn internal_error() -> (u16, Value) {
    (
        500,
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        }),
    )
}

fn assert_one_route_panic_line(errors: &str, site: &str) {
    assert_eq!(
        errors.matches("Unhandled route error").count(),
        1,
        "{errors}"
    );
    let logged = format!(
        "[lib:http-route] Unhandled route error {{\"error\":\"{site} panicked: test fault at "
    );
    assert_eq!(errors.matches(&logged).count(), 1, "{errors}");
}

#[tokio::test]
async fn a_route_panic_answers_500_on_the_same_connection_and_keeps_serving() {
    let server = Server::start("http.route.auth_status").await;
    let mut connection = server.connect().await;
    let status = "/api/v1/auth/status";
    assert_eq!(
        send(&mut connection, "GET", status, None).await,
        internal_error()
    );
    let (code, reply) = send(&mut connection, "GET", status, None).await;
    assert_eq!(
        (code, &reply["authDisabled"]),
        (200, &json!(true)),
        "{reply}"
    );
    let (code, reply) = send(&mut server.connect().await, "GET", status, None).await;
    assert_eq!(code, 200, "{reply}");
    drop(connection);
    assert_one_route_panic_line(&server.stop().await, "http.route");
}

/// Plants a panic at the start of a detached owner and checks that a waiting
/// requester gets the ordinary 500 and the panic is logged exactly once.
async fn assert_owner_panic_logged_once(site: &str, method: &str, path: &str, body: Option<Value>) {
    let server = Server::start(site).await;
    assert_eq!(
        send(&mut server.connect().await, method, path, body).await,
        internal_error(),
        "{site}"
    );
    assert_one_route_panic_line(&server.stop().await, site);
}

#[tokio::test]
async fn an_auth_write_panic_is_logged_once() {
    let account = json!({"username": "fixture-user", "password": "fixture-password"});
    assert_owner_panic_logged_once(
        "http.auth.write",
        "POST",
        "/api/v1/auth/register",
        Some(account),
    )
    .await;
}

#[tokio::test]
async fn a_telegram_write_panic_is_logged_once() {
    assert_owner_panic_logged_once(
        "http.telegram.write",
        "DELETE",
        "/api/v1/app/telegram/recipient",
        None,
    )
    .await;
}

#[tokio::test]
async fn a_telegram_request_panic_is_logged_once() {
    assert_owner_panic_logged_once(
        "http.telegram.request",
        "POST",
        "/api/v1/app/telegram/recipient/resolve",
        None,
    )
    .await;
}

#[tokio::test]
async fn a_share_write_panic_is_logged_once() {
    let share = json!({"chatId": "missing"});
    assert_owner_panic_logged_once(
        "http.share.write",
        "POST",
        "/api/v1/chats/share",
        Some(share),
    )
    .await;
}

#[tokio::test]
async fn a_chat_order_toggle_panic_is_logged_once() {
    let chat = json!({"chatId": "missing"});
    assert_owner_panic_logged_once(
        "http.chat_order.toggle",
        "POST",
        "/api/v1/chats/pin",
        Some(chat),
    )
    .await;
}

#[tokio::test]
async fn a_chat_order_sort_panic_is_logged_once() {
    let sort = json!({"sortKey": "created"});
    assert_owner_panic_logged_once(
        "http.chat_order.sort",
        "POST",
        "/api/v1/chats/sort",
        Some(sort),
    )
    .await;
}

#[tokio::test]
async fn a_search_rebuild_panic_is_logged_once() {
    assert_owner_panic_logged_once(
        "http.search.rebuild",
        "POST",
        "/api/v1/chats/search/rebuild",
        None,
    )
    .await;
}

#[tokio::test]
async fn a_workspace_write_panic_is_logged_once() {
    let read = json!({"chatId": "missing"});
    assert_owner_panic_logged_once(
        "http.workspace_write",
        "POST",
        "/api/v1/chats/read",
        Some(read),
    )
    .await;
}
