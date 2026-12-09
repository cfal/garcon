//! Planted route panics through the real binary answer the original's 500,
//! log one line each, and leave the connection and the listener serving.
#![cfg(unix)]

use std::{path::Path, process::Stdio, time::Duration};

use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use garcon_interface::{producer::AgentEstablishedSession, transcript::AgentNativeSessionRef};
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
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
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::managed_local::{CONTROLLER, EXECUTOR};

struct Server {
    child: Child,
    port: u16,
    errors: JoinHandle<String>,
    _root: TempDir,
}

type Seed = for<'a> fn(&'a Path) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>>;

impl Server {
    async fn start(fault: &str) -> Self {
        Self::start_seeded(fault, None).await
    }

    async fn start_seeded(fault: &str, seed: Option<Seed>) -> Self {
        let root = tempfile::tempdir().unwrap();
        for directory in ["config", "workspace", "project", "home"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        if let Some(seed) = seed {
            garcon_controller::workspace_version::open_workspace(&root.path().join("workspace"))
                .await
                .unwrap();
            seed(root.path()).await;
        }
        let mut child = Command::new(CONTROLLER)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root.path().join("home"))
            .env("GARCON_EXECUTOR_BINARY", EXECUTOR)
            .env(
                "GARCON_WEB_BUILD_DIR",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/web-build"),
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
            if stdout.read_line(&mut output).await.unwrap() == 0 {
                panic!("controller exited: {output}{}", errors.await.unwrap());
            }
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

const RELOAD_CHAT: &str = "1000000000000001";

fn seed_reload(root: &Path) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + '_>> {
    Box::pin(async move {
        const SESSION: &str = "11111111-1111-4111-8111-111111111111";
        const AT: &str = "2026-01-01T00:00:00.000Z";
        let source = root.join(format!("home/.claude/projects/fixture/{SESSION}.jsonl"));
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(
            &source,
            json!({
                "type": "user", "uuid": "fixture-input", "parentUuid": null,
                "sessionId": SESSION, "timestamp": AT,
                "message": {"role": "user", "content": "Synthetic prompt"},
            })
            .to_string()
                + "\n",
        )
        .unwrap();
        let workspace = root.join("workspace");
        std::fs::write(
            workspace.join("chats.json"),
            json!({
                "version": 6, "sessions": {(RELOAD_CHAT): {
                    "agentId": "claude", "agentOwnershipEpoch": "fixture", "agentSettingsById": {},
                    "model": "sonnet", "projectPath": root.join("project"), "carryOverSegments": [],
                    "parentChatId": null, "lineage": null, "nativeSeedReceipt": null,
                    "carryOverMigrationQuarantine": null,
                }},
            })
            .to_string(),
        )
        .unwrap();
        TranscriptLedgerStore::seed_on_disk_for_test(
            &workspace.join("transcript-ledgers").to_string_lossy(),
            Default::default(),
            RELOAD_CHAT,
            InitializeViewInput {
        view_id: None, content_start_ordinal: 1, rows: &[LedgerRowDraft {
            at: AT.into(), provider_meta: None,
            data: LedgerRowData::Session { detail: AgentEstablishedSession {
                agent_session_id: SESSION.into(), native_seed_receipt: None,
                native_session: Some(AgentNativeSessionRef {
                    owner_id: "claude".into(), schema_version: 1,
                    value: json!({"path": source, "agentSessionId": SESSION, "modelEndpointId": "fixture"}).into(),
                }),
            } },
        }],
    },
        )
        .await
        .unwrap();
    })
}

#[tokio::test]
async fn reload_panic_correlates_failure_and_allows_a_second_reload() {
    for (site, cutover) in [
        ("ledger.reload.staged", false),
        ("ws.chat.reload.readback", true),
    ] {
        tokio::time::timeout(Duration::from_secs(25), async {
            let server = Server::start_seeded(site, Some(seed_reload)).await;
            let (mut ws, _) = connect_async(format!("ws://127.0.0.1:{}/ws", server.port)).await.unwrap();
            let request = Message::Text(json!({
                "type":"chat-reload", "clientRequestId":"fixture-reload", "chatId":RELOAD_CHAT,
            }).to_string().into());
            ws.send(request.clone()).await.unwrap();
            let mut preparing = false;
            let mut replaced = false;
            loop {
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let frame: Value = garcon_js::json::from_str(&msg).unwrap();
                match frame["type"].as_str() {
                    Some("chat-reload-progress") => {
                        assert_eq!(frame["clientRequestId"], "fixture-reload");
                        if !preparing {
                            assert_eq!((frame["phase"].as_str(), frame["rows"].as_u64()), (Some("preparing"), Some(0)));
                            preparing = true;
                        }
                    }
                    Some("chat-transcript-replaced") => replaced = true,
                    Some("client-request-error" | "ws-fault" | "chat-reloaded" | "chat-activity-updated") => {
                        assert!(preparing);
                        assert_eq!(replaced, cutover);
                        assert_eq!(frame, json!({
                            "type":"client-request-error", "clientRequestId":"fixture-reload",
                            "requestType":"chat-reload", "chatId":RELOAD_CHAT,
                            "code":"HISTORY_LOAD_FAILED", "retryable":true, "message":"Failed to reload chat",
                        }));
                        break;
                    }
                    _ => {}
                }
            }
            ws.send(request).await.unwrap();
            let mut activity = false;
            loop {
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let frame: Value = garcon_js::json::from_str(&msg).unwrap();
                match frame["type"].as_str() {
                    Some("chat-activity-updated") if frame["chatId"] == RELOAD_CHAT => activity = true,
                    Some("chat-reloaded") => {
                        assert_eq!(frame["clientRequestId"], "fixture-reload");
                        assert!(!cutover || activity, "replacement activity did not follow the error");
                        break;
                    }
                    Some("ws-fault" | "client-request-error") => panic!("second reload failed: {frame}"),
                    _ => {}
                }
            }
            drop(ws);
            let errors = server.stop().await;
            assert_eq!(errors.matches(&format!("test fault at {site}")).count(), 1, "{errors}");
            assert!(errors.contains(r#""clientRequestId":"fixture-reload""#), "{errors}");
            assert!(errors.contains(&format!(r#""chatId":"{RELOAD_CHAT}""#)), "{errors}");
        }).await.unwrap();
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
