//! Native counterpart to server/legacy/server/remote/__tests__/bulk-status.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, collections::BTreeMap, net::SocketAddr, path::Path, rc::Rc};

use garcon_base::executor_connection_url::{create_executor_secret, executor_connection_url};
use garcon_contract::executors::{ExecutorBulkAvailability, ExecutorBulkStatus, ExecutorError};
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::{Controller, UnavailableLocalExecutor},
    workspace_version::open_workspace,
};
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use remote_faults::{AGENT, LIMIT, Provider, Wire, in_both_directions_from_dial};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
};

remote_fault_test! {
async fn bulk_status_distinguishes_initial_setup_recovery_and_parent_loss() {
    in_both_directions_from_dial(async |fixture| {
        let mut attempts = fixture
            .from_controller
            .hold_bulk("request", "calls.reconcile");
        let initial = attempts.recv().await.unwrap();
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(
            fixture.client.bulk_status(),
            ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Connecting,
                last_error: None,
            }
        );
        let primary = fixture.controller.current().unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let recorded = changes.clone();
        let _listen = fixture
            .client
            .on_bulk_changed(Rc::new(move |status| recorded.borrow_mut().push(status)));
        initial.release();
        fixture.ready_after(None).await;
        assert_eq!(
            *changes.borrow(),
            [ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Ready,
                last_error: None,
            }]
        );

        let bulk = fixture.controller.bulk().unwrap();
        bulk.close(Some(Rc::new(std::io::Error::other("Synthetic bulk loss"))));
        let recovered = attempts.recv().await.unwrap();
        assert_ne!(recovered.session.id, bulk.id);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(
            fixture.client.bulk_status(),
            ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Reconnecting,
                last_error: Some(ExecutorError {
                    code: "EXECUTOR_BULK_UNAVAILABLE".into(),
                    message: "Synthetic bulk loss".into()
                }),
            }
        );
        assert_eq!(changes.borrow().len(), 2);
        fixture.round_trip().await;
        recovered.release();
        fixture.ready_after(None).await;
        assert_eq!(changes.borrow().len(), 3);
        assert_eq!(fixture.client.bulk_status().last_error, None);
        assert_eq!(fixture.controller.current().unwrap().id, primary.id);

        primary.close(None);
        assert_eq!(
            fixture.client.bulk_status().availability,
            ExecutorBulkAvailability::Offline
        );
        assert_eq!(
            fixture.client.availability(),
            ExecutorAvailability::Reconnecting
        );
        assert_eq!(changes.borrow().len(), 4);
        fixture.client.dispose().await.unwrap();
        assert_eq!(
            fixture.client.bulk_status().availability,
            ExecutorBulkAvailability::Offline
        );
    })
    .await;
}
}

#[tokio::test]
async fn broadcasts_executors_changed_when_bulk_becomes_ready_in_both_dial_directions() {
    LocalSet::new().run_until(async {
        for controller_dials in [true, false] {
            tokio::time::timeout(LIMIT, bulk_ready_broadcast(controller_dials))
                .await
                .unwrap_or_else(|_| panic!("bulk readiness broadcast timed out (controller dials: {controller_dials})"));
        }
    }).await;
}

async fn bulk_ready_broadcast(controller_dials: bool) {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().canonicalize().unwrap();
    let project = project.to_str().unwrap();
    let config = parse_server_config(
        &[
            "--port=0".to_owned(),
            "--bind-address=0.0.0.0".to_owned(),
            format!("--config-dir={project}/config"),
            format!("--workspace-dir={project}/workspace"),
        ],
        &ConfigEnvironment {
            variables: &BTreeMap::new(),
            server_root: project,
            process_home: project,
        },
    )
    .unwrap();
    let mut config = config;
    config.auth_disabled = true;
    let workspace = Path::new(&config.workspace_dir);
    tokio::fs::create_dir_all(workspace).await.unwrap();
    open_workspace(workspace).await.unwrap();
    let store = ExecutorConfigStore::open(&config.workspace_dir)
        .await
        .unwrap();
    let worker_link = |secret| {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
        options.no_tls = true;
        WebSocketLink::new(options).unwrap()
    };
    let (remote, link) = if controller_dials {
        let secret = create_executor_secret().unwrap();
        let link = worker_link(secret.clone());
        let address = link.listen(0, "0.0.0.0", None).await.unwrap();
        let mut address = url::Url::parse(&address).unwrap();
        address.set_host(Some("127.0.0.1")).unwrap();
        let connection = executor_connection_url(address.as_str(), &secret).unwrap();
        let remote = store.create(json!({"direction":"controller-connects", "label":"Fixture worker", "connectionUrl":connection, "noTls":true}), None).await.unwrap();
        (remote, link)
    } else {
        let remote = store
            .create(
                json!({"direction":"executor-connects", "label":"Fixture worker", "noTls":true}),
                None,
            )
            .await
            .unwrap();
        let link = worker_link(remote.secret.clone());
        (remote, link)
    };
    let wire = Wire::new(&link);
    let mut held_bulk = wire.hold_bulk("result", "calls.reconcile");
    let worker = WorkerFixture::start(
        link.clone(),
        &remote.id,
        project,
        Vec::new().into(),
        AGENT,
        WorkerFixtureRelayOptions::default(),
        |host| Rc::new(Provider::new(host)).integration(),
    )
    .unwrap();
    let controller = Controller::start(config, Rc::new(UnavailableLocalExecutor))
        .await
        .unwrap();
    let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
    if !controller_dials {
        link.dial(&format!("ws://{address}/executor/{}", remote.id))
            .unwrap();
    }

    let held = held_bulk.recv().await.unwrap();
    let mut browser = attach_browser(address).await;
    let mut before = executor_snapshot(address).await;
    while before[1]["availability"] != "ready" {
        let event = read_browser_event(&mut browser).await;
        if event["type"] == "executors-changed" {
            before = event["executors"].clone();
        }
    }
    assert_eq!(before[1]["id"], remote.id);
    assert_eq!(before[1]["availability"], "ready");
    assert_eq!(before[1]["bulk"]["availability"], "connecting");
    held.release();

    let event = loop {
        let event = read_browser_event(&mut browser).await;
        if event["type"] == "executors-changed"
            && event["executors"][1]["bulk"]["availability"] == "ready"
        {
            break event;
        }
    };
    assert_eq!(
        event,
        json!({"type":"executors-changed", "executors":executor_snapshot(address).await})
    );
    assert_eq!(event["executors"][1]["id"], remote.id);
    assert_eq!(event["executors"][1]["availability"], "ready");
    assert_eq!(
        event["executors"][1]["bulk"],
        json!({"availability":"ready","lastError":null})
    );
    drop(browser);
    controller.shutdown().await.unwrap();
    worker.dispose().await;
}

async fn executor_snapshot(address: SocketAddr) -> Value {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            b"GET /api/v1/executors HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    garcon_js::json::parse(body).unwrap()["executors"].clone()
}

async fn attach_browser(address: SocketAddr) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut status = String::new();
    stream.read_line(&mut status).await.unwrap();
    assert!(status.starts_with("HTTP/1.1 101 "), "{status}");
    loop {
        let mut header = String::new();
        assert_ne!(stream.read_line(&mut header).await.unwrap(), 0);
        if header == "\r\n" {
            return stream;
        }
    }
}

async fn read_browser_event(stream: &mut BufReader<TcpStream>) -> Value {
    assert_eq!(stream.read_u8().await.unwrap(), 0x81);
    let size = match stream.read_u8().await.unwrap() {
        126 => usize::from(stream.read_u16().await.unwrap()),
        size => usize::from(size),
    };
    let mut body = vec![0; size];
    stream.read_exact(&mut body).await.unwrap();
    garcon_js::json::from_slice(&body).unwrap()
}
