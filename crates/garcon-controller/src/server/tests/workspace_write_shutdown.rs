use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use garcon_base::{
    json_file_store::testing::{RenameGate, hold_rename},
    workspace_lease::WORKSPACE_LOCK_NAME,
};
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

use super::{
    Controller, SHUTDOWN_TIMEOUT, TEST_SHUTDOWN_TIMEOUT, add_controller_chat, cli_endpoint, config,
};

const CHAT: &str = "1787000000000001";
const PARENT: &str = "1787000000000002";

#[tokio::test]
async fn every_workspace_route_has_an_admission_disposition() {
    LocalSet::new()
        .run_until(async {
            let (root, _, mut controller) = start_with_http_chats(&[]).await;
            // Both listeners use the inventoried application routes. The private listener's
            // own read-only context is not a workspace route and refuses requests at quiesce.
            let inventory = std::mem::take(&mut controller.resources.test.workspace_route_inventory);
            let observed: std::collections::BTreeSet<_> = inventory
                .iter()
                .filter(|(_, writing)| !writing)
                .map(|(route, _)| route.as_str())
                .collect();
            let read_only = include_str!("workspace_read_only_routes.txt");
            let expected: std::collections::BTreeSet<_> = read_only
                .lines()
                .map(|row| {
                    let (route, reason) =
                        row.split_once(" | ").expect("route with read-only reason");
                    assert!(!reason.trim().is_empty(), "{route}");
                    route
                })
                .collect();
            let endpoint = cli_endpoint(Path::new(&config(root.path()).config_dir)).await;
            let mut stream = endpoint.connect(None).await.unwrap().stream;
            controller.shutting_down.set(true);
            stream.write_all(b"GET /api/v1/cli/context HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
            let mut response = String::new();
            timeout(TEST_SHUTDOWN_TIMEOUT, stream.read_to_string(&mut response)).await.unwrap().unwrap();
            assert_shutdown_reply(&response);
            drop(stream);
            controller.shutdown().await.unwrap();
            let missing = observed.difference(&expected).copied().collect::<Vec<_>>();
            let obsolete = expected.difference(&observed).copied().collect::<Vec<_>>();
            assert!(
                missing.is_empty() && obsolete.is_empty(),
                "Unclassified routes:\n{}\nObsolete read-only entries:\n{}",
                missing.join("\n"),
                obsolete.join("\n")
            );
        })
        .await;
}

#[tokio::test]
async fn mounts_every_canonical_browser_route() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let mounted: std::collections::BTreeSet<_> = controller
                .resources
                .test
                .workspace_route_inventory
                .iter()
                .map(|(route, _)| route.as_str())
                .collect();
            let missing: Vec<_> =
                include_str!("../../../../garcon-http/tests/fixtures/http-route-inventory.txt")
                    .lines()
                    .filter(|route| !mounted.contains(route))
                    .collect();
            controller.shutdown().await.unwrap();
            assert!(missing.is_empty(), "missing canonical routes: {missing:?}");
        })
        .await;
}

pub(super) async fn start_with_http_chats(
    chats: &[&str],
) -> (tempfile::TempDir, PathBuf, Controller) {
    let root = tempfile::tempdir().unwrap();
    let mut config = config(root.path());
    config.auth_disabled = true;
    let controller = Controller::start_without_local(config).await.unwrap();
    // Store paths come from the lease's real path, not the configured spelling.
    let workspace = controller.lease.workspace_dir().to_owned();
    for chat in chats {
        add_controller_chat(&controller, chat);
    }
    (root, workspace, controller)
}

pub(super) async fn wait_for_held_rename(client: &mut TcpStream, rename: &mut RenameGate) {
    let mut response = String::new();
    tokio::select! {
        biased;
        entered = &mut rename.entered => entered.unwrap(),
        result = client.read_to_string(&mut response) => {
            panic!("request ended before entering the held rename: {result:?}\n{response}");
        }
    }
}

async fn assert_late_body_is_refused(method: &str, path: &str, body: Value) {
    assert_late_body_is_refused_at(method, path, body, true).await;
}

async fn assert_late_body_is_refused_at(method: &str, path: &str, body: Value, dispose: bool) {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, controller) = start_with_http_chats(&[CHAT, PARENT]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let stream = TcpStream::connect(address).await.unwrap();
            let head = format!("{method} /fixture/api/v1{path} HTTP/1.1\r\nHost: localhost\r\n");
            assert_late_body_at_listener(controller, workspace, stream, head, body, dispose).await;
        })
        .await;
}

fn assert_shutdown_reply(response: &str) {
    assert!(response.starts_with("HTTP/1.1 503 "), "{response}");
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        garcon_js::json::parse(body).unwrap()["errorCode"],
        "SERVER_SHUTTING_DOWN"
    );
}

async fn assert_late_body_at_listener(
    mut controller: Controller,
    workspace: PathBuf,
    stream: impl AsyncRead + AsyncWrite + Unpin,
    head: String,
    body: Value,
    dispose: bool,
) {
    let body = body.to_string();
    let mut client = BufReader::new(stream);
    client
        .write_all(
            format!(
                "{head}Content-Type: application/json\r\nContent-Length: {}\r\n\
         Expect: 100-continue\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    // Hyper sends Continue only after the admitted handler polls the body.
    let mut header = String::new();
    client.read_line(&mut header).await.unwrap();
    client.read_line(&mut header).await.unwrap();
    assert_eq!(header, "HTTP/1.1 100 Continue\r\n\r\n");

    // Keep the listener running for a request admitted before quiesce.
    let registry = controller.chats().registry();
    registry.flush().await.unwrap();
    controller.shutting_down.set(true);
    let surface = controller.resources.chats.take().unwrap();
    let quiesced = surface.quiesce_execution();
    let surface = if dispose {
        surface.dispose(quiesced).await.unwrap();
        None
    } else {
        Some((surface, quiesced))
    };
    let chats_file = workspace.join("chats.json");
    let settings_file = workspace.join("project-settings.json");
    let chats_before = tokio::fs::read(&chats_file).await.unwrap();
    let settings_before = tokio::fs::read(&settings_file).await.ok();

    client.write_all(body.as_bytes()).await.unwrap();
    let mut response = String::new();
    client.read_to_string(&mut response).await.unwrap();
    if let Some((surface, quiesced)) = surface {
        surface.dispose(quiesced).await.unwrap();
    }
    controller.shutdown().await.unwrap();

    assert_shutdown_reply(&response);
    assert_eq!(tokio::fs::read(chats_file).await.unwrap(), chats_before);
    assert_eq!(tokio::fs::read(settings_file).await.ok(), settings_before);
    assert!(
        registry
            .get_chat(CHAT)
            .unwrap()
            .last_read_at
            .as_option()
            .is_none()
    );
    assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
}

#[tokio::test]
async fn shutdown_refuses_read_body_released_after_quiesce() {
    assert_late_body_is_refused_at(
        "POST",
        "/chats/read",
        json!({"entries": [{"chatId": CHAT}]}),
        false,
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_read_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "POST",
        "/chats/read",
        json!({"entries": [{"chatId": CHAT}]}),
    )
    .await;
}

async fn assert_parked_write_keeps_lease(
    path: &str,
    body: Value,
    file: &str,
    closed_phase: &str,
    timeout_error: &str,
) {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, controller) = start_with_http_chats(&[]).await;
            let file = workspace.join(file);
            let mut rename = hold_rename(&file, 0);
            let body = body.to_string();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut client = TcpStream::connect(address).await.unwrap();
            client
                .write_all(
                    format!(
                        "POST /fixture/api/v1{path} HTTP/1.1\r\nHost: localhost\r\n\
                         Content-Type: application/json\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            wait_for_held_rename(&mut client, &mut rename).await;
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let closed = controller.resources.test.closed.clone();
            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let mut shutdown = Box::pin(controller.shutdown());
            tokio::time::pause();
            let premature = timeout(SHUTDOWN_TIMEOUT * 6, &mut shutdown).await;
            tokio::time::resume();
            let lease_held = lock.exists();
            let drain_finished = closed.borrow().contains(&closed_phase);
            rename.release.send(Ok(())).unwrap();
            assert!(
                premature.is_err(),
                "shutdown completed under a held rename: {premature:?}"
            );
            assert!(
                drain_finished,
                "shutdown never reached the {closed_phase} deadline"
            );
            assert!(lease_held, "the workspace was reusable before the rename");
            assert_eq!(shutdown.await.unwrap_err().to_string(), timeout_error);
            assert!(!lock.exists());
            let saved = tokio::fs::read_to_string(&file).await.unwrap();
            assert!(saved.contains("Synthetic held write"), "{saved}");
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_lease_under_a_parked_folder_rename() {
    assert_parked_write_keeps_lease(
        "/app/folders",
        json!({"name": "Synthetic held write"}),
        "project-settings.json",
        "chat settings",
        "server: chat settings drain timed out",
    )
    .await;
}

#[tokio::test]
async fn shutdown_keeps_the_lease_under_a_parked_board_rename() {
    assert_parked_write_keeps_lease(
        "/chat-boards",
        json!({"name": "Synthetic held write", "expectedRevision": 0}),
        "chat-boards.json",
        "boards",
        "server: board drain timed out",
    )
    .await;
}

#[tokio::test]
async fn disposed_search_rebuild_cannot_delete_the_index() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, mut controller) = start_with_http_chats(&[]).await;
            let surface = controller.resources.chats.take().unwrap();
            let coordinator = surface.search_settings();
            coordinator
                .set_enabled(true, Default::default())
                .await
                .unwrap();
            let quiesced = surface.quiesce_execution();
            surface.dispose(quiesced).await.unwrap();
            let marker = workspace
                .join("transcript-search")
                .join("synthetic-index-marker");
            tokio::fs::write(&marker, "retained").await.unwrap();
            assert!(coordinator.rebuild().await.is_err());
            controller.shutdown().await.unwrap();
            assert_eq!(
                tokio::fs::read_to_string(&marker).await.unwrap(),
                "retained"
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_refuses_tag_body_released_after_chat_disposal() {
    let body = json!({"chatId": CHAT, "tags": ["late"]});
    assert_late_body_is_refused("PUT", "/chats/tags", body.clone()).await;
    LocalSet::new().run_until(async {
        let (root, workspace, controller) = start_with_http_chats(&[CHAT, PARENT]).await;
        let endpoint = cli_endpoint(Path::new(&config(root.path()).config_dir)).await;
        let stream = endpoint.connect(None).await.unwrap().stream;
        let head = format!("PUT /api/v1/chats/tags HTTP/1.1\r\nHost: localhost\r\n{CLI_SERVER_INSTANCE_HEADER}: {}\r\n", controller.instance_id);
        timeout(TEST_SHUTDOWN_TIMEOUT, assert_late_body_at_listener(controller, workspace, stream, head, body, true)).await.unwrap();
    }).await;
}

#[tokio::test]
async fn shutdown_refuses_parent_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/chats/parent",
        json!({"chatId": CHAT, "parentChatId": PARENT}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_delete_body_released_after_chat_disposal() {
    assert_late_body_is_refused("DELETE", "/chats", json!({"chatId": CHAT})).await;
}

#[tokio::test]
async fn shutdown_refuses_order_toggle_body_released_after_chat_disposal() {
    assert_late_body_is_refused("POST", "/chats/pin", json!({"chatId": CHAT})).await;
}

#[tokio::test]
async fn shutdown_refuses_order_state_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/chats/pin",
        json!({"chatId": CHAT, "isPinned": true}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_session_name_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/app/session-name",
        json!({"chatId": CHAT, "title": "Late title"}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_app_settings_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/app/settings",
        json!({"paths": {"lastDir": "/late"}}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_keeps_the_sealed_listener_answering_while_a_held_write_delays_chat_disposal() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, controller) = start_with_http_chats(&[CHAT, PARENT]).await;
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let closed = controller.resources.test.closed.clone();
            let http_stop = controller.listener.stop.clone();
            let mut rename = hold_rename(&workspace.join("chats.json"), 0);
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut admitted = TcpStream::connect(address).await.unwrap();
            let body = json!({"chatId": CHAT, "parentChatId": PARENT}).to_string();
            admitted
                .write_all(
                    format!(
                        "PUT /fixture/api/v1/chats/parent HTTP/1.1\r\nHost: localhost\r\n\
                         Content-Type: application/json\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            wait_for_held_rename(&mut admitted, &mut rename).await;

            let shutdown = tokio::task::spawn_local(controller.shutdown());
            // Executor change cleanup is the last phase before chat disposal, which
            // the held rename now blocks.
            timeout(TEST_SHUTDOWN_TIMEOUT, async {
                while !closed.borrow().contains(&"executor_changes") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                !http_stop.is_cancelled(),
                "the listener stopped before chat disposal"
            );
            let mut late = TcpStream::connect(address)
                .await
                .expect("the listener must stay bound while chat disposal drains");
            late.write_all(
                format!(
                    "PUT /fixture/api/v1/chats/parent HTTP/1.1\r\nHost: localhost\r\n\
                     Content-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            let mut response = String::new();
            timeout(TEST_SHUTDOWN_TIMEOUT, late.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            assert_shutdown_reply(&response);
            assert!(!closed.borrow().contains(&"chats"));
            assert!(lock.exists());

            rename.release.send(Ok(())).unwrap();
            let mut reply = String::new();
            let _ = admitted.read_to_string(&mut reply).await;
            timeout(TEST_SHUTDOWN_TIMEOUT, shutdown)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let saved: Value = garcon_js::json::from_slice(
                &tokio::fs::read(workspace.join("chats.json")).await.unwrap(),
            )
            .unwrap();
            assert_eq!(saved["sessions"][CHAT]["parentChatId"], PARENT);
            let closed = closed.borrow();
            let at = |name| closed.iter().position(|phase| *phase == name).unwrap();
            assert!(at("chats") < at("listener"), "{closed:?}");
            assert!(!lock.exists());
        })
        .await;
}

#[tokio::test]
async fn shutdown_joins_transcript_rendering_after_the_listener_drains() {
    use garcon_chats::transcript_export::{
        TranscriptExportChatMetadata, TranscriptExportDocumentRequest,
    };
    use garcon_contract::{chat_export_contracts::TranscriptExportFormat, chat_id::ChatId};

    let export = || TranscriptExportDocumentRequest {
        chat: TranscriptExportChatMetadata {
            id: ChatId::parse_str(CHAT).unwrap(),
            title: "Synthetic export".into(),
            agent_id: "codex".into(),
            model: None,
        },
        transcript_view_id: "synthetic-view".into(),
        last_ordinal: 0,
        generated_at: "2026-01-01T00:00:00.000Z".into(),
        format: TranscriptExportFormat::Markdown,
        exclusions: Vec::new(),
    };
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, mut controller) = start_with_http_chats(&[]).await;
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let closed = controller.resources.test.closed.clone();
            let rendering = controller.chats().transcript_rendering_for_test();
            // Hold the real web listener open past chat disposal, as connections it
            // admitted would while they finish.
            let http_stop = std::mem::take(&mut controller.listener.stop);
            let shutdown = tokio::task::spawn_local(controller.shutdown());
            timeout(TEST_SHUTDOWN_TIMEOUT, async {
                while !closed.borrow().contains(&"chats") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let rendered = rendering
                .render_transcript_export(export(), Vec::new(), None)
                .await;
            assert!(
                rendered.is_ok(),
                "rendering closed before the listener drained: {rendered:?}"
            );
            assert!(!closed.borrow().contains(&"transcript rendering"));
            assert!(lock.exists());

            http_stop.cancel();
            timeout(TEST_SHUTDOWN_TIMEOUT, shutdown)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(
                rendering
                    .render_transcript_export(export(), Vec::new(), None)
                    .await
                    .is_err()
            );
            let closed = closed.borrow();
            let at = |name| closed.iter().position(|phase| *phase == name).unwrap();
            assert!(at("chats") < at("listener"), "{closed:?}");
            assert!(at("listener") < at("transcript rendering"), "{closed:?}");
            assert!(
                at("cli listener") < at("transcript rendering"),
                "{closed:?}"
            );
            for later in ["workspace writes drain", "features", "tickets"] {
                assert!(at("transcript rendering") < at(later), "{closed:?}");
            }
            assert!(!lock.exists());
        })
        .await;
}
