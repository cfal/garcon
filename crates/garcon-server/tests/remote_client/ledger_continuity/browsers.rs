use std::{collections::BTreeMap, path::Path, rc::Rc};

use futures::{SinkExt, StreamExt};
use garcon_base::{
    executor_connection_url::{create_executor_secret, executor_connection_url},
    subscription::Subscription,
};
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::Controller,
    workspace_version::open_workspace,
};
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::LedgerRow, presentation::ledger_rows_to_transcript_messages,
    store::InitializeViewInput,
};
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use crate::support::remote_faults::{AGENT, Provider, Wire, mark};

use super::*;

const PEER: &str = "1783725900000001";
const BASE: &str = "Synthetic browser settled prefix";
const FIRST: &str = "Synthetic browser pending first";
const SECOND: &str = "Synthetic browser pending second";
const SENTINEL: &str = "Synthetic browser replay sentinel";
const HEALTHY: &str = "Synthetic healthy peer progress";

struct Browser {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    history: Vec<Value>,
}

impl Browser {
    async fn subscribe(port: u16, view: &str, after: u64) -> Self {
        let (socket, _) = connect_async(format!("ws://127.0.0.1:{port}/ws"))
            .await
            .unwrap();
        let mut browser = Self {
            socket,
            history: vec![],
        };
        browser
            .send(
                json!({"type":"chat-subscribe", "clientRequestId":"subscribe-held-suffix",
            "chatId":CHAT, "transcriptViewId":view, "afterOrdinal":after}),
            )
            .await;
        browser
            .read_through(|frame| frame["clientRequestId"] == "subscribe-held-suffix")
            .await;
        assert_eq!(browser.history.last().unwrap()["type"], "chat-subscribed");
        browser
    }

    async fn send(&mut self, value: Value) {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }

    async fn read_through(&mut self, stop: impl Fn(&Value) -> bool) {
        loop {
            match self.socket.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    let event: Value = garcon_js::json::from_str(&text).unwrap();
                    let done = stop(&event);
                    self.history.push(event);
                    if done {
                        return;
                    }
                }
                Message::Close(frame) => panic!("browser closed: {frame:?}"),
                _ => {}
            }
        }
    }

    async fn barrier(&mut self, id: &str) {
        self.send(json!({"type":"ws-ping", "clientRequestId":id, "sentAt":0}))
            .await;
        self.read_through(|frame| frame["clientRequestId"] == id)
            .await;
        assert_eq!(self.history.last().unwrap()["type"], "ws-pong");
    }
}

async fn next_wire(frames: &mut mpsc::UnboundedReceiver<Value>, kind: &str, method: &str) -> Value {
    loop {
        let frame = frames.recv().await.unwrap();
        if frame["type"] == kind && (method.is_empty() || frame["method"] == method) {
            return frame;
        }
    }
}

async fn ack_through(
    frames: &mut mpsc::UnboundedReceiver<Value>,
    binding: &Value,
    target: u64,
) -> Vec<(Value, u64)> {
    let mut seen = vec![];
    loop {
        let frame = next_wire(frames, "producer-ack", "").await;
        let mut reached = false;
        for entry in frame["acknowledgements"].as_array().unwrap() {
            let id = &entry["bindingId"];
            let seq = wire_seq(&entry["seq"]);
            if id == binding {
                assert!(seq <= target, "ACK {seq} crossed {target}");
                reached |= seq == target;
            }
            seen.push((id.clone(), seq));
        }
        if reached {
            return seen;
        }
    }
}

remote_fault_test! {
async fn held_remote_suffix_is_acknowledged_after_registration_before_both_browsers_receive_it() {
    for controller_dials in [true, false] {
        let direction = if controller_dials { "controller dials" } else { "worker dials" };
        mark(direction);
        LocalSet::new().run_until(held_suffix(controller_dials)).await;
    }
}
}

async fn held_suffix(controller_dials: bool) {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().canonicalize().unwrap();
    let project = project.to_str().unwrap();
    let mut config = parse_server_config(
        &[
            "--port=0".into(),
            "--bind-address=127.0.0.1".into(),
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
    config.auth_disabled = true;
    let workspace = Path::new(&config.workspace_dir).to_owned();
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    open_workspace(&workspace).await.unwrap();
    let configs = ExecutorConfigStore::open(&config.workspace_dir)
        .await
        .unwrap();
    let new_link = |secret| {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
        options.no_tls = true;
        options.redial_delays_ms = Some(vec![25]);
        WebSocketLink::new(options).unwrap()
    };
    let (remote, link) = if controller_dials {
        let secret = create_executor_secret().unwrap();
        let link = new_link(secret.clone());
        let listener = link.listen(0, "127.0.0.1", None).await.unwrap();
        let url = executor_connection_url(&listener, &secret).unwrap();
        let remote = configs.create(json!({"direction":"controller-connects", "label":"Fixture worker", "connectionUrl":url, "noTls":true}), None).await.unwrap();
        (remote, link)
    } else {
        let remote = configs
            .create(
                json!({"direction":"executor-connects", "label":"Fixture worker", "noTls":true}),
                None,
            )
            .await
            .unwrap();
        let link = new_link(remote.secret.clone());
        (remote, link)
    };

    let from_worker = Wire::new(&link);
    let (send, mut from_controller) = mpsc::unbounded_channel();
    let subscriptions = Rc::new(RefCell::new(Vec::new()));
    let _listen = link
        .on_session(Rc::new(move |session| {
            let send = send.clone();
            subscriptions
                .borrow_mut()
                .push(session.on_message(Rc::new(move |body| {
                    let _ = send.send(garcon_js::json::parse(body).unwrap());
                    Ok(())
                })));
            Ok(())
        }))
        .unwrap();
    let mut native = None;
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
    let native = native.unwrap();
    let controller = Controller::start_without_local(config).await.unwrap();
    if !controller_dials {
        link.dial(&format!(
            "ws://{}/executor/{}",
            controller.address, remote.id
        ))
        .unwrap();
    }
    let runtime = &controller.execution_for_test().runtime;
    let start = &controller.execution_for_test().start_commands;
    let wiring = controller.wiring_for_test();
    mark("waiting for the serving controller's remote executor");
    let ready = Rc::new(Notify::new());
    let _ready = runtime.manager.on_availability_changed(Rc::new({
        let ready = ready.clone();
        let id = remote.id.clone();
        move |executor, _| {
            if executor == id {
                ready.notify_one();
            }
        }
    }));
    while !runtime.manager.is_ready(&remote.id) {
        ready.notified().await;
    }
    let integration = runtime.directory.require(AGENT, Some(&remote.id)).unwrap();
    let round_trip = || integration.execution.running_sessions(None);
    let disk = TranscriptLedgerStore::new(
        workspace.join("transcript-ledgers").to_str().unwrap(),
        Default::default(),
    )
    .unwrap();
    let read = || disk.current_rows(CHAT).unwrap();

    let owner_tasks = LocalSet::new();
    mark("opening two producer bindings and starting their turns");
    for chat in [CHAT, PEER] {
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(chat).unwrap(),
            AGENT.into(),
            "fixture".into(),
            project.into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        entry.entry.executor_id = OptionalNullable::some(remote.id.clone());
        assert!(start.support.chats.add_chat(entry).unwrap());
        start
            .transcript_store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        if chat == CHAT {
            let _entered = owner_tasks.enter();
            runtime.registry.runtime_sessions().producer(chat).unwrap();
        }
        runtime
            .turn_runner
            .start_session(chat, "Synthetic input", start_options())
            .await
            .unwrap();
    }

    mark("settling the prefix and subscribing both browsers");
    let mut rows = from_worker.observe("producer", "rows");
    output(&native, 0, BASE);
    let base = rows.recv().await.unwrap();
    let binding = &base.body["notification"]["binding"]["id"];
    let settled = wire_seq(&base.body["seq"]);
    owner_tasks
        .run_until(ack_through(&mut from_controller, binding, settled))
        .await;
    owner_tasks
        .run_until(wiring.capture_commit_fanout(CHAT))
        .await;
    let prefix = read();
    let head = prefix.last().unwrap();
    assert_eq!(text(&head.data), Some(BASE));
    let mut browsers = [
        Browser::subscribe(
            controller.address.port(),
            head.view_id.as_str(),
            head.ordinal,
        )
        .await,
        Browser::subscribe(
            controller.address.port(),
            head.view_id.as_str(),
            head.ordinal,
        )
        .await,
    ];
    let cursors = browsers.each_ref().map(|browser| browser.history.len());
    let registered = Rc::new(RefCell::new(Vec::new()));
    let _capture = capture_registered(&start.transcript_service, registered.clone());

    let (entered, holding) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        entered.send(()).unwrap();
        hold.await.unwrap();
        Ok(())
    });
    holding.await.unwrap();

    mark("holding paid output and reconnecting the same worker");
    let mut duplicates = vec![];
    for (value, wire) in [(FIRST, settled + 1), (SECOND, settled + 2)] {
        output(&native, 0, value);
        let frame = rows.recv().await.unwrap();
        assert_eq!(&frame.body["notification"]["binding"]["id"], binding);
        assert_eq!(wire_seq(&frame.body["seq"]), wire);
        frame.clone().replay_on(&frame.session);
        duplicates.push(frame);
    }
    round_trip().await.unwrap();
    let mut replay = from_worker.hold("producer", "rows");
    let mut reply = from_worker.hold("result", "producers.resume");
    base.session.close(None);
    let resume = next_wire(&mut from_controller, "request", "producers.resume").await;
    let request = resume["request"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| &item["binding"]["id"] == binding)
        .unwrap();
    assert_eq!(wire_seq(&request["acknowledgedSeq"]), settled);
    for wire in [settled + 1, settled + 2] {
        let frame = replay.recv().await.unwrap();
        assert_ne!(frame.session.id, base.session.id);
        assert_eq!(&frame.body["notification"]["binding"]["id"], binding);
        assert_eq!(wire_seq(&frame.body["seq"]), wire);
        frame.release();
    }
    reply.recv().await.unwrap().release();
    drop(replay);
    drop(reply);
    round_trip().await.unwrap();
    assert_eq!(read(), prefix);
    assert!(registered.borrow().is_empty());

    mark("forcing a healthy binding ACK while the suffix is held");
    let mut rows = from_worker.observe("producer", "rows");
    output(&native, 1, HEALTHY);
    let peer = rows.recv().await.unwrap();
    let peer_binding = &peer.body["notification"]["binding"]["id"];
    assert_ne!(peer_binding, binding);
    let acks = ack_through(
        &mut from_controller,
        peer_binding,
        wire_seq(&peer.body["seq"]),
    )
    .await;
    assert_ack_stays_at(&acks, binding, settled);
    assert_eq!(
        disk.current_rows(PEER)
            .unwrap()
            .iter()
            .filter_map(|row| text(&row.data))
            .collect::<Vec<_>>(),
        [HEALTHY],
    );

    mark("checking the suffix ACK, durable rows and Q1 while Q2 is held");
    let paid_acks = owner_tasks
        .run_until(ack_through(&mut from_controller, binding, settled + 2))
        .await;
    owner_tasks
        .run_until(
            start
                .transcript_service
                .capture_after_commit_dispatch(CHAT, || ()),
        )
        .await;
    let paid = read();
    assert_eq!(&paid[..prefix.len()], prefix);
    assert_eq!(
        paid[prefix.len()..]
            .iter()
            .filter_map(|row| text(&row.data))
            .collect::<Vec<_>>(),
        [FIRST, SECOND]
    );
    assert_eq!(*registered.borrow(), paid[prefix.len()..]);
    let mut fanout = wiring.capture_commit_fanout(CHAT);
    assert!(futures::poll!(&mut fanout).is_pending());
    eprintln!(
        "Held link (controller_dials={controller_dials}): {}",
        json!({"binding":binding, "resume":request, "peerAckWhileHeld":acks,
            "settledAckWhileQ2Held":paid_acks, "ordinals":paid[prefix.len()..].iter().map(|row| row.ordinal).collect::<Vec<_>>()})
    );
    for (browser, cursor) in browsers.iter_mut().zip(cursors) {
        browser.barrier("ack-before-q2").await;
        assert!(
            browser.history[cursor..]
                .iter()
                .all(|event| event["type"] != "chat-messages" || event["chatId"] != CHAT)
        );
    }

    let resumed = link.current().unwrap();
    for duplicate in duplicates {
        duplicate.replay_on(&resumed);
    }
    round_trip().await.unwrap();
    output(&native, 0, SENTINEL);
    let last = loop {
        let frame = rows.recv().await.unwrap();
        if wire_seq(&frame.body["seq"]) == settled + 3 {
            break frame;
        }
    };
    assert_eq!(&last.body["notification"]["binding"]["id"], binding);
    owner_tasks
        .run_until(ack_through(&mut from_controller, binding, settled + 3))
        .await;
    let durable = read();
    let suffix = &durable[prefix.len()..];
    assert_eq!(
        suffix
            .iter()
            .filter_map(|row| text(&row.data))
            .collect::<Vec<_>>(),
        [FIRST, SECOND, SENTINEL]
    );
    mark("releasing Q2 and checking uninterrupted browser histories");
    release.send(()).unwrap();
    owner_tasks.run_until(fanout).await;
    owner_tasks
        .run_until(
            start
                .transcript_service
                .capture_after_commit_dispatch(CHAT, || ()),
        )
        .await;
    assert_eq!(*registered.borrow(), suffix);
    for (index, (browser, cursor)) in browsers.iter_mut().zip(cursors).enumerate() {
        let last = suffix.last().unwrap().ordinal;
        browser
            .read_through(|event| {
                event["type"] == "chat-messages"
                    && event["chatId"] == CHAT
                    && event["lastOrdinal"] == last
            })
            .await;
        let window = &browser.history[cursor..];
        eprintln!(
            "Held link browser {} (controller_dials={controller_dials}): {}",
            index + 1,
            serde_json::to_string(window).unwrap()
        );
        let mut ordinal = head.ordinal + 1;
        for frame in window
            .iter()
            .filter(|event| event["type"] == "chat-messages" && event["chatId"] == CHAT)
        {
            assert_eq!(frame["transcriptViewId"], head.view_id.as_str());
            assert_eq!(frame["firstOrdinal"], ordinal);
            let end = frame["lastOrdinal"].as_u64().unwrap();
            let span = suffix
                .iter()
                .filter(|row| (ordinal..=end).contains(&row.ordinal))
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(span.len() as u64, end - ordinal + 1);
            assert_eq!(
                frame["messages"],
                serde_json::to_value(ledger_rows_to_transcript_messages(CHAT, &span)).unwrap()
            );
            ordinal = end + 1;
        }
        assert_eq!(ordinal, last + 1);
    }
    mark("shutting down after observing both sentinels");
    drop(browsers);
    drop(_listen);
    owner_tasks.run_until(controller.shutdown()).await.unwrap();
    worker.dispose().await;
}

fn capture_registered(
    ledger: &garcon_ledger::service::TranscriptLedgerService,
    registered: Rc<RefCell<Vec<LedgerRow>>>,
) -> Subscription {
    ledger.subscribe(Rc::new(move |event| {
        if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref()
            && chat_id == CHAT
        {
            registered.borrow_mut().extend(rows.iter().cloned());
        }
        TranscriptCommitWork::Complete(Ok(()))
    }))
}
