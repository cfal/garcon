use std::{net::SocketAddr, path::Path, path::PathBuf, rc::Rc, time::Duration};

use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;
use garcon_js::json::parse;
use garcon_stores::telegram_settings_store::testing::WriteGate;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
    time::Instant,
};

use super::{Controller, ControllerOptions, SHUTDOWN_TIMEOUT, StartupStores, config, for_test};
use crate::telegram::testing::{TelegramScript, scripted};

const TOKEN: &str = r#"{"botToken":"123:token","expectedRevision":0}"#;
const LINK: &str = "/app/telegram/recipient/link?expectedRevision=1";

impl StartupStores for Rc<WriteGate> {
    async fn telegram(
        &mut self,
        directory: &Path,
        clock: Rc<dyn garcon_js::Clock>,
    ) -> Result<
        garcon_stores::telegram_settings_store::TelegramSettingsStore,
        Box<dyn std::error::Error>,
    > {
        Ok(garcon_stores::telegram_settings_store::testing::open_gated(
            directory,
            clock,
            self.clone(),
        )
        .await?)
    }
}

struct Running {
    controller: Controller,
    address: SocketAddr,
    notifications: PathBuf,
    lock: PathBuf,
}

async fn start(
    root: &Path,
    script: Rc<TelegramScript>,
    settings_writes: Option<Rc<WriteGate>>,
) -> Running {
    script.answer(
        "getMe",
        json!({"id": 123, "username": "Garcon_bot", "first_name": "Garcon"}),
    );
    let mut server = config(root);
    server.auth_disabled = true;
    let mut options = for_test(ControllerOptions::without_local(server));
    options.telegram_transport = Some(scripted(script));
    let controller = match settings_writes {
        Some(gate) => Controller::start_with_stores(options, gate).await,
        None => Controller::start_with(options).await,
    }
    .unwrap();
    Running {
        address: SocketAddr::from(([127, 0, 0, 1], controller.address.port())),
        notifications: root.join("config").join("notifications.json"),
        lock: root.join("workspace").join(WORKSPACE_LOCK_NAME),
        controller,
    }
}

async fn send(address: SocketAddr, method: &str, path: &str, body: &str, close: bool) -> TcpStream {
    let mut socket = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} /fixture/api/v1{path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: {}\r\n\r\n{body}",
        body.len(),
        if close { "close" } else { "keep-alive" }
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket
}

async fn exchange(address: SocketAddr, method: &str, path: &str, body: &str) -> String {
    let mut socket = send(address, method, path, body, true).await;
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

fn resolve_path(notifications: &Path) -> String {
    let stored = parse(&std::fs::read_to_string(notifications).unwrap()).unwrap();
    let link = stored["telegram"]["pendingLinkId"]
        .as_str()
        .unwrap()
        .to_owned();
    format!("/app/telegram/recipient/resolve?linkId={link}")
}

async fn begin_link(address: SocketAddr) -> String {
    let stored = exchange(address, "PUT", "/app/telegram/token", TOKEN).await;
    assert!(stored.starts_with("HTTP/1.1 200 "), "{stored}");
    let linked = exchange(address, "POST", LINK, "").await;
    assert!(linked.starts_with("HTTP/1.1 200 "), "{linked}");
    let link = parse(linked.split_once("\r\n\r\n").unwrap().1).unwrap()["linkUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    link[link.find("start=").unwrap() + "start=".len()..].to_owned()
}

fn start_update(code: &str) -> serde_json::Value {
    json!([{
        "update_id": 7,
        "message": {
            "text": format!("/start {code}"),
            "chat": {"id": 4242, "type": "private"},
            "from": {"username": "Someone"},
        },
    }])
}

async fn parked(address: SocketAddr, method: &str, path: &str) -> TcpStream {
    send(address, method, path, "", false).await
}

#[tokio::test]
async fn shutdown_ends_a_parked_link_poll_inside_the_bound_and_writes_nothing_afterwards() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let script = Rc::new(TelegramScript::default());
            let mut hold = script.hold("getUpdates");
            let Running {
                controller,
                address,
                notifications,
                lock,
            } = start(root.path(), Rc::clone(&script), None).await;
            let code = begin_link(address).await;
            let before = tokio::fs::read(&notifications).await.unwrap();

            let client = parked(address, "POST", &resolve_path(&notifications)).await;
            tokio::time::timeout(Duration::from_secs(3), &mut hold.reached)
                .await
                .unwrap()
                .unwrap();

            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            tokio::time::pause();
            let started = Instant::now();
            let shutdown = controller.shutdown().await;
            let elapsed = started.elapsed();
            tokio::time::resume();
            shutdown.unwrap();
            assert!(
                elapsed < SHUTDOWN_TIMEOUT,
                "shutdown took {elapsed:?}: a parked Telegram poll outlived the listener",
            );
            drop(client);
            assert_eq!(
                script.dropped("getUpdates"),
                1,
                "shutdown ends the poll that was in flight"
            );
            assert!(!lock.exists());

            script.answer("getUpdates", start_update(&code));
            hold.release();
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(tokio::fs::read(&notifications).await.unwrap(), before);
        })
        .await;
}

#[tokio::test]
async fn shutdown_drains_an_admitted_telegram_write_before_releasing_the_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let script = Rc::new(TelegramScript::default());
            let gate = Rc::new(WriteGate::default());
            let Running {
                controller,
                address,
                notifications,
                lock,
            } = start(root.path(), Rc::clone(&script), Some(Rc::clone(&gate))).await;
            let code = begin_link(address).await;
            script.answer("getUpdates", start_update(&code));

            let mut hold = gate.hold_next_write();
            let client = parked(address, "POST", &resolve_path(&notifications)).await;
            tokio::time::timeout(Duration::from_secs(3), &mut hold.reached)
                .await
                .unwrap()
                .unwrap();

            let mut shutdown = Box::pin(controller.shutdown());
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut shutdown)
                    .await
                    .is_err(),
                "shutdown did not wait for the admitted write"
            );
            assert!(
                lock.exists(),
                "the lease was released under an admitted write"
            );
            hold.release();
            shutdown.await.unwrap();
            let stored = parse(&tokio::fs::read_to_string(&notifications).await.unwrap()).unwrap();
            assert_eq!(stored["telegram"]["chatId"], "4242");
            assert!(!lock.exists());
            drop(client);
        })
        .await;
}
