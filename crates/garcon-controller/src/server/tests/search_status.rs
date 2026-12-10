use std::{
    future::Future,
    io::{Read, Write},
    net::{SocketAddr, TcpStream as BlockingSocket},
    path::PathBuf,
    sync::mpsc::{RecvTimeoutError, SyncSender},
    task::Poll,
    time::Duration,
};

use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_contract::{
    chat_search::{TranscriptSearchPhase, TranscriptSearchStatusV1},
    ws_events::{ServerWsMessage, TranscriptSearchStatusMessage, parse_server_ws_message},
};
use garcon_stores::{
    fault_points::TICKETS_AFTER_OPEN, pull_request_reviews::store::ReviewStoreTestOptions,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::LocalSet,
};

use super::config;
use crate::{
    config::ServerConfig,
    server::{Controller, ControllerTestHooks},
};

const SEARCH_STATUS: &str = TranscriptSearchStatusMessage::TYPE;
const PING: &[u8] = br#"{"type":"ws-ping","clientRequestId":"probe","sentAt":1}"#;

fn open_browser_socket(address: SocketAddr) -> BlockingSocket {
    let timeout = Duration::from_secs(3);
    let mut socket = BlockingSocket::connect_timeout(&address, timeout).unwrap();
    socket.set_read_timeout(Some(timeout)).unwrap();
    socket.set_write_timeout(Some(timeout)).unwrap();
    socket
        .write_all(
            b"GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    assert!(head.starts_with(b"HTTP/1.1 101 "));
    socket.set_nonblocking(true).unwrap();
    socket
}

async fn attach(address: SocketAddr) -> TcpStream {
    let socket = tokio::task::spawn_blocking(move || open_browser_socket(address))
        .await
        .unwrap();
    TcpStream::from_std(socket).unwrap()
}

async fn read_frame(socket: &mut TcpStream) -> (u8, Vec<u8>) {
    let opcode = socket.read_u8().await.unwrap();
    let length = match socket.read_u8().await.unwrap() {
        126 => usize::from(socket.read_u16().await.unwrap()),
        short @ 0..=125 => usize::from(short),
        other => panic!("unexpected WebSocket length byte: {other}"),
    };
    let mut payload = vec![0; length];
    socket.read_exact(&mut payload).await.unwrap();
    (opcode, payload)
}

async fn read_event(socket: &mut TcpStream, kind: &str) -> Value {
    loop {
        let (opcode, payload) = read_frame(socket).await;
        assert_eq!(opcode, 0x81);
        let event: Value = garcon_js::json::from_slice(&payload).unwrap();
        if event["type"] == kind {
            return event;
        }
    }
}

async fn read_search_status(socket: &mut TcpStream) -> TranscriptSearchStatusV1 {
    let event = read_event(socket, SEARCH_STATUS).await;
    let Some(ServerWsMessage::TranscriptSearchStatus(message)) =
        parse_server_ws_message(&event).unwrap()
    else {
        panic!("invalid transcript search status: {event}");
    };
    message.status().clone()
}

fn client_frame(payload: &[u8]) -> Vec<u8> {
    let key = [1, 2, 3, 4];
    let mut frame = vec![
        0x81,
        0x80 | u8::try_from(payload.len()).unwrap(),
        1,
        2,
        3,
        4,
    ];
    frame.extend(
        payload
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ key[index % 4]),
    );
    frame
}

async fn within_paused_time<V>(future: impl Future<Output = V>) -> Option<V> {
    tokio::pin!(future);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Poll::Ready(value) = futures::poll!(future.as_mut()) {
            return Some(value);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::advance(Duration::from_millis(50)).await;
    }
}

async fn quiet_window(mut socket: TcpStream) -> (bool, Value) {
    let repeated = tokio::time::timeout(
        Duration::from_secs(5),
        read_event(&mut socket, SEARCH_STATUS),
    )
    .await
    .is_ok();
    socket.write_all(&client_frame(PING)).await.unwrap();
    (repeated, read_event(&mut socket, "ws-pong").await)
}

#[tokio::test(start_paused = true)]
async fn broadcasts_initial_disabled_transcript_search_status_to_browser_sockets() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;

            let (address, target) = oneshot::channel();
            let socket = tokio::task::spawn_blocking(move || {
                open_browser_socket(target.blocking_recv().unwrap())
            });
            let controller = Controller::start_for_test(config).await.unwrap();
            address
                .send(SocketAddr::from((
                    [127, 0, 0, 1],
                    controller.address.port(),
                )))
                .unwrap();
            let mut socket = TcpStream::from_std(socket.await.unwrap()).unwrap();
            tokio::time::resume();

            let status =
                tokio::time::timeout(Duration::from_secs(3), read_search_status(&mut socket))
                    .await
                    .expect("startup publishes the disabled transcript search status");
            assert_eq!(status.phase, TranscriptSearchPhase::Disabled);
            assert_eq!(status.chats.total, 0);
            assert_ne!(status.updated_at, "1970-01-01T00:00:00.000Z");
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn sends_the_startup_status_only_to_sockets_attached_before_its_publication() {
    assert_startup_status_order(None).await;
}

#[tokio::test(start_paused = true)]
async fn a_held_ticket_open_cannot_consume_the_startup_search_publication() {
    assert_startup_status_order(Some(HeldDatabase::Tickets)).await;
}

#[tokio::test(start_paused = true)]
async fn a_held_review_open_cannot_consume_the_startup_search_publication() {
    assert_startup_status_order(Some(HeldDatabase::Reviews)).await;
}

enum HeldDatabase {
    Tickets,
    Reviews,
}

enum HeldOpen {
    Gate(Gate),
    Hook {
        opened: oneshot::Receiver<()>,
        release: SyncSender<()>,
    },
}

enum HeldOpenRelease {
    Gate(GateReleaser),
    Hook(SyncSender<()>),
}

impl HeldOpenRelease {
    fn release(&self) {
        match self {
            Self::Gate(releaser) => releaser.release(),
            Self::Hook(release) => {
                let _ = release.try_send(());
            }
        }
    }
}

impl HeldOpen {
    fn releaser(&self) -> HeldOpenRelease {
        match self {
            Self::Gate(gate) => HeldOpenRelease::Gate(gate.releaser()),
            Self::Hook { release, .. } => HeldOpenRelease::Hook(release.clone()),
        }
    }

    async fn entered(&mut self) {
        match self {
            Self::Gate(gate) => gate.entered().await,
            Self::Hook { opened, .. } => opened.await.unwrap(),
        }
    }

    fn release(self) {
        match self {
            Self::Gate(gate) => gate.release(),
            Self::Hook { release, .. } => release.send(()).unwrap(),
        }
    }
}

async fn start_with_held_database_open(
    config: ServerConfig,
    database: HeldDatabase,
) -> (Controller, TcpStream) {
    let bound = Duration::from_secs(10);
    let mut hooks = ControllerTestHooks::default();
    let mut held = match database {
        HeldDatabase::Tickets => {
            let workspace = PathBuf::from(&config.workspace_dir);
            std::fs::create_dir_all(&workspace).unwrap();
            let database = realpath(&workspace).await.unwrap().join("tickets.sqlite");
            HeldOpen::Gate(test_fault::hold(TICKETS_AFTER_OPEN, &database))
        }
        HeldDatabase::Reviews => {
            let (opening, opened) = oneshot::channel();
            let (release, held) = std::sync::mpsc::sync_channel(1);
            hooks.review_store = ReviewStoreTestOptions {
                after_database_open: Some(Box::new(move || {
                    opening.send(()).map_err(|()| {
                        Box::<dyn std::error::Error>::from("the review open hold was abandoned")
                    })?;
                    held.recv_timeout(bound)
                        .map_err(Box::<dyn std::error::Error>::from)?;
                    Ok(())
                })),
                ..Default::default()
            };
            HeldOpen::Hook { opened, release }
        }
    };
    let (address, target) = oneshot::channel();
    let browser =
        tokio::task::spawn_blocking(move || open_browser_socket(target.blocking_recv().unwrap()));
    let mut startup =
        tokio::task::spawn_local(Controller::start_with_test_hooks(config, None, hooks));
    let (holding, waiting) = std::sync::mpsc::channel::<()>();
    let releaser = held.releaser();
    let mut watchdog = tokio::task::spawn_blocking(move || {
        let timed_out = waiting.recv_timeout(bound) == Err(RecvTimeoutError::Timeout);
        if timed_out {
            releaser.release();
        }
        timed_out
    });
    tokio::select! {
        biased;
        _ = &mut watchdog => panic!("the database open was not held within {bound:?}"),
        () = held.entered() => {
            drop(holding);
            assert!(
                !(&mut watchdog).await.unwrap(),
                "the database open was not held within {bound:?}"
            );
        }
        started = &mut startup => panic!(
            "controller startup ended before its database open was held (started: {})",
            matches!(started, Ok(Ok(_)))
        ),
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    held.release();
    let controller = startup.await.unwrap().unwrap();
    address
        .send(SocketAddr::from((
            [127, 0, 0, 1],
            controller.address.port(),
        )))
        .unwrap();
    let browser = TcpStream::from_std(browser.await.unwrap()).unwrap();
    (controller, browser)
}

async fn assert_startup_status_order(held_database: Option<HeldDatabase>) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let (controller, mut before) = if let Some(database) = held_database {
                start_with_held_database_open(config, database).await
            } else {
                let controller = Controller::start_for_test(config).await.unwrap();
                let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
                (controller, attach(address).await)
            };
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            tokio::time::advance(Duration::from_millis(300)).await;
            let status = within_paused_time(read_search_status(&mut before))
                .await
                .expect("a socket attached before the publication receives the startup status");
            let after = attach(address).await;
            let early = tokio::task::spawn_local(quiet_window(before));
            let late = tokio::task::spawn_local(quiet_window(after));
            for _ in 0..2 {
                tokio::task::yield_now().await;
            }
            for _ in 0..100 {
                tokio::time::advance(Duration::from_millis(50)).await;
                tokio::task::yield_now().await;
            }
            let (early_repeated, early_pong) = early.await.unwrap();
            let (late_repeated, late_pong) = late.await.unwrap();
            assert_eq!(early_pong["type"], "ws-pong");
            assert_eq!(late_pong["type"], "ws-pong");
            let native = json!({
                "before": status.phase,
                "beforeRepeats": early_repeated,
                "after": usize::from(late_repeated),
                "lateSocketPong": late_pong["clientRequestId"] == "probe",
            });
            controller.shutdown().await.unwrap();

            assert_eq!(
                native,
                json!({"before":"disabled","beforeRepeats":false,"after":0,"lateSocketPong":true})
            );
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_workspace_lease_while_the_search_index_is_not_released() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path());
            let workspace = config.workspace_dir.clone();
            let controller = Controller::start_without_local(config).await.unwrap();
            controller
                .chats()
                .search_index()
                .initialize(true)
                .await
                .unwrap();
            let _fault =
                garcon_base::panic_containment::test_fault::arm_times("search.close", usize::MAX);
            let error = controller.shutdown().await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "The transcript search index was not closed; the workspace lease is kept"
            );
            assert!(matches!(
                acquire_workspace_lease(
                    &workspace,
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        ..Default::default()
                    },
                )
                .await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
        })
        .await;
}
