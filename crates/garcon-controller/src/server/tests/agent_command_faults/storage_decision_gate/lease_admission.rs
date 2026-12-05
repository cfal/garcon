use async_trait::async_trait;
use garcon_contract::{
    command_output::CommandWorkingDirectory,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    turn_terminal_settlement::{
        TurnEventMetadata, TurnExecutionSnapshot, WorkingDirectorySettlement,
        WorkingDirectorySettlementPort,
    },
    types::ExecutionOperationResult,
    working_directory_settlement::{
        WorkingDirectoryBinding, WorkingDirectoryPorts, WorkingDirectorySettler,
    },
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_ledger::storage_gate::Recorder;
use rusqlite::{Connection, OpenFlags};

use super::{
    super::{Fixture, START},
    wire::{check_frame, row_content, verify_rows},
    *,
};

struct CwdPorts {
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    chats: Rc<garcon_chats::store::ChatRegistry>,
    entered: Cell<Option<oneshot::Sender<()>>>,
    proceed: Cell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl WorkingDirectoryPorts for CwdPorts {
    fn get_chat(&self, chat: &str) -> Option<WorkingDirectoryBinding> {
        self.chats.get_chat(chat).map(|chat| WorkingDirectoryBinding {
            agent_id: chat.agent_id,
            executor_id: chat.executor_id.as_option().cloned(),
            epoch: chat.agent_ownership_epoch,
            project_path: chat.project_path,
        })
    }

    fn existing_view_id(&self, chat: &str) -> ExecutionOperationResult<Option<TranscriptViewId>> {
        Ok(self.store.existing_current_view(chat)?.map(|view| view.view_id))
    }

    async fn inspect(
        &self,
        _: &str,
        _: &str,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        self.entered.take().unwrap().send(()).unwrap();
        self.proceed.take().unwrap().await?;
        Ok(ProjectResolution::Unavailable {
            reason: ProjectUnavailableReason::NotFound,
        })
    }

    async fn update_observed_path(
        &self,
        _: &str,
        _: ChatProjectPathUpdatedPayload,
    ) -> ExecutionOperationResult<bool> {
        panic!("an unavailable path must not be saved");
    }

    fn append_failure_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        title: &str,
        content: &str,
    ) -> ExecutionOperationResult<()> {
        self.ledger.append_notice(chat, view, TranscriptNoticeInput {
            title: Some(title),
            content,
            detail: None,
            at: None,
        })?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "uses the exclusive storage gate recorder"]
async fn closed_producer_settlement_does_not_reopen_or_append() {
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install();
            let _controller_loop = recorder.mark_controller_loop();
            let f = Fixture::open(true).await;
            let (entered, inspecting) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            let ports = Rc::new(CwdPorts {
                store: f.store.clone(),
                ledger: f.ledger.clone(),
                chats: f.controller.chats().registry(),
                entered: Cell::new(Some(entered)),
                proceed: Cell::new(Some(proceed)),
            });
            let chat = ports.get_chat(CHAT).unwrap();
            let lease = f.ledger.open_producer(CHAT, AGENT).unwrap();
            let turn = TurnEventMetadata {
                agent_ownership_epoch: Some(chat.epoch),
                working_directory: Some(CommandWorkingDirectory::Reported {
                    path: "/missing/project".into(),
                }),
                execution_snapshot: Some(TurnExecutionSnapshot {
                    agent_id: chat.agent_id,
                    executor_id: "local".into(),
                    project_path: chat.project_path,
                    transcript_view_id: f.view.to_string(),
                    producer_lease: lease.clone(),
                }),
                ..Default::default()
            };
            let settle = tokio::task::spawn_local(async move {
                WorkingDirectorySettler::new(ports, Rc::default())
                    .settle(CHAT, &turn, &|| true)
                    .await
                    .unwrap()
            });
            timeout(WAIT, inspecting).await.unwrap().unwrap();
            let expected = f.store.high_watermark(CHAT).unwrap().ordinal;
            lease.close().unwrap();
            let key = f.ledger.capture_chat_key(CHAT).unwrap();
            f.store.evict_if_idle(&key).await.unwrap();
            assert!(f.ledger.pin_installed(&key).is_err());

            let before = recorder.loop_io();
            release.send(()).unwrap();
            assert!(matches!(
                timeout(WAIT, settle).await.unwrap().unwrap(),
                WorkingDirectorySettlement::Settled
            ));
            let after = recorder.loop_io();
            assert_eq!(after.opens_on_loop, before.opens_on_loop);
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(after.opens_in_callback, before.opens_in_callback);
            assert_eq!(after.closes_in_callback, before.closes_in_callback);
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            let db = Connection::open_with_flags(&f.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let actual: u64 = db
                .query_row(
                    "SELECT max(ordinal) FROM transcript_rows WHERE view_id = ?",
                    [f.view.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(actual, expected);
            db.close().unwrap();
            f.close().await;
        })
        .await;
}

const COLD: &str = "1111111111111113";
const NEXT: &str = "Synthetic row immediately after the embedded start command";

#[tokio::test]
#[ignore = "uses the exclusive storage gate recorder"]
async fn held_cold_open_preserves_local_source_child_permission_and_terminal() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let recorder = Recorder::install();
            let _marker = recorder.mark_controller_loop();
            let logs = Logs::default();
            let mut config = config(root.path());
            config.project_base_path = root.path().to_str().unwrap().into();
            let provider = Rc::new(Provider::default());
            let local = Local::new(config.project_base_path.clone(), &provider);
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                ControllerResources::default(),
                Rc::new(logs.clone()),
                bind_listener,
            )
            .await
            .unwrap();
            let surface = controller.chats();
            let commands = &surface.execution.start_commands;
            let gate = Gate {
                controller: &controller,
                root: root.path(),
                store: commands.transcript_store.clone(),
                ledger: commands.transcript_service.clone(),
                recorder,
                client: Client::register(controller.address).await,
                logs,
            };
            let source = gate.seed(CHAT).await;
            let healthy = gate.seed(HEALTHY_CHAT).await;
            let cold = gate.seed(COLD).await;
            let key = gate.store.capture_chat_key(COLD).unwrap();
            gate.store.evict_if_idle(&key).await.unwrap();
            assert!(gate.store.pin_installed(&key).is_err());

            let mut source_browser = gate.client.subscribe(CHAT, source.as_str(), 1).await;
            provider.request_permission.set(true);
            let (held_run, source_run) = oneshot::channel();
            provider.held_terminal.set(Some(held_run));
            let (status, receipt) = gate.client.exchange("POST", "chats/run", json!({
                "chatId": CHAT, "transcriptViewId": source.as_str(), "clientRequestId": "lease-run",
                "clientMessageId": "lease-input", "command": "Synthetic held source run",
            })).await;
            assert_eq!(status, 202, "{receipt}");
            let run = receipt["turnId"].as_str().unwrap();
            let source_run = timeout(WAIT, source_run).await.unwrap().unwrap();
            assert_eq!(gate.ledger.active_run_id(CHAT).as_deref(), Some(run));
            let claim_context = gate.client.request("GET", &format!("chats/queue?chatId={CHAT}"), Value::Null).await;
            let (child_started, wait_child) = oneshot::channel();
            provider.start.set(Some(child_started));
            let (finish_child, hold_child) = oneshot::channel();
            provider.start_release.set(Some(hold_child));
            let before = recorder.loop_io();
            let source_lease = surface.execution.runtime.registry.runtime_sessions().producer(CHAT).unwrap();
            let publish = |content| garcon_interface::producer::AgentProducerSink::publish(
                source_lease.as_ref(),
                AgentProducerEvent::Rows {
                    rows: vec![garcon_interface::producer::AgentProducedRow {
                        message: super::super::message("assistant-message", AT, content),
                        provider_meta: None,
                    }],
                },
            );
            let mut hold = gate.store.hold_next_cold_open_for_test(COLD).unwrap();
            let client = gate.client.clone();
            let db = gate.database(HEALTHY_CHAT);
            let healthy_view = healthy.to_string();
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            let driver = tokio::spawn(on_driver(async move {
                let mut subscriber = client.subscribe(HEALTHY_CHAT, &healthy_view, 1).await;
                let mut browser = client.socket().await;
                let start = hold.entered().await.unwrap();
                entered.send(()).unwrap();
                let auth = client.request("GET", "auth/user", Value::Null);
                let ping = async {
                    browser.send(json!({ "type": "ws-ping", "clientRequestId": "lease-ping", "sentAt": 0 })).await;
                    assert_eq!(browser.next_matching(&["ws-pong"]).await["clientRequestId"], "lease-ping");
                };
                let append = async {
                    let id = "peer-during-held-open";
                    let ordinal = client.append(HEALTHY_CHAT, &healthy_view, id).await;
                    assert_eq!(ordinal, 2);
                    let event = subscriber.next_matching(&["chat-messages"]).await;
                    assert_eq!(check_frame(&event, HEALTHY_CHAT, &healthy_view, ordinal), row_content(id));
                    let connection = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                    verify_rows(&connection, &healthy_view, &[(ordinal, id.into())]);
                };
                let (auth, (), ()) = timeout(SOCKET_TIMEOUT, async { tokio::join!(auth, ping, append) }).await.unwrap();
                assert_eq!(auth["user"]["username"], "storage-gate");
                assert!(Instant::now() >= start);
                timeout(WAIT, wait_release).await.unwrap().unwrap();
                hold.release();
            }));
            let cold_view = cold.to_string();
            let lookup = tokio::spawn({
                let client = gate.client.clone();
                async move {
                    client.request("GET", &format!("messages?chatId={COLD}&limit=1&transcriptViewId={cold_view}"), Value::Null).await
                }
            });
            timeout(WAIT, wait_entered).await.unwrap().unwrap();
            publish(START).unwrap();
            publish(NEXT).unwrap();
            let child = timeout(WAIT, wait_child).await.unwrap().unwrap();
            assert_ne!(child.chat, CHAT);
            let child_view = gate.store.existing_current_view(&child.chat).unwrap().unwrap();
            let rows = gate.store.current_rows(&child.chat).unwrap();
            assert!(rows.iter().any(|row| super::super::notice_value(row)
                .is_some_and(|notice| notice["phase"] == "starting-agent")));
            let child_key = gate.store.capture_chat_key(&child.chat).unwrap();
            gate.store.evict_if_idle(&child_key).await.unwrap();
            drop(gate.store.pin_installed(&child_key).unwrap());

            let occurrence = "synthetic-permission";
            let permission = gate.client.request("POST", "chats/permissions/decision", json!({
                "clientRequestId": "lease-decision", "chatId": CHAT, "permissionOccurrenceId": occurrence,
                "allow": true, "alwaysAllow": false, "control": {
                    "serverInstanceId": claim_context["control"]["serverInstanceId"], "chatId": CHAT,
                    "runId": run, "permissionOccurrenceId": occurrence,
                },
            })).await;
            assert_eq!(permission["status"], "accepted");
            assert_eq!(provider.decisions.borrow().len(), 1);
            let stop = gate.client.request("POST", "chats/stop", json!({
                "chatId": CHAT, "clientRequestId": "lease-stop", "agentId": AGENT,
            })).await;
            assert!(stop["success"].as_bool().unwrap());
            let terminal = timeout(WAIT, async {
                let mut noticed = false;
                loop {
                    let event = source_browser.next_matching(&["chat-messages", "chat-session-stopped"]).await;
                    if event["chatId"] != CHAT {
                        continue;
                    }
                    if event["type"] == "chat-session-stopped" {
                        break noticed;
                    }
                    noticed |= event["messages"].as_array().unwrap().iter().any(|row| row["message"]["content"] == NEXT);
                }
            }).await.unwrap();
            assert!(terminal, "Stop fanout overtook the committed following row");
            let db = Connection::open_with_flags(gate.database(CHAT), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let mut statement = db.prepare("SELECT ordinal, kind FROM transcript_rows WHERE view_id = ? ORDER BY ordinal").unwrap();
            let suffix = statement.query_map([source.as_str()], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)))
                .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
            assert!(suffix.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1));
            assert!(suffix.ends_with(&[
                (suffix.last().unwrap().0 - 1, "permission-resolved".into()),
                (suffix.last().unwrap().0, "run-ended".into()),
            ]), "{suffix:?}");
            drop(statement);
            db.close().unwrap();
            let after = recorder.loop_io();
            assert_eq!(after.opens_in_callback, before.opens_in_callback);
            assert_eq!(after.closes_in_callback, before.closes_in_callback);
            assert_eq!(after.opens_on_loop, before.opens_on_loop);
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            release.send(()).unwrap();
            timeout(WAIT, driver).await.unwrap().unwrap();
            assert_eq!(timeout(WAIT, lookup).await.unwrap().unwrap()["transcriptViewId"], cold.as_str());
            finish_child.send(()).unwrap();
            source_run.finish().unwrap();
            assert_eq!(gate.store.existing_current_view(&child.chat).unwrap().unwrap().view_id, child_view.view_id);
            controller.shutdown().await.unwrap();
        })
        .await;
}
