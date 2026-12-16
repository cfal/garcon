use garcon_contract::error_codes::ErrorCode;
use garcon_execution::types::AgentTurnRunnerPort;
use garcon_interface::domain_error::as_domain_error;

use super::{
    http_queue::{control, enqueue, start_held_run},
    *,
};

#[tokio::test]
async fn captures_no_steering_target_before_the_chat_has_a_native_session() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.steering_enabled.set(true);
            provider.steer_available.set(true);
            let f = Fixture::open_using(false, provider).await;
            f.producer().unwrap();
            f.ledger.begin_run(CHAT, Some("synthetic-turn")).unwrap();
            let runner = &f.controller.chats().execution.runtime.turn_runner;
            assert!(
                runner
                    .capture_steer_target(CHAT, None)
                    .await
                    .unwrap()
                    .is_none()
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn reports_an_agent_without_steering_when_capturing_a_target() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let runner = &f.controller.chats().execution.runtime.turn_runner;
            let error = runner.capture_steer_target(CHAT, None).await.unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::OPERATION_UNSUPPORTED);
            assert_eq!(error.status, 422);
            f.close().await;
        })
        .await;
}

async fn with_active_turn(ready: bool, check: impl AsyncFnOnce(&Fixture, &str)) {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.steering_enabled.set(true);
            provider.steer_available.set(ready);
            let f = Fixture::open_using(true, provider).await;
            let (turn, release) = start_held_run(&f).await;
            check(&f, &turn).await;
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

fn inline(f: &Fixture) -> Value {
    json!({"chatId":CHAT,"clientRequestId":"steer-request","clientMessageId":"steer-message",
        "content":"Synthetic steering input","transcriptViewId":f.view.as_str(),
    })
}

#[tokio::test]
async fn post_steer_returns_the_captured_current_turn_without_queue_state() {
    with_active_turn(true, async |f, turn| {
        let (status, _, reply) = f.http("POST", "steer", inline(f)).await;
        assert_eq!(status, 202, "{reply}");
        assert_eq!(reply["commandType"], "steer");
        assert_eq!(reply["chatId"], CHAT);
        assert_eq!(reply["turnId"], turn);
        assert!(reply.get("delivery").is_none());
        assert!(reply.get("control").is_none());
        assert_eq!(f.provider.steers.borrow().len(), 1);
        assert_eq!(
            f.provider.steers.borrow()[0].input,
            "Synthetic steering input"
        );
        let (status, _, _) = http_runs::request_response(
            &f.controller,
            "POST",
            "active-input",
            &inline(f).to_string(),
        )
        .await;
        assert_eq!(status, 404);
    })
    .await;
}

#[tokio::test]
async fn post_steer_queues_a_steer_the_active_turn_cannot_take_yet() {
    with_active_turn(false, async |f, _| {
        let mut input = inline(f);
        input["whenTurnUnavailable"] = json!("queue");
        let (status, _, reply) = f.http("POST", "steer", input).await;
        assert_eq!(status, 202, "{reply}");
        assert_eq!(reply["commandType"], "steer");
        assert_eq!(reply["chatId"], CHAT);
        assert_eq!(reply["delivery"], "queued");
        assert_eq!(reply["control"], control(f).await);
        let entry = &reply["control"]["queue"]["entries"][0];
        assert_eq!(entry["kind"], "steer");
        assert_eq!(entry["content"], "Synthetic steering input");
        assert!(f.provider.steers.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn queued_steer_retries_into_the_run_before_its_immediate_terminal() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.steering_enabled.set(true);
            let (held, run) = oneshot::channel();
            provider.held_terminal.set(Some(held));
            let f = Fixture::open_using(true, provider.clone()).await;
            let (status, _, response) = f.http("POST", "run", json!({
                "chatId": CHAT, "transcriptViewId": f.view.as_str(),
                "clientRequestId": "queue-steer-owner", "clientMessageId": "queue-steer-prompt",
                "command": "Synthetic active turn",
            })).await;
            assert_eq!(status, 202, "{response}");
            let turn_id = response["turnId"].as_str().unwrap();
            let run = timeout(WAIT, run).await.unwrap().unwrap();
            let mut input = inline(&f);
            input["whenTurnUnavailable"] = json!("queue");
            let (status, _, reply) = f.http("POST", "steer", input).await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["delivery"], "queued");
            timeout(WAIT, f.execution().wait_for_dispatches())
                .await
                .unwrap()
                .unwrap();
            assert!(provider.steers.borrow().is_empty());

            provider.steer_available.set(true);
            run.steerable().unwrap();
            timeout(WAIT, f.execution().wait_for_dispatches())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(turn_id));
            run.finish().unwrap();
            assert_eq!(
                provider
                    .steers
                    .borrow()
                    .iter()
                    .map(|steer| steer.input.as_str())
                    .collect::<Vec<_>>(),
                ["Synthetic steering input"],
                "the queued steer must reach this run before its terminal",
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_queue_entries_steer_consumes_the_authoritative_queue_head_idempotently() {
    with_active_turn(true, async |f, turn| {
        let entry = enqueue(f, "head").await;
        let payload = json!({"chatId":CHAT,"entryId":entry,"clientRequestId":"queued-steer",
            "transcriptViewId":f.view.as_str(),"expectedRevision":1,"expectedReorderRevision":0,
        });
        for expected in ["accepted", "duplicate"] {
            let (status, _, reply) = f.http("POST", "queue/entries/steer", payload.clone()).await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["status"], expected);
            assert_eq!(reply["turnId"], turn);
            assert_eq!(
                reply["serverInstanceId"],
                reply["control"]["serverInstanceId"]
            );
            assert_eq!(reply["control"], control(f).await);
            assert_eq!(reply["control"]["queue"]["entries"], json!([]));
            assert!(reply["control"]["queue"]["steeringEntryId"].is_null());
            assert_eq!(
                reply["control"]["queue"]["recentlyDispatched"][0]["entryId"],
                entry
            );
        }
        let steers = f.provider.steers.borrow();
        assert_eq!(steers.len(), 1);
        assert_eq!(steers[0].input, "Synthetic head");
        assert_eq!(steers[0].client_message_id, "message-head");
    })
    .await;
}

#[tokio::test]
async fn post_steer_does_not_duplicate_command_boundary_delivery_logging() {
    const CAPTURE: &str = "GARCON_TEST_CAPTURE_STEER_LOG";
    if std::env::var_os(CAPTURE).is_some() {
        with_active_turn(true, async |f, _| {
            f.provider.steer_outcome_unknown.set(true);
            let (status, _, reply) = f.http("POST", "steer", inline(f)).await;
            assert_eq!(status, 500, "{reply}");
            assert_eq!(reply["errorCode"], "STEER_OUTCOME_UNKNOWN");
            assert_eq!(f.provider.steers.borrow().len(), 1);
        })
        .await;
        return;
    }

    let (_, module) = module_path!().split_once("::").unwrap();
    let result = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("{module}::post_steer_does_not_duplicate_command_boundary_delivery_logging"),
            "--nocapture",
        ])
        .env(CAPTURE, "1")
        .env("GARCON_LOG_LEVEL", "error")
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success(),
        "{}\n{stderr}",
        String::from_utf8_lossy(&result.stdout)
    );
    let failures: Vec<_> = stderr
        .lines()
        .filter(|line| {
            line.contains("steer failed")
                || (line.contains("[routes:") && line.to_ascii_lowercase().contains("steer"))
        })
        .collect();
    assert_eq!(failures.len(), 1, "{stderr}");
    assert!(failures[0].contains("[commands:steer]"), "{stderr}");
}

#[tokio::test]
async fn deleting_a_chat_during_chat_id_steering_fences_late_acceptance() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            tokio::fs::create_dir_all(&workspace).await.unwrap();
            crate::workspace_version::open_workspace(&workspace)
                .await
                .unwrap();
            tokio::fs::write(
                workspace.join("project-settings.json"),
                json!({
                    "scriptPermissions": {
                        "scriptsEnabled":true, "scriptDefaults":{"chat_id":"allow"},
                        "localScriptLimits":{"allowWorkspaceReads":false},
                        "cliDefaults":{"rules":{}, "scope":"this-executor"}
                    }
                })
                .to_string(),
            )
            .await
            .unwrap();

            let provider = Rc::new(Provider::default());
            provider.steering_enabled.set(true);
            provider.steer_available.set(true);
            let (held, run) = oneshot::channel();
            provider.held_terminal.set(Some(held));
            let (submitted, steering) = oneshot::channel();
            let (release, pending) = oneshot::channel();
            let (accepted, returned) = oneshot::channel();
            provider
                .steer_barrier
                .set(Some(((submitted, pending), accepted)));
            let f = Fixture::open_in(root, true, provider.clone(), None, None).await;
            let (status, _, response) = f
                .http(
                    "POST",
                    "run",
                    json!({
                        "chatId":CHAT, "transcriptViewId":f.view.as_str(),
                        "clientRequestId":"discover", "clientMessageId":"discover-message",
                        "command":"Synthetic active turn",
                    }),
                )
                .await;
            assert_eq!(status, 202, "{response}");
            let run = timeout(WAIT, run).await.unwrap().unwrap();
            run.rows("<garcon-get-chat-id />").unwrap();
            timeout(WAIT, steering)
                .await
                .expect("chat ID reply was not submitted as a direct steer")
                .unwrap();
            assert_eq!(
                provider.steers.borrow()[0].input,
                format!("<garcon-chat-id>{CHAT}</garcon-chat-id>")
            );

            let (idle, settled) = oneshot::channel();
            let _listener = idle_once(f.execution(), idle);
            run.finish().unwrap();
            timeout(WAIT, settled).await.unwrap().unwrap();
            let registry = f.controller.chats().registry();
            let entry = registry.get_chat(CHAT).unwrap();
            let key = f.store.capture_chat_key(CHAT).unwrap();
            let (status, response) = timeout(
                WAIT,
                http_runs::request_json_at(
                    &f.controller,
                    "DELETE",
                    "/chats",
                    &json!({"chatId":CHAT}),
                ),
            )
            .await
            .expect("chat deletion waited for the pending steer");
            assert_eq!(status, 200, "{response}");
            assert!(!registry.has_chat(CHAT));
            assert!(!f.db.exists());

            let pin = seed_fixture_writer(&f.store, CHAT).await;
            assert!(key != f.store.capture_chat_key(CHAT).unwrap());
            f.store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(f.view.clone()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: ChatId::parse_str(CHAT).unwrap(),
                        entry,
                    })
                    .unwrap()
            );
            registry.flush().await.unwrap();
            timeout(WAIT, async {
                let mut browser = transcript_publication::Browser::connect(&f.controller).await;
                browser
                    .send(json!({
                        "type":"chat-subscribe","chatId":CHAT,"clientRequestId":"replacement",
                        "transcriptViewId":f.view.as_str(),"afterOrdinal":0,
                    }))
                    .await;
                let subscribed = browser
                    .next_matching(&["chat-subscribed", "client-request-error"])
                    .await;
                assert_eq!(subscribed["type"], "chat-subscribed", "{subscribed}");
                assert_eq!(subscribed["throughOrdinal"], 0);
                release.send(()).unwrap();
                returned.await.unwrap();
                f.ledger.drain_commit_notifications().await;
                f.controller
                    .chats()
                    .wiring_for_test()
                    .wait_for_idle()
                    .await
                    .unwrap();
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-steer","sentAt":0}))
                    .await;
                let event = browser.next_matching(&["chat-messages", "ws-pong"]).await;
                assert_eq!(event["type"], "ws-pong", "{event}");
                assert!(f.rows(CHAT).unwrap().is_empty());
            })
            .await
            .unwrap();
            drop(pin);
            f.close().await;
        })
        .await;
}
