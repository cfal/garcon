use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, collections::BTreeMap, net::SocketAddr, path::Path, rc::Rc};

use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::executor_secret::create_executor_secret;
use garcon_contract::{
    chat_types::ChatMessage,
    executor_connection_url::executor_connection_url,
    executors::{ExecutorBulkAvailability, ExecutorBulkStatus, ExecutorError},
};
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::Controller,
    workspace_version::open_workspace,
};
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_ledger::{
    contracts::{LedgerRowData, RunOrigin, RunOutcome},
    store::TranscriptLedgerStore,
};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use remote_faults::{
    AGENT, LIMIT, NativeProvider, Provider, Wire, assistant_row, in_both_directions_from_dial,
    turns::CHAT,
};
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
async fn mounted_controller_broadcasts_bulk_ready_and_commits_a_bound_worker_row() {
    LocalSet::new()
        .run_until(async {
            for controller_dials in [true, false] {
                tokio::time::timeout(LIMIT, mounted_worker(controller_dials))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("mounted worker timed out (controller dials: {controller_dials})")
                    });
            }
        })
        .await;
}

async fn mounted_worker(controller_dials: bool) {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().canonicalize().unwrap();
    let project = project.to_str().unwrap();
    let config = parse_server_config(
        &[
            "--port=0".to_owned(),
            "--bind-address=127.0.0.1".to_owned(),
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
    let workspace_dir = config.workspace_dir.clone();
    let workspace = Path::new(&workspace_dir);
    tokio::fs::create_dir_all(workspace).await.unwrap();
    open_workspace(workspace).await.unwrap();
    let store = ExecutorConfigStore::open(&config.workspace_dir)
        .await
        .unwrap();
    let wire = Wire::new();
    let worker_link = |secret| {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
        options.no_tls = true;
        wire.install(&mut options);
        WebSocketLink::new(options).unwrap()
    };
    let (remote, link) = if controller_dials {
        let secret = create_executor_secret().unwrap();
        let link = worker_link(secret.clone());
        let address = link.listen(0, "127.0.0.1", None).await.unwrap();
        let connection = executor_connection_url(&address, &secret).unwrap();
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
    wire.watch_link(&link);
    let mut held_bulk = wire.hold_bulk("result", "calls.reconcile");
    let mut native = None;
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let worker = WorkerFixture::start(
        link.clone(),
        &remote.id,
        project,
        Vec::new().into(),
        AGENT,
        WorkerFixtureRelayOptions::default(),
        |host| {
            let scope = host.scope.clone();
            let mut integration = Rc::new(Provider::new(host)).integration();
            native = Some(NativeProvider::install(scope, &mut integration));
            integration
        },
    )
    .unwrap();
    let controller = Controller::start_without_local(config).await.unwrap();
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
    assert_eq!(before[0]["id"], "local");
    assert_eq!(before[0]["availability"], "offline");
    assert_eq!(before[0]["executorServices"]["scriptEvaluation"], false);
    assert_eq!(before[1]["executorServices"]["scriptEvaluation"], true);
    assert_eq!(before[1]["id"], remote.id);
    assert_eq!(before[1]["kind"], "remote");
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
    assert_eq!(
        event["executors"][1]["executorServices"]["scriptEvaluation"],
        true
    );
    assert_eq!(event["executors"][1]["availability"], "ready");
    assert_eq!(
        event["executors"][1]["bulk"],
        json!({"availability":"ready","lastError":null})
    );
    drop(browser);

    const OUTPUT: &str = "Synthetic row from the paired worker";
    let mut launched = wire.observe("producer", "started");
    let started = request(address, "POST", "/api/v1/chats/start", Some(json!({
        "origin":"interactive", "chatId":CHAT, "executorId":remote.id, "agentId":AGENT,
        "model":"fixture", "projectPath":project, "permissionMode":"default", "thinkingMode":"none",
        "agentSettings":{"ownerId":AGENT,"schemaVersion":1,"values":{}},
        "clientRequestId":"mounted-start", "clientMessageId":"mounted-input",
        "command":"Synthetic mounted turn",
    })), 202).await;
    assert_eq!(started["chatId"], CHAT);
    assert_eq!(started["chat"]["executorId"], remote.id);
    let turn = started["turnId"].as_str().unwrap();
    let launch = launched.recv().await.unwrap();
    let binding = &launch.body["notification"]["binding"];
    assert_eq!(launch.body["notification"]["event"]["runId"], turn);
    assert_eq!(binding["executorId"], remote.id);
    assert_eq!(binding["integrationId"], AGENT);
    assert_eq!(binding["kind"], "producer");
    let native = native.unwrap();
    assert_eq!(native.publishers.borrow().len(), 1);
    let mut published = wire.observe("producer", "rows");
    let mut ended = wire.observe("producer", "run-ended");
    native.publish(
        0,
        AgentRuntimeEvent::Rows {
            rows: vec![assistant_row(OUTPUT)],
        },
    );
    native.end(0, turn.to_owned());
    let notification = published.recv().await.unwrap().body["notification"].clone();
    assert_eq!(&notification["binding"], binding);
    assert_eq!(
        notification["event"]["rows"][0]["message"]["content"],
        OUTPUT
    );
    let end = ended.recv().await.unwrap().body["notification"].clone();
    assert_eq!(&end["binding"], binding);
    assert_eq!(end["event"]["runId"], turn);

    let path = format!("/api/v1/chats/turn-receipt?chatId={CHAT}&turnId={turn}");
    loop {
        let receipt = request(address, "GET", &path, None, 200).await;
        assert_eq!(receipt["chatId"], CHAT);
        assert_eq!(receipt["turnId"], turn);
        match receipt["state"].as_str() {
            Some("pending") => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            Some("completed") => break,
            _ => panic!("worker turn did not complete: {receipt}"),
        }
    }
    controller.shutdown().await.unwrap();
    worker.dispose().await;

    let ledger_root = workspace.join("transcript-ledgers");
    let ledger = Rc::new(
        TranscriptLedgerStore::new_managed(ledger_root.to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let pin = ledger.pin_chat_for_test(CHAT).await.unwrap();
    let view = ledger.existing_current_view(CHAT).unwrap().unwrap().view_id;
    let rows = ledger.rows_after(CHAT, &view, 0, None).unwrap();
    assert!(rows.iter().map(|row| row.ordinal).eq(1..=rows.len() as u64));
    let output: Vec<_> = rows
        .iter()
        .filter_map(|row| match &row.data {
            LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(message),
            } => Some((row.ordinal, message.content.as_str())),
            _ => None,
        })
        .collect();
    let [(ordinal, content)] = output.as_slice() else {
        panic!("expected exactly one worker output: {output:?}")
    };
    assert_eq!(*content, OUTPUT);
    let terminal = rows.last().unwrap();
    assert!(*ordinal < terminal.ordinal);
    assert!(matches!(
        &terminal.data,
        LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            ..
        }
    ));
    drop(pin);
    ledger.close_for_test().await.unwrap();
    println!(
        "mounted remote: controller_dials={controller_dials} executor={} binding={} row={ordinal} terminal={}",
        remote.id, binding["id"], terminal.ordinal
    );
}

async fn executor_snapshot(address: SocketAddr) -> Value {
    request(address, "GET", "/api/v1/executors", None, 200).await["executors"].clone()
}

async fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<Value>,
    status: u16,
) -> Value {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.map_or_else(String::new, |body| body.to_string());
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        head.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response}"
    );
    garcon_js::json::parse(body).unwrap()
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
