use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream as BlockingSocket},
    rc::Rc,
    time::Duration,
};

use garcon_contract::{
    chat_search::{TranscriptSearchPhase, TranscriptSearchStatusV1},
    ws_events::{ServerWsMessage, TranscriptSearchStatusMessage, parse_server_ws_message},
};
use serde_json::Value;
use tokio::{io::AsyncReadExt, net::TcpStream, sync::oneshot, task::LocalSet};

use super::{UnavailableLocalExecutor, config};
use crate::server::Controller;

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

async fn read_search_status(socket: &mut TcpStream) -> TranscriptSearchStatusV1 {
    loop {
        assert_eq!(socket.read_u8().await.unwrap(), 0x81);
        let length = match socket.read_u8().await.unwrap() {
            126 => usize::from(socket.read_u16().await.unwrap()),
            short @ 0..=125 => usize::from(short),
            other => panic!("unexpected WebSocket length byte: {other}"),
        };
        let mut payload = vec![0; length];
        socket.read_exact(&mut payload).await.unwrap();
        let event: Value = garcon_js::json::from_slice(&payload).unwrap();
        if event["type"] == TranscriptSearchStatusMessage::TYPE {
            let Some(ServerWsMessage::TranscriptSearchStatus(message)) =
                parse_server_ws_message(&event).unwrap()
            else {
                panic!("invalid transcript search status: {event}");
            };
            return message.status().clone();
        }
    }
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
