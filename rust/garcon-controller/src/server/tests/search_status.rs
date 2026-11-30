use std::{
    future::Future,
    io::{Read, Write},
    net::{SocketAddr, TcpStream as BlockingSocket},
    path::Path,
    process::Command,
    rc::Rc,
    task::Poll,
    time::Duration,
};

use garcon_contract::{
    chat_search::{TranscriptSearchPhase, TranscriptSearchStatusV1},
    ws_events::{ServerWsMessage, TranscriptSearchStatusMessage, parse_server_ws_message},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::LocalSet,
};

use super::{UnavailableLocalExecutor, config};
use crate::server::Controller;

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

// The blocking handshake runs on the blocking pool so the controller's own thread can answer it.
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

// A masked client text frame, as a browser sends it.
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

// Awaits `future` while stepping paused time, so a frame that never comes fails instead of hanging.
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

// Reports a repeated search status, then checks that the socket still answers a request.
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

            // The blocking handshake keeps the startup timer paused until the socket opens.
            let (address, target) = oneshot::channel();
            let socket = tokio::task::spawn_blocking(move || {
                open_browser_socket(target.blocking_recv().unwrap())
            });
            let controller = Controller::start(config, Rc::new(UnavailableLocalExecutor))
                .await
                .unwrap();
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
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            // Time stays paused, so the startup publication waits for the test to advance the clock.
            let controller = Controller::start(config, Rc::new(UnavailableLocalExecutor))
                .await
                .unwrap();
            // The listener binds the wildcard address, which Windows cannot dial.
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut before = attach(address).await;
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
            // Clock steps leave room for I/O turns, so a status published inside the window
            // reaches its socket before the window's timeout.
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

            // The original orders the same attachments by holding its coalescing timer.
            let original = Command::new("bun")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/oracles/startup-search-status.ts"),
                )
                .output()
                .unwrap();
            assert!(
                original.status.success(),
                "{}",
                String::from_utf8_lossy(&original.stderr)
            );
            let stdout = String::from_utf8(original.stdout).unwrap();
            let result = stdout
                .trim_end()
                .lines()
                .next_back()
                .unwrap()
                .strip_prefix("RESULT ")
                .unwrap();
            assert_eq!(
                garcon_js::json::from_str::<Value>(result).unwrap(),
                native,
                "original and native disagree about the startup search status"
            );
        })
        .await;
}
