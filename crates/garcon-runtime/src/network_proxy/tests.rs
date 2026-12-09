use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use garcon_interface::network_proxy::{
    ExecutionNetworkProxyService, NETWORK_PROXY_WINDOW_BYTES, NetworkProxySession, NetworkProxySink,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::LocalSet;

use super::session::STREAM_CREDIT;
use super::{MAX_NETWORK_PROXY_SESSIONS, NetworkProxyRuntime};

#[derive(Default)]
struct RecordingSink {
    packets: RefCell<Vec<Vec<u8>>>,
    refuse: Cell<bool>,
    closed: Cell<bool>,
}

impl NetworkProxySink for RecordingSink {
    fn offer(&self, packets: &[Vec<u8>]) -> bool {
        if self.refuse.get() {
            return false;
        }
        self.packets.borrow_mut().extend_from_slice(packets);
        true
    }

    fn closed(&self) {
        self.closed.set(true);
    }
}

impl RecordingSink {
    fn take(&self) -> Vec<Vec<u8>> {
        self.packets.take()
    }

    async fn wait_for(&self, matches: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let found = self
                    .packets
                    .borrow()
                    .iter()
                    .position(|packet| matches(packet));
                if let Some(index) = found {
                    return self.packets.borrow_mut().remove(index);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("expected packet")
    }
}

fn local(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(LocalSet::new().run_until(test));
}

fn packet(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&stream.to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn connect(stream: u32, kind: u8, port: u16, host: &str) -> Vec<u8> {
    let mut payload = vec![kind];
    payload.extend_from_slice(&port.to_le_bytes());
    payload.extend_from_slice(host.as_bytes());
    packet(0x01, stream, &payload)
}

fn is(kind: u8, stream: u32) -> impl Fn(&[u8]) -> bool {
    move |packet| packet[0] == kind && packet[1..5] == stream.to_le_bytes()
}

async fn open(runtime: &NetworkProxyRuntime) -> (Rc<RecordingSink>, Rc<dyn NetworkProxySession>) {
    let sink = Rc::new(RecordingSink::default());
    let session = runtime
        .service()
        .open(sink.clone(), None)
        .await
        .expect("opens");
    (sink, session)
}

#[test]
fn opens_with_the_stream_credit_and_echoes_tcp_until_the_server_closes() {
    local(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 5];
            socket.read_exact(&mut buffer).await.unwrap();
            socket.write_all(&buffer).await.unwrap();
        });
        let runtime = NetworkProxyRuntime::default();
        let (sink, session) = open(&runtime).await;
        assert_eq!(
            sink.take(),
            vec![packet(0x03, 0, &STREAM_CREDIT.to_le_bytes())]
        );
        session
            .send(
                vec![connect(1, 1, port, "127.0.0.1"), packet(0x02, 1, b"hello")],
                0,
            )
            .await
            .unwrap();
        assert_eq!(sink.wait_for(is(0x02, 1)).await, packet(0x02, 1, b"hello"));
        assert_eq!(sink.wait_for(is(0x04, 1)).await, packet(0x04, 1, &[0x02]));
    });
}

#[test]
fn reports_refused_and_invalid_connects_and_rejects_malformed_packets() {
    local(async {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let runtime = NetworkProxyRuntime::default();
        let (sink, session) = open(&runtime).await;
        sink.take();
        session
            .send(
                vec![
                    connect(1, 1, port, "127.0.0.1"),
                    connect(2, 9, 80, "example.org"),
                ],
                0,
            )
            .await
            .unwrap();
        assert_eq!(sink.wait_for(is(0x04, 2)).await, packet(0x04, 2, &[0x41]));
        assert_eq!(sink.wait_for(is(0x04, 1)).await, packet(0x04, 1, &[0x44]));
        assert!(session.send(vec![vec![0x02, 0]], 0).await.is_err());
        assert!(session.send(vec![], 0).await.is_err());
    });
}

#[test]
fn stops_reading_sockets_until_the_client_acknowledges_the_window() {
    local(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let total = 3 * NETWORK_PROXY_WINDOW_BYTES as usize;
        tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.write_all(&vec![7; total]).await;
        });
        let runtime = NetworkProxyRuntime::default();
        let (sink, session) = open(&runtime).await;
        sink.take();
        session
            .send(vec![connect(1, 1, port, "127.0.0.1")], 0)
            .await
            .unwrap();
        let delivered = |packets: &[Vec<u8>]| packets.iter().map(Vec::len).sum::<usize>() as u64;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let first = sink.take();
        assert!(delivered(&first) >= NETWORK_PROXY_WINDOW_BYTES / 2);
        assert!(delivered(&first) < NETWORK_PROXY_WINDOW_BYTES + 64 * 1024);
        let mut received: usize = first.iter().map(|packet| packet.len() - 5).sum();
        let mut acknowledged = delivered(&first);
        while received < total {
            session.send(vec![], acknowledged).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            let batch = sink.take();
            acknowledged = delivered(&batch);
            received += batch
                .iter()
                .filter(|packet| packet[0] == 0x02)
                .map(|packet| packet.len() - 5)
                .sum::<usize>();
        }
        assert_eq!(received, total);
    });
}

#[test]
fn retries_packets_the_sink_refuses() {
    local(async {
        let runtime = NetworkProxyRuntime::default();
        let sink = Rc::new(RecordingSink::default());
        sink.refuse.set(true);
        let _session = runtime.service().open(sink.clone(), None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(sink.take().is_empty());
        sink.refuse.set(false);
        assert_eq!(
            sink.wait_for(is(0x03, 0)).await[5..],
            STREAM_CREDIT.to_le_bytes()
        );
    });
}

#[test]
fn carries_udp_datagrams_without_credit() {
    local(async {
        let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        tokio::task::spawn_local(async move {
            let mut buffer = [0; 64];
            let (read, from) = echo.recv_from(&mut buffer).await.unwrap();
            echo.send_to(&buffer[..read], from).await.unwrap();
        });
        let runtime = NetworkProxyRuntime::default();
        let (sink, session) = open(&runtime).await;
        sink.take();
        session
            .send(
                vec![connect(3, 2, port, "127.0.0.1"), packet(0x02, 3, b"ping")],
                0,
            )
            .await
            .unwrap();
        assert_eq!(sink.wait_for(is(0x02, 3)).await, packet(0x02, 3, b"ping"));
    });
}

#[test]
fn bounds_sessions_and_ends_them_at_shutdown() {
    local(async {
        let runtime = NetworkProxyRuntime::default();
        let mut sessions = Vec::new();
        for _ in 0..MAX_NETWORK_PROXY_SESSIONS {
            sessions.push(open(&runtime).await);
        }
        let extra = runtime
            .service()
            .open(Rc::new(RecordingSink::default()), None)
            .await;
        assert!(extra.is_err());
        sessions.pop().unwrap().1.close().await;
        let (sink, session) = open(&runtime).await;
        runtime.shutdown();
        assert!(sink.closed.get());
        assert!(session.send(vec![], 0).await.is_err());
        assert!(
            runtime
                .service()
                .open(Rc::new(RecordingSink::default()), None)
                .await
                .is_err()
        );
    });
}
