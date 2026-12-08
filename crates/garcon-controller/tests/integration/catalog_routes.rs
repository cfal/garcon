use std::{collections::BTreeMap, net::SocketAddr, path::Path, rc::Rc, time::Duration};

use garcon_contract::{
    chat_preamble_selection_contracts::{
        PreambleSelectionCommittedState, PreambleSelectionPartialErrorBody,
        PreambleSelectionPartialErrorCode,
    },
    ws_events::{EventKey, ServerWsMessage, SessionWsMessage, parse_server_ws_message},
};
use garcon_controller::{
    config::{ConfigEnvironment, ServerConfig, parse_server_config},
    server::Controller,
};
use garcon_ledger::{
    contracts::transcript_view_id,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

#[path = "catalog_routes/chat_command_boundaries.rs"]
mod chat_command_boundaries;
#[path = "catalog_routes/chat_deletion.rs"]
mod chat_deletion;
#[path = "catalog_routes/providers.rs"]
mod providers;
#[path = "catalog_routes/tickets.rs"]
mod tickets;
#[path = "catalog_routes/workspace.rs"]
mod workspace;

const CHAT: &str = "1000000000000001";
const PREAMBLE: &str = "11111111-1111-4111-8111-111111111111";
const CATALOG_INVALIDATIONS: &[EventKey] = &[
    EventKey::SnippetsInvalidated,
    EventKey::PreamblesInvalidated,
];

pub(super) async fn controller(root: &Path) -> Controller {
    let mut config = catalog_config(root);
    config.auth_disabled = true;
    Controller::start_without_local(config).await.unwrap()
}

#[tokio::test]
async fn serves_assets_from_garcon_web_build_dir_when_it_is_set() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let build = root.path().join("custom-build");
            fs::create_dir_all(build.join("_app")).await.unwrap();
            fs::write(
                build.join("_app/version.json"),
                "{\"version\":\"override\"}\n",
            )
            .await
            .unwrap();
            let mut config = parse_server_config(
                &[
                    "--port=0".into(),
                    "--bind-address=127.0.0.1".into(),
                    format!("--config-dir={}", root.path().join("config").display()),
                    format!(
                        "--workspace-dir={}",
                        root.path().join("workspace").display()
                    ),
                ],
                &ConfigEnvironment {
                    variables: &BTreeMap::from([(
                        "GARCON_WEB_BUILD_DIR".into(),
                        build.to_str().unwrap().into(),
                    )]),
                    server_root: "/fixture",
                    process_home: "/fixture/home",
                },
            )
            .unwrap();
            config.auth_disabled = true;
            let server = Controller::start_without_local(config).await.unwrap();
            let response = timeout(
                Duration::from_secs(4),
                request(
                    client_addr(&server),
                    "GET",
                    "/_app/version.json",
                    Value::Null,
                ),
            )
            .await;
            server.shutdown().await.unwrap();
            assert_eq!(response.unwrap(), (200, json!({"version":"override"})));
        })
        .await;
}

async fn start_controller(
    root: &Path,
    local: Rc<dyn garcon_interface::execution_runtime::ExecutionRuntimeApi>,
) -> Controller {
    let mut config = catalog_config(root);
    config.auth_disabled = true;
    Controller::start(config, local).await.unwrap()
}

fn catalog_config(root: &Path) -> ServerConfig {
    let arguments = [
        "--port=0".into(),
        "--bind-address=127.0.0.1".into(),
        format!("--config-dir={}", root.join("config").display()),
        format!("--workspace-dir={}", root.join("workspace").display()),
    ];
    parse_server_config(
        &arguments,
        &ConfigEnvironment {
            variables: &BTreeMap::new(),
            server_root: "/fixture",
            process_home: "/fixture/home",
        },
    )
    .unwrap()
}

pub(super) fn client_addr(controller: &Controller) -> SocketAddr {
    ([127, 0, 0, 1], controller.address.port()).into()
}

pub(super) async fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    payload: Value,
) -> (u16, Value) {
    let (status, _, body) = request_with_headers(address, method, path, payload, "").await;
    (status, body)
}

async fn request_with_headers(
    address: SocketAddr,
    method: &str,
    path: &str,
    payload: Value,
    extra: &str,
) -> (u16, String, Value) {
    let (status, header, body) = exchange_http(address, method, path, payload, extra).await;
    let body = if body.is_empty() {
        Value::Null
    } else {
        garcon_js::json::from_str(&body).unwrap()
    };
    (status, header, body)
}

async fn exchange_http(
    address: SocketAddr,
    method: &str,
    path: &str,
    payload: Value,
    extra: &str,
) -> (u16, String, String) {
    let mut connection = TcpStream::connect(address).await.unwrap();
    let (content_type, body) = if payload.is_null() {
        ("", String::new())
    } else {
        ("Content-Type: application/json\r\n", payload.to_string())
    };
    connection.write_all(format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{content_type}{extra}Content-Length: {}\r\n\r\n{body}", body.len(),
    ).as_bytes()).await.unwrap();
    let mut wire = String::new();
    connection.read_to_string(&mut wire).await.unwrap();
    let (header, body) = wire.split_once("\r\n\r\n").unwrap();
    let status = header
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, header.to_owned(), body.to_owned())
}

pub(super) async fn subscription(address: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101 "));

    // Hyper sends 101 before the socket task registers the peer for broadcasts.
    ping(&mut stream, "catalog-ready").await;
    let ServerWsMessage::Session(SessionWsMessage::WsPong(pong)) =
        next_event(&mut stream, &[EventKey::WsPong]).await
    else {
        panic!("expected catalog subscription readiness pong");
    };
    assert_eq!(pong.client_request_id, "catalog-ready");
    stream
}

pub(super) async fn ping(stream: &mut TcpStream, id: &str) {
    let payload = json!({"type":"ws-ping","clientRequestId":id}).to_string();
    let mask = [1, 2, 3, 4];
    let mut ping = vec![0x81, 0x80 | u8::try_from(payload.len()).unwrap()];
    ping.extend(mask);
    ping.extend(
        payload
            .as_bytes()
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ mask[index % 4]),
    );
    stream.write_all(&ping).await.unwrap();
}

async fn event(socket: &mut TcpStream) -> ServerWsMessage {
    assert_eq!(socket.read_u8().await.unwrap(), 0x81);
    let size = match socket.read_u8().await.unwrap() {
        126 => usize::from(socket.read_u16().await.unwrap()),
        size @ 0..=125 => usize::from(size),
        _ => panic!("expected a small catalog event"),
    };
    let mut frame = vec![0; size];
    socket.read_exact(&mut frame).await.unwrap();
    let value = garcon_js::json::parse(std::str::from_utf8(&frame).unwrap()).unwrap();
    parse_server_ws_message(&value).unwrap().unwrap()
}

pub(super) async fn next_event(socket: &mut TcpStream, keys: &[EventKey]) -> ServerWsMessage {
    loop {
        let received = event(socket).await;
        if keys.contains(&received.event_key()) {
            return received;
        }
    }
}

pub(super) async fn read_json(path: &Path) -> Value {
    garcon_js::json::from_slice(&fs::read(path).await.unwrap()).unwrap()
}

#[tokio::test]
async fn broadcasts_each_snippet_and_preamble_catalog_mutation() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let controller = controller(root.path()).await;
        let address = client_addr(&controller);
        timeout(Duration::from_secs(10), async {
            let mut socket = subscription(address).await;
            let mut snippet_id = Value::Null;
            for (method, expected_reason, revision, payload) in [
                ("POST", "created", 0, json!({"snippet": {"shortName":"catalog-test","template":"First","defaultArguments":""}})),
                ("PUT", "updated", 1, json!({"snippet": {"shortName":"catalog-test","template":"Changed","defaultArguments":""}})),
                ("DELETE", "removed", 2, json!({})),
            ] {
                let mut payload = payload;
                payload["expectedRevision"] = json!(revision);
                if method != "POST" {
                    payload["id"] = snippet_id.clone();
                }
                let (status, reply) = request(address, method, "/api/v1/snippets", payload).await;
                assert_eq!(status, if method == "POST" { 201 } else { 200 }, "{reply}");
                if method == "POST" {
                    snippet_id = reply["snapshot"]["snippets"][0]["id"].clone();
                    assert!(snippet_id.is_string());
                }
                let ServerWsMessage::SnippetsInvalidated(notice) = next_event(&mut socket, CATALOG_INVALIDATIONS).await else {
                    panic!("expected snippet invalidation after {method}");
                };
                assert_eq!(serde_json::to_value(notice.reason).unwrap(), expected_reason);
                let disk = read_json(&workspace.join("snippets.json")).await;
                assert_eq!(disk["revision"], revision + 1);
                assert_eq!(disk["snippets"], reply["snapshot"]["snippets"]);
            }

            let (status, current) = request(address, "GET", "/api/v1/preambles", Value::Null).await;
            assert_eq!(status, 200, "{current}");
            let mut revision = current["revision"].as_u64().unwrap();
            let mut preamble_ids: Vec<_> = current["preambles"].as_array().unwrap().iter()
                .map(|preamble| preamble["id"].clone()).collect();
            let mut id = Value::Null;
            let definition = |content| json!({"enabled":false,"title":"Catalog test","content":content,"scope":{"type":"global"}});
            for (method, path, expected_reason) in [
                ("POST", "/api/v1/preambles", "created"),
                ("PUT", "/api/v1/preambles", "updated"),
                ("PUT", "/api/v1/preambles/reorder", "reordered"),
                ("DELETE", "/api/v1/preambles", "removed"),
            ] {
                let mut payload = match expected_reason {
                    "created" => json!({"preamble": definition("First")}),
                    "updated" => json!({"id": id, "preamble": definition("Changed")}),
                    "reordered" => {
                        preamble_ids.insert(0, id.clone());
                        json!({"orderedPreambleIds": preamble_ids})
                    }
                    "removed" => json!({"id": id}),
                    _ => unreachable!(),
                };
                payload["expectedRevision"] = json!(revision);
                let (status, reply) = request(address, method, path, payload).await;
                assert_eq!(status, if method == "POST" { 201 } else { 200 }, "{reply}");
                if method == "POST" {
                    id = reply["snapshot"]["preambles"].as_array().unwrap().iter()
                        .find(|entry| entry["title"] == "Catalog test").unwrap()["id"].clone();
                    assert!(id.is_string());
                }
                let ServerWsMessage::PreamblesInvalidated(notice) = next_event(&mut socket, CATALOG_INVALIDATIONS).await else {
                    panic!("expected preamble invalidation after {method} {path}");
                };
                assert_eq!(serde_json::to_value(notice.reason).unwrap(), expected_reason);
                revision += 1;
                let disk = read_json(&workspace.join("preambles.json")).await;
                assert_eq!(disk["revision"], revision);
                assert_eq!(disk["preambles"], reply["snapshot"]["preambles"]);
            }
        }).await.unwrap();
        controller.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn surfaces_typed_partial_failures_with_committed_state() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).await.unwrap();
            fs::write(
                workspace.join("workspace-version.json"),
                r#"{"version":10}"#,
            )
            .await
            .unwrap();
            fs::write(
                workspace.join("api-provider-assignments.json"),
                r#"{"version":1,"revision":0,"assignments":{}}"#,
            )
            .await
            .unwrap();
            fs::write(
                workspace.join("chats.json"),
                serde_json::to_vec(&json!({
                    "version": 6, "sessions": {(CHAT): {
                        "agentId": "claude", "agentSessionId": null, "nativeSession": null,
                        "agentOwnershipEpoch": "fixture-epoch", "agentSettingsById": {},
                        "projectPath": root.path(),
                        "tags": [], "model": "", "apiProviderId": null, "modelEndpointId": null,
                        "modelProtocol": null, "lastReadAt": null, "permissionMode": "default",
                        "thinkingMode": "none", "carryOverSegments": [], "nativeSeedReceipt": null,
                        "carryOverMigrationQuarantine": null, "pendingPreambleBoundary": null,
                        "preambleSelection": {"revision": 0, "orderedPreambleIds": []},
                        "parentChatId": null, "lineage": null,
                    }}
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let store = TranscriptLedgerStore::new(
                &workspace.join("transcript-ledgers").to_string_lossy(),
                Default::default(),
            )
            .unwrap();
            store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(
                            transcript_view_id("22222222-2222-4222-8222-222222222222").unwrap(),
                        ),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            store.close().unwrap();
            let controller = controller(root.path()).await;
            let address = client_addr(&controller);
            timeout(Duration::from_secs(10), async {
                let path = "/api/v1/chats/preambles";
                let target_path = format!("{path}?chatId={CHAT}");
                let (status, target) = request(address, "GET", &target_path, Value::Null).await;
                assert_eq!(status, 200, "{target}");
                let database = workspace
                    .join("transcript-ledgers")
                    .join(CHAT)
                    .join("ledger.sqlite");
                let db = rusqlite::Connection::open(database).unwrap();
                db.execute_batch(
                    "CREATE TRIGGER fixture_refuse_notice BEFORE INSERT ON transcript_rows
                 BEGIN SELECT RAISE(ABORT, 'synthetic notice failure'); END;",
                )
                .unwrap();
                drop(db);
                let (status, body) = request(
                    address,
                    "PUT",
                    path,
                    json!({
                        "chatId": CHAT,
                        "transcriptViewId": target["transcriptViewId"],
                        "clientRequestId": "fixture-request",
                        "clientMessageId": "fixture-message",
                        "expectedRevision": 0,
                        "orderedPreambleIds": [PREAMBLE],
                    }),
                )
                .await;
                assert_eq!(status, 503, "{body}");
                let failure: PreambleSelectionPartialErrorBody =
                    garcon_js::json::from_str(&body.to_string()).unwrap();
                assert!(!failure.success);
                assert!(!failure.retryable);
                assert_eq!(
                    failure.error_code,
                    PreambleSelectionPartialErrorCode::NoticeFailed
                );
                assert_eq!(
                    failure.selection_committed,
                    PreambleSelectionCommittedState::Committed
                );
                let selection = json!({"revision": 1, "orderedPreambleIds": [PREAMBLE]});
                assert_eq!(serde_json::to_value(failure.selection).unwrap(), selection);
                let disk = read_json(&workspace.join("chats.json")).await;
                assert_eq!(disk["sessions"][CHAT]["preambleSelection"], selection);
            })
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}
