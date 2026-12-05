use garcon_chats::store::ChatRemovalReason;
use garcon_ledger::store::LedgerAdmissionError;
use rusqlite::{Connection, OpenFlags};

use super::{
    wire::{check_frame, row_content, verify_rows},
    *,
};

const TARGET: &str = "1111111111111113";
const MISSING: &str = "1111111111111114";
const UNKNOWN: &str = "1111111111111115";

async fn register(gate: &Gate<'_>, chat: &str) {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(chat).unwrap(),
        AGENT.into(),
        MODEL.into(),
        gate.root.to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry
        .entry
        .agent_settings_by_id
        .insert(AGENT.into(), settings());
    entry.entry.agent_ownership_epoch = format!("synthetic-{chat}");
    let registry = gate.controller.chats().registry();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
}

async fn seed(gate: &Gate<'_>, chat: &str, ticket: Option<&str>) -> TranscriptViewId {
    register(gate, chat).await;
    let key = gate.store.capture_chat_key(chat).unwrap();
    let _pin = gate.store.ensure_open_pinned(&key).await.unwrap();
    let view = gate
        .store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id;
    if let Some(ticket) = ticket {
        let notice = |message: &str, detail: Value| LedgerRowDraft {
            at: AT.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(detail.into()),
            },
        };
        gate.store.append(chat, &view, &[
            notice("Synthetic ticket source", json!({"type": "text"})),
            notice("Synthetic ticket outcome", json!({
                "type": "ticket-command-outcome", "command": "create", "ref": "synthetic",
                "status": "ok", "ticketId": ticket, "revision": 1,
                "requestViewId": view.as_str(), "requestOrdinal": 1,
            })),
        ]).unwrap();
    }
    view
}

fn ticket_url(chat: &str, view: &str) -> String {
    format!("chats/ticket-source?chatId={chat}&transcriptViewId={view}&ordinal=1")
}

async fn check_cold_lookup(gate: &Gate<'_>, healthy: &TranscriptViewId, target: &TranscriptViewId) {
    let key = gate.store.capture_chat_key(TARGET).unwrap();
    gate.store.evict_if_idle(&key).await.unwrap();
    assert_eq!(
        gate.store
            .existing_current_view(TARGET)
            .unwrap()
            .unwrap()
            .view_id,
        *target
    );
    let mut hold = gate.store.hold_next_cold_open_for_test(TARGET).unwrap();
    let client = gate.client.clone();
    let view = healthy.to_string();
    let database = gate.database(HEALTHY_CHAT);
    let (ready, prepared) = oneshot::channel();
    let before = gate.recorder.loop_io();
    let driver = tokio::spawn(on_driver(async move {
        let mut subscriber = client.subscribe(HEALTHY_CHAT, &view, 0).await;
        let mut browser = client.socket().await;
        ready.send(()).unwrap();
        let entered = timeout(WAIT, hold.entered()).await.unwrap().unwrap();
        timeout(SOCKET_TIMEOUT, async {
            let authenticated = client.request("GET", "auth/user", Value::Null);
            let pong = async {
                browser
                    .send(json!({"type": "ws-ping", "clientRequestId": "cold-target", "sentAt": 0}))
                    .await;
                let reply = browser.next_matching(&["ws-pong"]).await;
                assert_eq!(reply["clientRequestId"], "cold-target");
            };
            let committed = async {
                let id = "during-cold-existing-lookup";
                let ordinal = client.append(HEALTHY_CHAT, &view, id).await;
                let event = subscriber.next_matching(&["chat-messages"]).await;
                assert_eq!(
                    check_frame(&event, HEALTHY_CHAT, &view, ordinal),
                    row_content(id)
                );
                let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
                verify_rows(&db, &view, &[(ordinal, id.into())]);
            };
            let (user, (), ()) = tokio::join!(authenticated, pong, committed);
            assert_eq!(user["user"]["username"], "storage-gate");
        })
        .await
        .expect("An unrelated authenticated request, pong, or durable subscribed row stalled.");
        assert!(Instant::now() >= entered);
        hold.release();
    }));
    timeout(WAIT, prepared).await.unwrap().unwrap();
    let result = timeout(
        WAIT,
        gate.client
            .request("GET", &ticket_url(TARGET, target.as_str()), Value::Null),
    )
    .await
    .unwrap();
    timeout(WAIT, driver).await.unwrap().unwrap();
    assert_eq!(result["kind"], "found");
    assert_eq!(result["target"]["ordinal"], 2);
    let after = gate.recorder.loop_io();
    assert_eq!(before.opens_on_loop, after.opens_on_loop);
    assert_eq!(before.closes_on_loop, after.closes_on_loop);
    assert_eq!(
        before.lifecycle_sqlite_on_loop,
        after.lifecycle_sqlite_on_loop
    );
    assert_eq!(before.handle_drops_on_loop, after.handle_drops_on_loop);
}

async fn check_retired_lookup(gate: &Gate<'_>, target: &TranscriptViewId) {
    let key = gate.store.capture_chat_key(TARGET).unwrap();
    gate.store.evict_if_idle(&key).await.unwrap();
    let mut hold = gate.store.hold_next_cold_open_for_test(TARGET).unwrap();
    let client = gate.client.clone();
    let url = ticket_url(TARGET, target.as_str());
    let (entered, entered_wait) = oneshot::channel();
    let (release, release_wait) = oneshot::channel();
    let driver = tokio::spawn(on_driver(async move {
        let barrier = async move {
            timeout(WAIT, hold.entered()).await.unwrap().unwrap();
            entered.send(()).unwrap();
            timeout(WAIT, release_wait).await.unwrap().unwrap();
            hold.release();
        };
        let (result, ()) = tokio::join!(client.exchange("GET", &url, Value::Null), barrier);
        result
    }));
    timeout(WAIT, entered_wait).await.unwrap().unwrap();
    let deleting = gate.store.delete_chat(&key);
    tokio::pin!(deleting);
    assert!(
        futures::poll!(&mut deleting).is_pending(),
        "Delete settled with the opener still held."
    );
    assert!(matches!(
        gate.store.capture_chat_key(TARGET),
        Err(error) if matches!(error.downcast_ref(), Some(LedgerAdmissionError::Retired))
    ));
    let registry = gate.controller.chats().registry();
    assert!(
        registry
            .remove_chat(TARGET, ChatRemovalReason::UserDeletion)
            .unwrap()
    );
    release.send(()).unwrap();
    timeout(WAIT, deleting).await.unwrap().unwrap();
    assert!(!gate.database(TARGET).parent().unwrap().exists());
    let successor = seed(gate, TARGET, Some("G-2")).await;
    assert_ne!(*target, successor);
    assert!(key != gate.store.capture_chat_key(TARGET).unwrap());
    let (status, result) = timeout(WAIT, driver).await.unwrap().unwrap();
    assert_eq!(status, 404, "{result}");
    assert_eq!(result["errorCode"], "SESSION_NOT_FOUND");
    let live = gate
        .client
        .request("GET", &ticket_url(TARGET, successor.as_str()), Value::Null)
        .await;
    assert_eq!(live["kind"], "found");
    assert_eq!(live["target"]["transcriptViewId"], successor.as_str());
}

#[tokio::test]
async fn held_existing_ticket_lookup_serves_other_chats_and_cannot_follow_recreation() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install();
            let _marker = recorder.mark_controller_loop();
            let logs = Logs::default();
            let mut config = config(root.path());
            config.project_base_path = root.path().to_str().unwrap().into();
            let local = Local::new(
                config.project_base_path.clone(),
                &Rc::new(Provider::default()),
            );
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                ControllerResources::default(),
                Rc::new(logs.clone()),
                bind_listener,
            )
            .await
            .unwrap();
            let commands = &controller.chats().execution.start_commands;
            let gate = Gate {
                controller: &controller,
                root: root.path(),
                store: commands.transcript_store.clone(),
                ledger: commands.transcript_service.clone(),
                recorder,
                client: Client::register(controller.address).await,
                logs,
            };
            let healthy = seed(&gate, HEALTHY_CHAT, None).await;
            let target = seed(&gate, TARGET, Some("G-1")).await;
            register(&gate, MISSING).await;
            let url = ticket_url(MISSING, target.as_str());
            let missing = gate.client.request("GET", &url, Value::Null).await;
            assert_eq!(missing["kind"], "outcome-unavailable");
            let (status, _) = gate
                .client
                .exchange("GET", &ticket_url(UNKNOWN, target.as_str()), Value::Null)
                .await;
            assert_eq!(status, 404);
            for chat in [MISSING, UNKNOWN] {
                assert!(!gate.database(chat).parent().unwrap().exists());
            }
            check_cold_lookup(&gate, &healthy, &target).await;
            check_retired_lookup(&gate, &target).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}
