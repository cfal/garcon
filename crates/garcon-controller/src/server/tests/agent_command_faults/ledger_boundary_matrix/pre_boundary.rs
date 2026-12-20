use garcon_chats::agent_ownership_journal_format::{AgentHandoffIntent, HandoffPhase};
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::command_ledger::command_ledger_key;
use garcon_interface::domain_error::as_domain_error;
use sha2::{Digest, Sha256};

use super::*;

const REQUEST: &str = "pending-switch";

async fn submit(f: &Fixture, id: &str, handoff: Value) -> (u16, Value) {
    let (status, _, reply) = f
        .http(
            "POST",
            "agent-handoff",
            json!({"chatId":CHAT,"clientRequestId":id,"handoff":handoff}),
        )
        .await;
    (status, reply)
}

fn current_view(f: &Fixture) -> TranscriptView {
    let _pin = fixture_writer(&f.store, CHAT).unwrap();
    f.store.current_view(CHAT).unwrap().unwrap()
}

async fn with_fixture(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(timeout(WAIT, async {
            let target = Rc::new(Provider::default());
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            check(&f).await;
            assert_eq!(f.provider.start_count.get(), 0);
            assert_eq!(target.start_count.get(), 0);
            assert!(target.resumed.borrow().is_empty());
            f.close().await;
        }))
        .await
        .unwrap();
}

async fn decide(f: &Fixture) -> (Rc<ProducerLease>, AgentHandoffIntent) {
    let surface = f.controller.chats();
    let sessions = surface.execution.runtime.registry.runtime_sessions();
    let key = f.store.capture_chat_key(CHAT).unwrap();
    let pin = f.store.probe_existing_pinned(&key).await.unwrap().unwrap();
    let source = sessions.producer(CHAT).unwrap();
    f.ledger.close_producer(CHAT).unwrap();
    assert!(source.closed());
    let head = f.store.high_watermark(CHAT).unwrap();
    drop(pin);
    let mut full = hold_io_for_test(IoKind::FullCheckpoint, f.db.clone()).unwrap();
    let (checkpoint, ()) =
        tokio::join!(f.store.checkpoint_managed_for_handoff(&key, head), async {
            full.entered().await.unwrap();
            full.release();
        });
    let checkpoint = checkpoint.unwrap();
    let mut agent_settings = settings();
    agent_settings.owner_id = "codex".into();
    let submitted = garcon_js::json::stable_stringify(&http_runs::handoff_target()["target"]);
    let intent = surface
        .ownership
        .decide_handoff(DecideHandoff {
            operation_id: "synthetic-pending-switch".into(),
            client_request_id: REQUEST.into(),
            submitted_target_hash: format!("{:x}", Sha256::digest(submitted.as_bytes())),
            chat_id: CHAT.into(),
            source: HandoffSource {
                executor_id: OptionalNullable::ABSENT,
                agent_id: AGENT.into(),
                agent_ownership_epoch: "synthetic-epoch".into(),
            },
            target: ResolvedAgentHandoffTarget {
                executor_id: OptionalNullable::some("local".into()),
                project_path: Some(f._root.path().to_str().unwrap().into()),
                agent_id: "codex".into(),
                model: MODEL.into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                agent_settings,
            },
            target_agent_ownership_epoch: "synthetic-target-epoch".into(),
            watermark: TranscriptWatermark {
                view_id: checkpoint.view_id.to_string(),
                ordinal: checkpoint.ordinal,
            },
        })
        .await
        .unwrap();
    (source, intent)
}

async fn with_decision(phase: HandoffPhase, check: impl AsyncFnOnce(&Fixture)) {
    with_fixture(async |f| exercise_decision(f, phase, check).await).await;
}

async fn exercise_decision(f: &Fixture, phase: HandoffPhase, check: impl AsyncFnOnce(&Fixture)) {
    let surface = f.controller.chats();
    let sessions = surface.execution.runtime.registry.runtime_sessions();
    let (source, mut intent) = decide(f).await;
    let ordinal = intent.watermark.ordinal;
    let original = f.rows(CHAT).unwrap();
    if phase == HandoffPhase::RegistryCommitted {
        surface
            .execution
            .handoffs
            .apply_pending_boundary_for_test(CHAT, REQUEST)
            .await
            .unwrap();
        surface
            .ownership
            .apply_handoff_decision(&intent.operation_id)
            .await
            .unwrap();
        intent.phase = phase;
        assert_eq!(
            surface
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .agent_ownership_epoch,
            intent.target.agent_ownership_epoch
        );
    }
    let journal = surface
        .registry()
        .path()
        .with_file_name("agent-ownership-journal.json");
    let decision = std::fs::read(&journal).unwrap();
    let view = current_view(f);
    let rows = f.rows(CHAT).unwrap();
    assert!(surface.ownership.has_pending(CHAT));
    assert!(!f.execution().owns_execution(CHAT));
    let mut extra = hold_io_for_test(IoKind::FullCheckpoint, f.db.clone()).unwrap();
    tokio::select! {
        () = check(f) => {},
        entered = extra.entered() => panic!("Unexpected second FULL checkpoint: {entered:?}"),
    }
    assert_eq!(current_view(f), view);
    assert_eq!(f.rows(CHAT).unwrap(), rows);
    assert_eq!(surface.ownership.pending_handoffs(), [intent]);
    assert_eq!(std::fs::read(journal).unwrap(), decision);
    assert!(source.closed());
    let Err(blocked) = sessions.producer(CHAT) else {
        panic!("Producer admitted before the switch");
    };
    assert_eq!(
        as_domain_error(blocked.as_ref()).unwrap().code,
        ErrorCode::OWNERSHIP_TRANSFER_PENDING
    );
    let (status, reply) = tokio::select! {
        reply = submit(f, REQUEST, http_runs::handoff_target()) => reply,
        entered = extra.entered() => panic!("Replay attempted another FULL checkpoint: {entered:?}"),
    };
    extra.release();
    assert_eq!(status, 200, "{reply}");
    assert!(!surface.ownership.has_pending(CHAT));
    let recovered = current_view(f);
    assert_eq!(recovered.view_id, view.view_id);
    assert_eq!(recovered.content_start_ordinal, ordinal + 2);
    let recovered_rows = f.rows(CHAT).unwrap();
    assert_eq!(recovered_rows.len(), original.len() + 1);
    assert!(recovered_rows.starts_with(&original));
    assert!(recovered_rows.starts_with(&rows));
    assert_eq!(recovered_rows.last().unwrap().data.kind(), "agent-switch");
    assert_eq!(
        surface
            .registry()
            .get_chat(CHAT)
            .unwrap()
            .agent_ownership_epoch,
        "synthetic-target-epoch"
    );
}

fn fresh_input(f: &Fixture, request: &str, ordinal: u64) -> Value {
    json!({
        "chatId": CHAT, "clientRequestId": request,
        "binding": {
            "agentOwnershipEpoch": "synthetic-epoch",
            "transcriptViewId": f.view.as_str(),
            "sessionOrdinal": ordinal,
        },
    })
}

#[tokio::test]
async fn retained_delete_returns_session_not_found_before_and_after_waiting_for_the_chat() {
    use garcon_base::json_file_store::testing::hold_rename;
    use garcon_execution::{
        command_validation_error::CommandValidationError, handoff_commands::HandoffCommands,
    };

    with_fixture(async |f| {
        let surface = f.controller.chats();
        let execution = &surface.execution;
        let session = &execution.session_commands;
        let handoffs = Rc::new(HandoffCommands {
            session: session.clone(),
            service: execution.handoffs.clone(),
            coordinator: f.execution().clone(),
            projector: execution.command_chat_projection.clone(),
        });
        let switch = json!({
            "chatId":CHAT, "clientRequestId":"switch", "handoff":http_runs::handoff_target()
        });
        let fresh = fresh_input(f, "fresh", 1);
        let run = json!({
            "chatId":CHAT, "clientRequestId":"run", "clientMessageId":"run-message",
            "transcriptViewId":f.view.as_str(), "command":"Synthetic prompt",
            "handoff":http_runs::handoff_target()
        });
        let entry = queue_input(f, "entry", "Synthetic queue input");
        let mut selecting = Box::pin(handoffs.submit_selection(
            serde_json::from_value(switch.clone()).unwrap(),
            CancellationToken::new(),
            None,
        ));
        let mut restarting = Box::pin(handoffs.fresh_session(
            serde_json::from_value(fresh.clone()).unwrap(),
            CancellationToken::new(),
        ));
        let mut running =
            Box::pin(handoffs.submit_browser_run(serde_json::from_value(run.clone()).unwrap()));
        let mut creating = Box::pin(
            execution
                .queue_commands
                .create_browser(serde_json::from_value(entry.clone()).unwrap()),
        );
        let journal = surface
            .registry()
            .path()
            .with_file_name("agent-ownership-journal.json");
        let cleanup = hold_rename(&journal, 2);
        session
            .support
            .chat_mutation_lock
            .run_exclusive_many(&[&format!("chat:{CHAT}")], || async {
                assert!(selecting.as_mut().now_or_never().is_none());
                assert!(restarting.as_mut().now_or_never().is_none());
                assert!(running.as_mut().now_or_never().is_none());
                assert!(creating.as_mut().now_or_never().is_none());
                session
                    .delete_chat_locked(
                        ChatId::parse_str(CHAT).unwrap(),
                        &surface.ownership,
                        &execution.start_commands.settings,
                    )
                    .await
                    .unwrap();
                cleanup.entered.await.unwrap();
                assert!(!surface.registry().has_chat(CHAT));
                assert!(surface.ownership.has_pending(CHAT));
                for (route, body) in [
                    ("agent-handoff", switch),
                    ("fresh-session", fresh),
                    ("run", run),
                    ("queue/entries", entry),
                ] {
                    let (status, _, reply) = f.http("POST", route, body).await;
                    assert_eq!(status, 404, "{route}: {reply}");
                    assert_eq!(reply["errorCode"], "SESSION_NOT_FOUND", "{route}: {reply}");
                    assert_eq!(reply["retryable"], false);
                }
            })
            .await;
        for error in [
            selecting.await.unwrap_err(),
            restarting.await.unwrap_err(),
            running.await.unwrap_err(),
            creating.await.unwrap_err(),
        ] {
            let missing = error.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(missing.code, ErrorCode::SESSION_NOT_FOUND);
            assert_eq!(missing.status, 404);
            assert!(!missing.retryable);
        }
        assert!(surface.ownership.has_pending(CHAT));
        cleanup.release.send(Ok(())).unwrap();
        surface.ownership.wait_for_provider_cleanup().await;
        assert!(!surface.ownership.has_pending(CHAT));
        assert!(!surface.registry().has_chat(CHAT));
    })
    .await;
}

#[tokio::test]
async fn pending_switch_refuses_reload_before_native_import_or_cutover() {
    with_decision(HandoffPhase::CommitDecided, async |f| {
        f.provider.history.borrow_mut().push(imported(
            "assistant-message",
            AT,
            "Synthetic replacement",
        ));
        let (entered, _observed) = oneshot::channel();
        let (release, permitted) = oneshot::channel();
        f.provider.import_barrier.set(Some((entered, permitted)));
        release.send(()).unwrap();
        let mut browser = Browser::connect(&f.controller).await;
        browser
            .send(json!({
                "type":"chat-reload","chatId":CHAT,"clientRequestId":"pending-reload"
            }))
            .await;
        let mut replaced = false;
        let reply = loop {
            let event = browser
                .next_matching(&[
                    "chat-transcript-replaced",
                    "chat-reloaded",
                    "client-request-error",
                ])
                .await;
            if event["type"] != "chat-transcript-replaced" {
                break event;
            }
            replaced = true;
        };
        assert_eq!(current_view(f).view_id, f.view, "{reply}");
        assert!(!replaced, "{reply}");
        assert!(f.provider.import_barrier.take().is_some(), "{reply}");
        assert_eq!(reply["type"], "client-request-error", "{reply}");
        assert_eq!(reply["clientRequestId"], "pending-reload");
        assert_eq!(reply["chatId"], CHAT);
        assert_eq!(reply["requestType"], "chat-reload");
        assert_eq!(reply["code"], "CHAT_RUNNING", "{reply}");
        assert_eq!(reply["retryable"], true);
    })
    .await;
}

#[tokio::test]
async fn pending_switch_refuses_a_different_request_before_checkpoint() {
    with_decision(HandoffPhase::CommitDecided, async |f| {
        let (status, reply) = submit(f, "competing-switch", http_runs::handoff_target()).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "OWNERSHIP_TRANSFER_PENDING", "{reply}");
        assert_eq!(reply["retryable"], true);
    })
    .await;
}

#[tokio::test]
async fn pending_switch_refuses_competing_fresh_sessions_before_checkpoint() {
    with_decision(HandoffPhase::CommitDecided, async |f| {
        for (request, ordinal) in [("competing-fresh", 1), (REQUEST, 2)] {
            let (status, _, reply) = f
                .http("POST", "fresh-session", fresh_input(f, request, ordinal))
                .await;
            assert_eq!(status, 409, "{reply}");
            assert_eq!(reply["errorCode"], "OWNERSHIP_TRANSFER_PENDING", "{reply}");
            assert_eq!(reply["retryable"], true);
        }
    })
    .await;
}

async fn reject_changed_target(f: &Fixture) {
    let mut changed = http_runs::handoff_target();
    changed["target"]["thinkingMode"] = json!("ultra");
    let (status, reply) = submit(f, REQUEST, changed).await;
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["errorCode"], "IDEMPOTENCY_CONFLICT", "{reply}");
    assert_eq!(reply["retryable"], false);
}

#[tokio::test]
async fn pending_switch_preserves_target_conflict_and_matching_replay() {
    with_decision(HandoffPhase::CommitDecided, reject_changed_target).await;
}

#[tokio::test]
async fn installed_switch_replays_the_original_epoch_without_a_new_checkpoint() {
    with_decision(HandoffPhase::RegistryCommitted, async |f| {
        reject_changed_target(f).await;
        let mut changed = http_runs::handoff_target();
        changed["expectedAgentOwnershipEpoch"] = json!("synthetic-target-epoch");
        let (status, reply) = submit(f, REQUEST, changed).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "STALE_CHAT_OWNERSHIP", "{reply}");
        assert_eq!(reply["retryable"], false);
    })
    .await;
}

#[tokio::test]
async fn pending_switch_without_a_run_receipt_cannot_admit_a_prompt() {
    with_decision(HandoffPhase::CommitDecided, async |f| {
        let ledger = &f.controller.chats().execution.runtime.command_ledger;
        let key = command_ledger_key("agent-run", CHAT, REQUEST);
        assert!(ledger.get_record(&key).await.is_none());
        let (status, _, reply) = f
            .http(
                "POST",
                "run",
                json!({
                    "chatId": CHAT, "transcriptViewId": f.view.as_str(),
                    "clientRequestId": REQUEST, "clientMessageId": "new-message",
                    "command": "Synthetic new prompt", "handoff": http_runs::handoff_target(),
                }),
            )
            .await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "OWNERSHIP_TRANSFER_PENDING", "{reply}");
        assert_eq!(reply["retryable"], true);
        assert!(ledger.get_record(&key).await.is_none());
        assert!(f.provider.resumed.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn installed_switch_preserves_the_prompt_receipt_without_dispatching_again() {
    use garcon_contract::chat_command_contracts::AgentRunCommandRequest;
    use garcon_execution::{
        agent_run_command_input::agent_run_command_payload,
        command_ledger::{LedgerAcceptInput, LedgerAcceptResult},
    };

    with_decision(HandoffPhase::RegistryCommitted, async |f| {
        let ledger = &f.controller.chats().execution.runtime.command_ledger;
        let mut body = json!({
            "chatId": CHAT, "transcriptViewId": f.view.as_str(),
            "clientRequestId": REQUEST, "clientMessageId": "prior-message",
            "command": "Synthetic accepted prompt", "handoff": http_runs::handoff_target(),
        });
        let input: AgentRunCommandRequest = serde_json::from_value(body.clone()).unwrap();
        let LedgerAcceptResult::Accepted { record } = ledger
            .accept(&LedgerAcceptInput {
                command_type: "agent-run".into(),
                chat_id: CHAT.into(),
                client_request_id: REQUEST.into(),
                payload: agent_run_command_payload(&input, "prior-message").unwrap(),
                turn_id: Some("prior-turn".into()),
                entry_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("Expected a new prompt receipt");
        };
        let (status, _, reply) = f.http("POST", "run", body.clone()).await;
        assert_eq!(status, 202, "{reply}");
        assert_eq!(reply["status"], "duplicate");
        assert_eq!(reply["turnId"], "prior-turn");
        body["command"] = json!("Changed prompt");
        let (status, _, reply) = f.http("POST", "run", body).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "IDEMPOTENCY_CONFLICT");
        assert_eq!(reply["retryable"], false);
        assert_eq!(ledger.get_record(&record.key).await.as_ref(), Some(&record));
        assert!(f.provider.resumed.borrow().is_empty());
    })
    .await;
}

fn queue_input(f: &Fixture, id: &str, content: &str) -> Value {
    json!({
        "chatId":CHAT, "transcriptViewId":f.view.as_str(), "clientRequestId":id,
        "clientMessageId": format!("message-{id}"), "content":content,
    })
}

async fn dispatch_prior_entry(f: &Fixture) -> (Value, Value) {
    let input = queue_input(f, "prior", "Synthetic prior input");
    let (idle, drained) = oneshot::channel();
    let _listener = idle_once(f.execution(), idle);
    let (status, _, first) = f.http("POST", "queue/entries", input.clone()).await;
    assert_eq!(status, 202, "{first}");
    assert_eq!(first["status"], "accepted");
    assert!(first["entryId"].is_string());
    assert!(first["acceptedAt"].is_string());
    drained.await.unwrap();
    assert_eq!(f.provider.resumed.borrow().len(), 1);
    (input, first)
}

#[tokio::test]
async fn pending_switch_rejects_a_queue_receipt_from_before_reload() {
    with_fixture(async |f| {
        let (input, first) = dispatch_prior_entry(f).await;
        let ledger = &f.controller.chats().execution.runtime.command_ledger;
        let key = command_ledger_key("queue-entry-create", CHAT, "prior");
        let receipt = ledger.get_record(&key).await.unwrap();
        assert_eq!(receipt.entry_id.as_deref(), first["entryId"].as_str());
        f.provider.history.borrow_mut().push(imported(
            "assistant-message",
            AT,
            "Synthetic replacement",
        ));
        let replacement = f
            .reload()
            .reload(CHAT, TranscriptReloadOptions::default())
            .await
            .unwrap();
        assert_ne!(replacement.view_id, f.view);
        let (_, intent) = decide(f).await;
        assert_eq!(intent.watermark.view_id, replacement.view_id.as_str());
        let control = http_queue::control(f).await;
        let (status, _, reply) = f.http("POST", "queue/entries", input).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "STALE_TRANSCRIPT_VIEW", "{reply}");
        assert_eq!(reply["retryable"], false);
        assert_eq!(ledger.get_record(&key).await.as_ref(), Some(&receipt));
        assert_eq!(http_queue::control(f).await, control);
        assert_eq!(f.provider.resumed.borrow().len(), 1);
        assert_eq!(f.controller.chats().ownership.pending_handoffs(), [intent]);
    })
    .await;
}

#[tokio::test]
async fn pending_switch_preserves_queue_receipts_and_refuses_new_entries() {
    with_fixture(async |f| {
        let (input, first) = dispatch_prior_entry(f).await;
        let before = http_queue::control(f).await;
        assert_eq!(before["queue"]["entries"], json!([]));
        assert_eq!(
            before["queue"]["recentlyDispatched"][0]["entryId"],
            first["entryId"]
        );
        assert!(!f.execution().owns_execution(CHAT));
        let (_, intent) = decide(f).await;
        let rows = f.rows(CHAT).unwrap();
        let (status, _, duplicate) = f.http("POST", "queue/entries", input).await;
        assert_eq!(status, 202, "{duplicate}");
        assert_eq!(duplicate["status"], "duplicate");
        assert_eq!(duplicate["entryId"], first["entryId"]);
        assert_eq!(duplicate["acceptedAt"], first["acceptedAt"]);
        let (status, _, conflict) = f
            .http(
                "POST",
                "queue/entries",
                queue_input(f, "prior", "Changed input"),
            )
            .await;
        assert_eq!(status, 409, "{conflict}");
        assert_eq!(conflict["errorCode"], "IDEMPOTENCY_CONFLICT");
        assert_eq!(conflict["retryable"], false);
        let (status, _, blocked) = f
            .http("POST", "queue/entries", queue_input(f, "new", "New input"))
            .await;
        assert_eq!(status, 409, "{blocked}");
        assert_eq!(blocked["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
        assert_eq!(blocked["retryable"], true);
        let surface = f.controller.chats();
        assert!(
            surface
                .execution
                .runtime
                .command_ledger
                .get_record(&command_ledger_key("queue-entry-create", CHAT, "new"))
                .await
                .is_none()
        );
        assert_eq!(http_queue::control(f).await, before);
        assert_eq!(f.provider.resumed.borrow().len(), 1);
        assert_eq!(f.rows(CHAT).unwrap(), rows);
        assert_eq!(surface.ownership.pending_handoffs(), [intent]);
    })
    .await;
}

#[tokio::test]
async fn pending_switch_allows_only_prior_queueable_steers_until_discharge() {
    LocalSet::new()
        .run_until(timeout(WAIT, async {
            let source = Rc::new(Provider::default());
            let target = Rc::new(Provider::default());
            source.steering_enabled.set(true);
            target.steering_enabled.set(true);
            let f = Fixture::open_fixture(true, source, Some((&target, "codex"))).await;
            let post = async |id: &str, content: &str| {
                f.http(
                    "POST",
                    "steer",
                    json!({
                        "chatId":CHAT, "transcriptViewId":f.view.as_str(), "clientRequestId":id,
                        "clientMessageId":format!("message-{id}"), "content":content,
                        "whenTurnUnavailable":"queue"
                    }),
                )
                .await
            };
            let dispatch = async |id: &str| {
                let (idle, drained) = oneshot::channel();
                let _listener = idle_once(f.execution(), idle);
                let (status, _, reply) = post(id, "Synthetic steer").await;
                assert_eq!(status, 202, "{reply}");
                assert_eq!(reply["status"], "accepted");
                assert_eq!(reply["delivery"], "queued");
                assert!(reply["entryId"].is_string());
                drained.await.unwrap();
                assert_eq!(http_queue::control(&f).await["queue"]["entries"], json!([]));
                reply
            };
            let prior = dispatch("prior").await;
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            assert!(!f.execution().owns_execution(CHAT));
            let (_, intent) = decide(&f).await;
            let before = http_queue::control(&f).await;
            let (status, _, duplicate) = post("prior", "Synthetic steer").await;
            assert_eq!(status, 202, "{duplicate}");
            assert_eq!(duplicate["status"], "duplicate");
            assert_eq!(duplicate["entryId"], prior["entryId"]);
            let (status, _, conflict) = post("prior", "Changed steer").await;
            assert_eq!(status, 409, "{conflict}");
            assert_eq!(conflict["errorCode"], "IDEMPOTENCY_CONFLICT");
            assert_eq!(conflict["retryable"], false);
            let (status, _, refused) = post("new", "Synthetic steer").await;
            assert_eq!(status, 409, "{refused}");
            assert_eq!(refused["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
            assert_eq!(refused["retryable"], true);
            let surface = f.controller.chats();
            let ledger = &surface.execution.runtime.command_ledger;
            let key = command_ledger_key("steer", CHAT, "new");
            assert!(ledger.get_record(&key).await.is_none());
            assert_eq!(http_queue::control(&f).await, before);
            assert_eq!(surface.ownership.pending_handoffs(), [intent]);
            assert_eq!(target.start_count.get(), 0);
            let (status, reply) = submit(&f, REQUEST, http_runs::handoff_target()).await;
            assert_eq!(status, 200, "{reply}");
            assert!(!surface.ownership.has_pending(CHAT));
            let (finish, terminal) = oneshot::channel();
            target.start_reply_after_terminal.set(Some(terminal));
            finish.send(Ok(())).unwrap();
            let accepted = dispatch("new").await;
            let receipt = ledger.get_record(&key).await.unwrap();
            assert_eq!(receipt.entry_id.as_deref(), accepted["entryId"].as_str());
            assert_eq!(target.start_count.get(), 1);
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            f.close().await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn pending_switch_refuses_a_scheduled_queue_create() {
    use garcon_contract::scheduled_prompts::ScheduledPromptBusyBehavior;
    use garcon_execution::scheduled_prompts::dispatcher::{
        ScheduledExistingChatInput, ScheduledPromptCommands,
    };

    with_decision(HandoffPhase::CommitDecided, async |f| {
        let surface = f.controller.chats();
        let reservation = f.execution().reserve_transcript_snapshot(CHAT).unwrap();
        assert!(f.execution().owns_execution(CHAT));
        let result = surface
            .scheduled_prompt_commands()
            .submit_scheduled_existing_chat(ScheduledExistingChatInput {
                chat_id: CHAT.into(),
                transcript_view_id: Some(f.view.to_string()),
                command: "Synthetic scheduled follow-up".into(),
                busy_behavior: ScheduledPromptBusyBehavior::Queue,
                expected_selection: None,
                workflow_grant: None,
                client_request_id: "scheduled".into(),
                client_message_id: "scheduled-message".into(),
            })
            .await;
        f.execution()
            .release_transcript_snapshot(&reservation)
            .await
            .unwrap();
        let error = result.unwrap_err();
        let domain = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(domain.code, ErrorCode::OWNERSHIP_TRANSFER_PENDING);
        assert_eq!(domain.status, 409);
        assert!(domain.retryable);
        assert!(
            surface
                .execution
                .runtime
                .command_ledger
                .get_record(&command_ledger_key("queue-entry-create", CHAT, "scheduled"))
                .await
                .is_none()
        );
        assert_eq!(http_queue::control(f).await["queue"]["entries"], json!([]));
    })
    .await;
}
