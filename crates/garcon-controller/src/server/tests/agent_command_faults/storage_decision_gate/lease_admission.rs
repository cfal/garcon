use std::sync::atomic::{AtomicBool, Ordering};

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
use garcon_ledger::{
    service::RetiredPermissionControl,
    storage_gate::{InlineIoKind, IoKind, Recorder},
};
use rusqlite::{Connection, OpenFlags};

use super::{
    super::{Fixture, START, http_queue},
    held::{
        CellEvidence, CellTrial, EnteredHold, TrialSpec, TrialVariant, observe_sqlite, run_cell,
        wait_for_sqlite_hold,
    },
    physical_lifecycle::seed_writer,
    *,
};

#[tokio::test]
async fn reports_a_definitely_undelivered_permission_when_pinned_claim_restoration_fails() {
    use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};

    LocalSet::new()
        .run_until(async {
            let mut resources = ControllerResources::default();
            resources.startup_observer.store_constructor =
                Some(Box::new(TranscriptLedgerStore::new_managed));
            let f = Fixture::open_with_resources(
                tempfile::tempdir().unwrap(),
                true,
                Rc::new(Provider::default()),
                None,
                None,
                resources,
            )
            .await;
            assert!(f.store.uses_managed_residency());
            f.provider.request_permission.set(true);
            let (turn, finish_run) = http_queue::start_held_run(&f).await;
            let occurrence = "synthetic-permission";
            let instance = http_queue::control(&f).await["serverInstanceId"].clone();
            f.ledger
                .fail_next_permission_restore_read_for_test(RetiredPermissionControl {
                    chat_id: CHAT.into(),
                    view_id: f.view.clone(),
                    run_id: turn.clone(),
                    permission_occurrence_id: occurrence.into(),
                });
            let (entered, wait_entered) = oneshot::channel();
            let (release, wait_release) = oneshot::channel();
            f.provider
                .before_permission_response
                .set(Some(Box::new(move || {
                    Box::pin(async move {
                        entered.send(()).unwrap();
                        wait_release.await?;
                        Err(AgentCallError::new(
                            AgentDeliveryOutcome::NotDispatched,
                            "Synthetic executor refusal before permission delivery",
                        )
                        .into())
                    })
                })));
            let request = json!({
                "clientRequestId": "pinned-permission-decision", "chatId": CHAT,
                "permissionOccurrenceId": occurrence, "allow": true, "alwaysAllow": false,
                "control": { "serverInstanceId": instance, "chatId": CHAT,
                    "runId": turn, "permissionOccurrenceId": occurrence },
            });
            let decide = f.http("POST", "permissions/decision", request.clone());
            let key = f.ledger.capture_chat_key(CHAT).unwrap();
            let (first, ()) = timeout(WAIT, async {
                tokio::join!(decide, async {
                    wait_entered.await.unwrap();
                    f.store.evict_if_idle(&key).await.unwrap();
                    drop(f.store.pin_installed(&key).unwrap());
                    release.send(()).unwrap();
                })
            })
            .await
            .unwrap();
            let replay = f.http("POST", "permissions/decision", request).await;
            assert_eq!(
                (first.0, &first.2["errorCode"], &first.2["retryable"]),
                (
                    503,
                    &json!("PERMISSION_DECISION_NOT_DELIVERED"),
                    &json!(true)
                ),
                "{}",
                first.2
            );
            assert_eq!(
                (replay.0, &replay.2["errorCode"]),
                (409, &json!("PERMISSION_NOT_ACTIONABLE")),
                "{}",
                replay.2
            );
            assert!(f.provider.decisions.borrow().is_empty());
            let db = Connection::open_with_flags(&f.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let permission_rows: String = db
                .query_row(
                    "SELECT group_concat(kind, ',') FROM (SELECT kind FROM transcript_rows
                 WHERE view_id = ? AND kind LIKE 'permission-%' ORDER BY ordinal)",
                    [f.view.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(permission_rows, "permission-requested");
            db.close().unwrap();
            finish_run.send(()).unwrap();
            f.close().await;
        })
        .await;
}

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
        self.chats
            .get_chat(chat)
            .map(|chat| WorkingDirectoryBinding {
                agent_id: chat.agent_id,
                executor_id: chat.executor_id.as_option().cloned(),
                epoch: chat.agent_ownership_epoch,
                project_path: chat.project_path,
            })
    }

    fn existing_view_id(&self, chat: &str) -> ExecutionOperationResult<Option<TranscriptViewId>> {
        Ok(self
            .store
            .existing_current_view(chat)?
            .map(|view| view.view_id))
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
        self.ledger.append_notice(
            chat,
            view,
            TranscriptNoticeInput {
                title: Some(title),
                content,
                detail: None,
                at: None,
            },
        )?;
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
            let actual: i64 = db
                .query_row(
                    "SELECT max(ordinal) FROM transcript_rows WHERE view_id = ?",
                    [f.view.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(u64::try_from(actual).unwrap(), expected);
            db.close().unwrap();
            f.close().await;
        })
        .await;
}

const COLD: &str = "1111111111111113";
const NEXT: &str = "Synthetic row immediately after the embedded start command";
const LEASE_CELL: &str = "Lease and synchronous callback admission";
const LOCAL: &[TrialVariant] = &[TrialVariant {
    name: "local",
    inline_control: true,
}];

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
            let mut resources = ControllerResources::default();
            resources.startup_observer.store_constructor =
                Some(Box::new(TranscriptLedgerStore::new_managed));
            let controller = Controller::start_with_resources(
                config,
                async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
                resources,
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
            let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let (_, cold) = seed_writer(&gate, COLD).await;
            run_cell(
                &gate,
                healthy.as_str(),
                LEASE_CELL,
                LOCAL,
                async |spec| arm_local(&gate, provider.clone(), &cold, spec).await,
                |_| {},
            )
            .await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn arm_local<'a>(
    gate: &'a Gate<'_>,
    provider: Rc<Provider>,
    cold: &'a TranscriptViewId,
    spec: TrialSpec,
) -> CellTrial<'a> {
    assert_eq!(spec.variant, Some("local"));
    let chat = format!(
        "{:016}",
        1_111_111_111_112_000_u64 + 2 * spec.number as u64 + u64::from(spec.held)
    );
    let (source_key, source) = seed_writer(gate, &chat).await;
    let mut source_browser = gate.client.subscribe(&chat, source.as_str(), 1).await;
    provider.request_permission.set(true);
    let decisions = provider.decisions.borrow().len();
    let (held_run, source_run) = oneshot::channel();
    provider.held_terminal.set(Some(held_run));
    let (status, receipt) = gate
        .client
        .exchange(
            "POST",
            "chats/run",
            json!({
                "chatId": chat, "transcriptViewId": source.as_str(), "clientRequestId": "lease-run",
                "clientMessageId": "lease-input", "command": "Synthetic held source run",
            }),
        )
        .await;
    assert_eq!(status, 202, "{receipt}");
    let run = receipt["turnId"].as_str().unwrap().to_owned();
    let source_run = timeout(WAIT, source_run).await.unwrap().unwrap();
    assert_eq!(
        gate.ledger.active_run_id(&chat).as_deref(),
        Some(run.as_str())
    );
    let claim_context = gate
        .client
        .request("GET", &format!("chats/queue?chatId={chat}"), Value::Null)
        .await;
    let (child_started, wait_child) = oneshot::channel();
    provider.start.set(Some(child_started));
    let (finish_child, hold_child) = oneshot::channel();
    provider.start_release.set(Some(hold_child));
    let source_lease = gate
        .controller
        .chats()
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(&chat)
        .unwrap();
    let cold_key = gate.store.capture_chat_key(COLD).unwrap();
    gate.store.evict_if_idle(&cold_key).await.unwrap();
    assert!(gate.store.pin_installed(&cold_key).is_err());

    let entered = if spec.force_inline {
        wait_for_sqlite_hold(
            gate.store
                .hold_next_io_on_loop_for_test(COLD, InlineIoKind::ColdOpen)
                .unwrap(),
        )
    } else if spec.held {
        wait_for_sqlite_hold(gate.store.hold_next_cold_open_for_test(COLD).unwrap())
    } else {
        observe_sqlite(gate.recorder, gate.database(COLD), IoKind::ColdOpen)
    };
    let released = Arc::new(AtomicBool::new(false));
    let (observed, wait_entered) = oneshot::channel();
    CellTrial {
        entered: Box::pin({
            let released = released.clone();
            async move {
                let EnteredHold { at, release } = entered.await;
                observed.send(()).unwrap();
                EnteredHold {
                    at,
                    release: Box::new(move || {
                        released.store(true, Ordering::Release);
                        release();
                    }),
                }
            }
        }),
        run: Box::pin(async move {
            let before = gate.recorder.loop_io();
            let publish = |content| {
                garcon_interface::producer::AgentProducerSink::publish(
                    source_lease.as_ref(),
                    AgentProducerEvent::Rows {
                        rows: vec![garcon_interface::producer::AgentProducedRow {
                            message: super::super::message("assistant-message", AT, content),
                            provider_meta: None,
                        }],
                    },
                )
            };
            let cold_view = cold.to_string();
            let lookup = tokio::spawn({
                let client = gate.client.clone();
                async move {
                    client
                        .request(
                            "GET",
                            &format!(
                                "chats/messages?chatId={COLD}&limit=1&transcriptViewId={cold_view}"
                            ),
                            Value::Null,
                        )
                        .await
                }
            });
            timeout(WAIT, wait_entered).await.unwrap().unwrap();
            publish(START).unwrap();
            publish(NEXT).unwrap();
            let child = timeout(WAIT, wait_child)
                .await
                .expect("delegated child did not reach provider start during cold open")
                .unwrap();
            assert_ne!(child.chat, chat);
            let child_view = gate
                .store
                .existing_current_view(&child.chat)
                .unwrap()
                .unwrap();
            let rows = gate.store.current_rows(&child.chat).unwrap();
            assert!(rows.iter().any(|row| {
                super::super::notice_value(row)
                    .is_some_and(|notice| notice["phase"] == "starting-agent")
            }));
            let child_key = gate.store.capture_chat_key(&child.chat).unwrap();
            gate.store.evict_if_idle(&source_key).await.unwrap();
            gate.store.evict_if_idle(&child_key).await.unwrap();
            drop(gate.store.pin_installed(&source_key).unwrap());
            drop(gate.store.pin_installed(&child_key).unwrap());

            let occurrence = "synthetic-permission";
            let permission = gate.client.request("POST", "chats/permissions/decision", json!({
                "clientRequestId": "lease-decision", "chatId": chat, "permissionOccurrenceId": occurrence,
                "allow": true, "alwaysAllow": false, "control": {
                    "serverInstanceId": claim_context["control"]["serverInstanceId"], "chatId": chat,
                    "runId": run, "permissionOccurrenceId": occurrence,
                },
            })).await;
            assert_eq!(permission["status"], "accepted");
            assert_eq!(provider.decisions.borrow().len(), decisions + 1);
            let stop = gate
                .client
                .request(
                    "POST",
                    "chats/stop",
                    json!({
                        "chatId": chat, "clientRequestId": "lease-stop", "agentId": AGENT,
                    }),
                )
                .await;
            assert!(stop["success"].as_bool().unwrap());
            let next_ordinal = timeout(WAIT, async {
                let mut next_ordinal = None;
                loop {
                    let event = source_browser
                        .next_matching(&["chat-messages", "chat-session-stopped"])
                        .await;
                    if event["chatId"] != chat {
                        continue;
                    }
                    if event["type"] == "chat-session-stopped" {
                        break next_ordinal.expect("Stop fanout overtook the following row");
                    }
                    for row in event["messages"].as_array().unwrap() {
                        if row["message"]["content"] == NEXT {
                            assert_eq!(event["transcriptViewId"], source.as_str());
                            assert!(
                                next_ordinal
                                    .replace(row["ordinal"].as_u64().unwrap())
                                    .is_none()
                            );
                        }
                    }
                }
            })
            .await
            .unwrap();
            let db =
                Connection::open_with_flags(gate.database(&chat), OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            let mut statement = db
                .prepare(
                    "SELECT ordinal, kind FROM transcript_rows WHERE view_id = ? ORDER BY ordinal",
                )
                .unwrap();
            let suffix = statement
                .query_map([source.as_str()], |row| {
                    let ordinal: i64 = row.get(0)?;
                    let ordinal = u64::try_from(ordinal)
                        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, ordinal))?;
                    Ok((ordinal, row.get::<_, String>(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert!(suffix.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1));
            let persisted_next: String = db
                .query_row(
                    "SELECT json_extract(payload_json, '$.value.content') FROM transcript_rows
                     WHERE view_id = ? AND ordinal = ? AND kind = 'provider-row'",
                    (source.as_str(), i64::try_from(next_ordinal).unwrap()),
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(persisted_next, NEXT);
            assert!(
                suffix.ends_with(&[
                    (suffix.last().unwrap().0 - 1, "permission-resolved".into()),
                    (suffix.last().unwrap().0, "run-ended".into()),
                ]),
                "{suffix:?}"
            );
            drop(statement);
            db.close().unwrap();
            if spec.held && !spec.force_inline {
                assert!(
                    !released.load(Ordering::Acquire),
                    "callbacks did not settle during the cold-open hold"
                );
                assert!(!lookup.is_finished(), "the cold lookup escaped its hold");
            }
            assert_eq!(
                timeout(WAIT, lookup).await.unwrap().unwrap()["transcriptViewId"],
                cold.as_str()
            );
            let after = gate.recorder.loop_io();
            assert_eq!(after.opens_in_callback, before.opens_in_callback);
            assert_eq!(after.closes_in_callback, before.closes_in_callback);
            assert_eq!(
                after.opens_on_loop,
                before.opens_on_loop + u64::from(spec.force_inline)
            );
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            finish_child.send(()).unwrap();
            source_run.finish().unwrap();
            assert_eq!(
                gate.store
                    .existing_current_view(&child.chat)
                    .unwrap()
                    .unwrap()
                    .view_id,
                child_view.view_id
            );
            CellEvidence::Sqlite
        }),
    }
}
