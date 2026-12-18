mod create_fence;
mod ledger_outcomes;

use garcon_chats::store::ChatRemovalReason;
use garcon_ledger::{
    storage_gate::{InlineIoKind, IoKind},
    store::{LedgerAdmissionError, LedgerKeyError, PinInstalledError},
};

use super::{
    super::{http_queue::start_held_run, transcript_publication::Browser},
    held::{CellEvidence, CellTrial, observe_sqlite, run_cell, wait_for_sqlite_hold},
    lifecycle_report::LifecycleCapture,
    physical_lifecycle::{serving_gate, start_managed_controller},
    *,
};

pub(super) const CELL: &str = "Existing-only readers, delayed work and bootstrap";
const CAPTURE_TARGET: &str = "1111111111111135";
const TARGET: &str = "1111111111111113";
const MISSING: &str = "1111111111111114";
const UNKNOWN: &str = "1111111111111115";

fn entry(root: &Path, chat: &str) -> NewChatRegistryEntry {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(chat).unwrap(),
        AGENT.into(),
        MODEL.into(),
        root.to_str().unwrap().into(),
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
    entry
}

async fn register(gate: &Gate<'_>, chat: &str) {
    let registry = gate.controller.chats().registry();
    gate.store.register_chat_key(chat).unwrap();
    assert!(registry.add_chat(entry(gate.root, chat)).unwrap());
    registry.flush().await.unwrap();
}

async fn seed(gate: &Gate<'_>, chat: &str, with_outcome: bool) -> TranscriptViewId {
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
    if with_outcome {
        let notice = |message: &str, detail: Value| LedgerRowDraft {
            at: AT.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(detail.into()),
            },
        };
        gate.store
            .append(
                chat,
                &view,
                &[
                    notice("Synthetic ticket source", json!({"type": "text"})),
                    notice(
                        "Synthetic ticket outcome",
                        json!({
                            "type": "script-outcome", "effectCount": 1,
                            "status": "ok", "ticketSource": true,
                            "requestViewId": view.as_str(), "requestOrdinal": 1,
                        }),
                    ),
                ],
            )
            .unwrap();
    }
    view
}

fn ticket_url(chat: &str, view: &str) -> String {
    format!("chats/ticket-source?chatId={chat}&transcriptViewId={view}&ordinal=1")
}

pub(super) async fn capture(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    capture: &mut LifecycleCapture,
) {
    let target = seed(gate, CAPTURE_TARGET, true).await;
    cold_lookup_trials(gate, healthy, CAPTURE_TARGET, &target, |trial| {
        capture.save_trial(trial);
    })
    .await;
}

async fn cold_lookup_trials(
    gate: &Gate<'_>,
    healthy: &TranscriptViewId,
    chat: &str,
    target: &TranscriptViewId,
    mut save: impl FnMut(Value),
) {
    let key = gate.store.capture_chat_key(chat).unwrap();
    let before = gate.recorder.loop_io();
    let mut inline_opens = 0;
    run_cell(
        gate,
        healthy.as_str(),
        CELL,
        &[],
        async |trial| {
            gate.store.evict_if_idle(&key).await.unwrap();
            assert!(matches!(
                gate.store.pin_installed(&key),
                Err(PinInstalledError::Admission(
                    LedgerAdmissionError::NotInstalled
                ))
            ));
            assert_eq!(
                gate.store
                    .existing_current_view(chat)
                    .unwrap()
                    .unwrap()
                    .view_id,
                *target,
            );
            let entered = if trial.force_inline {
                wait_for_sqlite_hold(
                    gate.store
                        .hold_next_io_on_loop_for_test(chat, InlineIoKind::ColdOpen)
                        .unwrap(),
                )
            } else if trial.held {
                wait_for_sqlite_hold(gate.store.hold_next_cold_open_for_test(chat).unwrap())
            } else {
                observe_sqlite(&gate.recorder, gate.database(chat), IoKind::ColdOpen)
            };
            let client = gate.client.clone();
            let view = target.to_string();
            let url = ticket_url(chat, &view);
            CellTrial {
                entered,
                run: Box::pin(async move {
                    let result = client.request("GET", &url, Value::Null).await;
                    assert_eq!(result["kind"], "found");
                    assert_eq!(result["target"]["transcriptViewId"], view);
                    assert_eq!(result["target"]["ordinal"], 2);
                    CellEvidence::Sqlite
                }),
            }
        },
        |trial| {
            let receipt = &trial["sqlite"];
            assert_eq!(receipt["kind"], "cold_open");
            assert_eq!(receipt["success"], true);
            assert_eq!(receipt["enteredOnLoop"], receipt["forcedInline"]);
            inline_opens += u64::from(receipt["forcedInline"].as_bool().unwrap());
            save(trial);
        },
    )
    .await;
    let after = gate.recorder.loop_io();
    assert_eq!(before.opens_on_loop + inline_opens, after.opens_on_loop);
    assert_eq!(before.closes_on_loop, after.closes_on_loop);
    assert_eq!(
        before.lifecycle_sqlite_on_loop + inline_opens,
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
        Err(LedgerKeyError::Admission(LedgerAdmissionError::Retired))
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
    let successor = seed(gate, TARGET, true).await;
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
            let recorder = Recorder::install(root.path());
            let _marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let healthy = seed(&gate, HEALTHY_CHAT, false).await;
            let target = seed(&gate, TARGET, true).await;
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
            let mut first_failure = None;
            cold_lookup_trials(&gate, &healthy, TARGET, &target, |trial| {
                for family in ["auth", "ping", "append"] {
                    let counts = &trial["counts"][family];
                    if counts["refusals"] != 0
                        || counts["timeouts"] != 0
                        || (trial["held"] == true && counts["beforeRelease"] == 0)
                    {
                        first_failure.get_or_insert_with(|| format!("{family}: {counts}"));
                    }
                }
            })
            .await;
            check_retired_lookup(&gate, &target).await;
            controller.shutdown().await.unwrap();
            assert!(
                first_failure.is_none(),
                "Unrelated serving stalled: {}",
                first_failure.unwrap_or_default()
            );
        })
        .await;
}

async fn start_managed_test_controller(root: &Path, provider: &Rc<Provider>) -> Controller {
    let mut config = config(root);
    config.bind_address = "127.0.0.1".into();
    config.auth_disabled = true;
    config.project_base_path = root.to_str().unwrap().into();
    let local = Rc::new(Local::new(config.project_base_path.clone(), provider));
    let resources = ControllerResources::default();
    Controller::start_with_resources(
        config,
        async move |_| Ok(Some(local as Rc<dyn ExecutionRuntimeApi>)),
        resources,
        Rc::new(Logs::default()),
        bind_listener,
    )
    .await
    .unwrap()
}

async fn open_managed_reply_fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let db = PathBuf::from(&config(root.path()).workspace_dir)
        .join("transcript-ledgers")
        .join(CHAT)
        .join("ledger-v4.sqlite");
    let provider = Rc::new(Provider::default());
    let controller = start_managed_test_controller(root.path(), &provider).await;
    let surface = controller.chats();
    let commands = &surface.execution.start_commands;
    let store = commands.transcript_store.clone();
    let ledger = commands.transcript_service.clone();
    let registered = store.register_chat_key(CHAT).unwrap();
    let mut entry = entry(root.path(), CHAT);
    let established = session();
    entry.entry.agent_session_id = Some(established.agent_session_id.clone());
    entry.entry.native_session = established.native_session.clone();
    let registry = surface.registry();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
    let pin = store.ensure_open_pinned(&registered).await.unwrap();
    let view = store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::Session {
                        detail: established,
                    },
                }],
            },
        )
        .unwrap()
        .view_id;
    drop(pin);
    Fixture {
        controller,
        provider,
        ledger,
        store,
        view,
        db,
        _root: root,
    }
}

#[tokio::test]
async fn delayed_control_receipt_and_its_fanout_survive_source_eviction_after_finished() {
    LocalSet::new()
        .run_until(async {
            timeout(WAIT, async {
                let fixture = open_managed_reply_fixture().await;
                let mut browser = Browser::connect(&fixture.controller).await;
                browser.send(json!({
                    "type": "chat-subscribe", "chatId": CHAT, "clientRequestId": "delayed-reply",
                    "transcriptViewId": fixture.view.as_str(), "afterOrdinal": 1,
                })).await;
                let subscribed = browser
                    .next_matching(&["chat-subscribed", "client-request-error"])
                    .await;
                assert_eq!(subscribed["type"], "chat-subscribed", "{subscribed}");

                let (turn, finish) = start_held_run(&fixture).await;
                finish.send(()).unwrap();
                let mut terminal_ordinal = None;
                loop {
                    let event = browser
                        .next_matching(&["chat-messages", "agent-run-finished", "agent-run-failed"])
                        .await;
                    if event["chatId"] != CHAT || event["turnId"] != turn {
                        continue;
                    }
                    if event["type"] == "chat-messages" {
                        terminal_ordinal = event["lastOrdinal"].as_u64();
                    } else {
                        assert_eq!(event["type"], "agent-run-finished");
                        assert!(
                            terminal_ordinal.is_some(),
                            "Finished preceded its terminal row"
                        );
                        break;
                    }
                }
                let terminal_ordinal = terminal_ordinal.unwrap();
                fixture.ledger.close_producer(CHAT).unwrap();

                let input = StoredControlInput {
                    content: "Synthetic delayed message".into(),
                    transcript_view_id: fixture.view.to_string(),
                    created_at: AT.into(),
                    receipt: Some(received_message_receipt()),
                };
                let key = fixture.store.capture_chat_key(CHAT).unwrap();
                fixture.store.evict_if_idle(&key).await.unwrap();
                assert!(
                    matches!(
                        fixture.store.pin_installed(&key),
                        Err(PinInstalledError::Admission(
                            LedgerAdmissionError::NotInstalled
                        ))
                    ),
                    "The source must be physically evicted before releasing the reply."
                );
                let signal = CancellationToken::new();
                fixture
                    .execution()
                    .deliver_server_control_input(CHAT, input, control_signal(&signal))
                    .await
                    .unwrap();

                let outcome = loop {
                    let frame = browser.next_matching(&["chat-messages"]).await;
                    if frame["chatId"] != CHAT || frame["transcriptViewId"] != fixture.view.as_str()
                    {
                        continue;
                    }
                    if let Some(outcome) =
                        frame["messages"].as_array().unwrap().iter().find(|row| {
                            row["message"]["detail"]["type"] == "inter-agent-message-received"
                        })
                    {
                        break outcome["ordinal"].as_u64().unwrap();
                    }
                };
                assert!(terminal_ordinal < outcome);
                let response = fixture
                    .http(
                        "GET",
                        &format!(
                            "messages?chatId={CHAT}&transcriptViewId={}&limit=20",
                            fixture.view.as_str()
                        ),
                        Value::Null,
                    )
                    .await;
                assert_eq!(response.0, 200, "{}", response.2);
                assert_eq!(response.2["transcriptViewId"], fixture.view.as_str());
                let pin = fixture
                    .store
                    .probe_existing_pinned(&key)
                    .await
                    .unwrap()
                    .unwrap();
                let rows = fixture.store.current_rows(CHAT).unwrap();
                assert!(matches!(
                    rows.iter()
                        .find(|row| row.ordinal == terminal_ordinal)
                        .unwrap()
                        .data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Finished,
                        ..
                    }
                ));
                let row = rows.iter().find(|row| row.ordinal == outcome).unwrap();
                assert_eq!(
                    notice_value(row).unwrap()["type"],
                    "inter-agent-message-received"
                );
                drop(pin);
                fixture.close().await;
            })
            .await
            .expect("Delayed reply or ordered terminal publication did not finish.");
        })
        .await;
}
