use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use crate::listener::panic_child;

use super::*;

const PANICS: [&str; 3] = [
    "message panic before suspension",
    "message panic after suspension",
    "drain panic",
];

#[derive(Default)]
struct Faulty {
    drain_failed: Cell<bool>,
    closed: Cell<usize>,
}

#[async_trait::async_trait(?Send)]
impl PrimaryRequests for Faulty {
    async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
        match bytes.as_ref() {
            b"panic-now" => panic!("{}", PANICS[0]),
            b"panic-later" => {
                tokio::task::yield_now().await;
                panic!("{}", PANICS[1]);
            }
            _ => {
                peer.send(bytes);
            }
        }
    }

    fn closed(&self, _: &Rc<PrimaryPeer>, _: BrowserCloseDiagnostic) {
        self.closed.set(self.closed.get() + 1);
    }

    fn drained(&self, _: &Rc<PrimaryPeer>) {
        if !self.drain_failed.replace(true) {
            panic!("{}", PANICS[2]);
        }
    }
}

fn open(fixture: &Fixture, buffer: usize) -> (DuplexStream, JoinHandle<()>) {
    let reservation = fixture
        .sockets
        .admission
        .try_reserve(Uuid::new_v4())
        .expect("a free client slot");
    let (server, client) = tokio::io::duplex(buffer);
    let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
    let sockets = fixture.sockets.clone();
    let driver = tokio::task::spawn_local(async move {
        sockets
            .open_transport(transport, reservation, BrowserPrincipal::Local)
            .await;
    });
    (client, driver)
}

async fn exchange(client: &mut DuplexStream, payload: &[u8]) -> Vec<u8> {
    client.write_all(&client_frame(1, payload)).await.unwrap();
    let (opcode, reply) = server_frame(client).await;
    assert_eq!(opcode, 0x81);
    reply
}

#[test]
fn socket_callback_panics_answer_the_client_and_release_its_slot() {
    if let Some(stderr) = panic_child::stderr_of(
        "ws::server_sockets::tests::panic_containment::socket_callback_panics_answer_the_client_and_release_its_slot",
    ) {
        for (message, summary) in [
            (
                "[server] primary WebSocket message failed",
                format!("ws.primary.message panicked: {}", PANICS[0]),
            ),
            (
                "[server] primary WebSocket message failed",
                format!("ws.primary.message panicked: {}", PANICS[1]),
            ),
            (
                "[ws:primary] primary WebSocket drain failed",
                format!("ws.primary.drained panicked: {}", PANICS[2]),
            ),
            (
                "[ws:primary] Browser WebSocket session failed",
                "ws.primary.session panicked: test fault at ws.primary.session".to_owned(),
            ),
            (
                "[panic] Uncontained panic",
                "uncontained panicked: test fault at ws.primary.session_end".to_owned(),
            ),
        ] {
            let logged = panic_child::report(message, &summary);
            assert_eq!(stderr.matches(&logged).count(), 1, "{stderr}");
        }
        assert_eq!(stderr.matches("[panic]").count(), 1, "{stderr}");
        assert_eq!(panic_child::backtraces(&stderr), 5, "{stderr}");
        return;
    }
    panic_child::run_local(async {
        let handler = Rc::new(Faulty::default());
        let fixture = Fixture::with_primary(
            true,
            "",
            2,
            std::sync::Arc::new(JsonFileStore::default()),
            handler.clone(),
        )
        .await;
        let fault = serde_json::json!({"type": "ws-fault", "error": "WebSocket operation failed"});
        // The small buffer queues each reply, so reading it drains the socket.
        let (mut first, first_driver) = open(&fixture, 8);
        let (mut second, second_driver) = open(&fixture, 64 * 1024);
        tokio::time::timeout(Duration::from_secs(3), async {
            for request in [&b"panic-now"[..], b"panic-later"] {
                let reply = exchange(&mut first, request).await;
                assert_eq!(garcon_js::json::from_slice::<Value>(&reply).unwrap(), fault);
            }
            assert_eq!(exchange(&mut first, b"echo").await, b"echo");
            assert!(handler.drain_failed.get());

            let broadcast = Bytes::from_static(br#"{"type":"broadcast"}"#);
            assert_ne!(fixture.sockets.publish(CHAT_TOPIC, &broadcast), 0);
            for client in [&mut first, &mut second] {
                assert_eq!(server_frame(client).await, (0x81, broadcast.to_vec()));
            }
        })
        .await
        .expect("the panicking client stays connected");

        // A panic in the session loop itself ends only that socket.
        let armed = test_fault::arm_once("ws.primary.session");
        first.write_all(&client_frame(1, b"fault")).await.unwrap();
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), first.read_to_end(&mut rest))
            .await
            .expect("the failed session closes its socket")
            .unwrap();
        first_driver.await.unwrap();
        drop((armed, first));
        assert_eq!(handler.closed.get(), 1);
        let (mut third, third_driver) = open(&fixture, 64 * 1024);
        tokio::time::timeout(Duration::from_secs(3), async {
            assert_eq!(exchange(&mut third, b"third").await, b"third");
            assert_eq!(exchange(&mut second, b"second").await, b"second");
        })
        .await
        .expect("a released slot admits the next client");

        // A panic after the session loop and before its release still releases it.
        let armed = test_fault::arm_once("ws.primary.session_end");
        drop(third);
        assert!(third_driver.await.unwrap_err().is_panic());
        drop(armed);
        assert_eq!(handler.closed.get(), 2);
        let (mut fourth, fourth_driver) = open(&fixture, 64 * 1024);
        tokio::time::timeout(Duration::from_secs(3), async {
            assert_eq!(exchange(&mut fourth, b"fourth").await, b"fourth");
        })
        .await
        .expect("an unwound session releases its slot");
        drop((second, fourth));
        second_driver.await.unwrap();
        fourth_driver.await.unwrap();
        fixture.stop().await;
    });
}
