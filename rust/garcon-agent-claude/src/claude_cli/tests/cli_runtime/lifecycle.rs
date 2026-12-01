// The provider run boundaries and permission titles of `cli-runtime.test.js`.

use futures::FutureExt;
use garcon_agents_common::execution::runtime_events::runtime_operation;
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_contract::chat_modes::PermissionMode;

use super::*;

fn frames(batch: &[serde_json::Value]) -> String {
    batch.iter().map(|frame| format!("{frame}\n")).collect()
}

fn permission_request(request_id: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut request = json!({
        "type":"control_request","request_id":request_id,
        "request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"printf ok"},"tool_use_id":"tool-1"},
    });
    for (key, value) in extra.as_object().into_iter().flatten() {
        request["request"][key] = value.clone();
    }
    request
}

async fn deny(events: &Events, index: usize) {
    events
        .decision(index)
        .respond(PermissionDecisionPayload {
            allow: false,
            always_allow: None,
            response: None,
        })
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn tlv5_l07_10_test_07_claude_retirement_releases_routes_and_deadlines_without_touching_a_peer()
 {
    const PEER: &str = "peer-session";
    const PEER_CHAT: &str = "peer-chat";
    const NATIVE_PERMISSION: &str = "reused-cli-request";
    let spawner = Spawner::shared();
    let peer = FakeClaude::new();
    spawner.then(peer.clone());
    let runtime = runtime(Rc::new(Recorder::default()));

    run(spawner.clone(), async {
        let peer_events = Events::default();
        let mut request = start_request(PEER, peer_events.operation("peer-run"));
        request.execution.chat_id = PEER_CHAT.into();
        let peer_run = start(&runtime, request);
        let peer_input = enqueue_input_started(&peer).await;
        peer.push(permission_request(NATIVE_PERMISSION, json!({})));
        until(|| peer_events.permissions().len() == 1).await;
        let peer_id = peer_events
            .decision(0)
            .permission_occurrence_id()
            .to_owned();
        assert_eq!(peer_events.types(), ["steerable", "permission"]);
        let peer_writes = peer.writes().len();

        for cycle in 0..32 {
            let fake = FakeClaude::new();
            spawner.then(fake.clone());
            let events = Events::default();
            let run_id = format!("retiring-{cycle}");
            let publish = events.operation(&run_id).publish;
            let callback = Rc::downgrade(&publish);
            let retired_run = start(
                &runtime,
                start_request(SESSION, runtime_operation(run_id, publish)),
            );
            enqueue_input_started(&fake).await;
            fake.push(permission_request(NATIVE_PERMISSION, json!({})));
            until(|| events.permissions().len() == 1).await;
            let decision = events.decision(0);
            let occurrence = decision.permission_occurrence_id().to_owned();
            assert_ne!(occurrence, peer_id);

            let session = runtime.session(SESSION).unwrap();
            let turn = session.active_turn.borrow().clone().unwrap();
            let process = Rc::downgrade(&session.process.borrow().as_ref().unwrap().identity);
            let control = runtime.control.request(
                SESSION,
                json!({"subtype":"synthetic_pending"}).into(),
                Default::default(),
            );
            let interrupt = abort(&runtime, SESSION);
            until(|| {
                fake.writes()
                    .iter()
                    .any(|frame| frame["request"]["subtype"] == "interrupt")
            })
            .await;
            let pending = fake
                .writes()
                .into_iter()
                .find(|frame| frame["request"]["subtype"] == "synthetic_pending")
                .unwrap();
            assert!(!interrupt.is_finished());

            runtime
                .release_session(CHAT_ID, Some(SESSION))
                .await
                .unwrap();
            assert_eq!(retired_run.await.unwrap().unwrap(), SESSION);
            assert!(!interrupt.await.unwrap().unwrap());
            assert_eq!(
                control.await.unwrap_err().to_string(),
                "Claude CLI process was retired"
            );
            assert!(
                turn.abort_timer.take().is_none(),
                "cycle {cycle} retained an abort deadline"
            );
            assert!(!runtime.control.handle_response(
                SESSION,
                &json!({"response": {
                    "request_id": pending["request_id"], "subtype": "success", "response": {},
                }})
            ));
            assert_eq!(
                decision
                    .respond(PermissionDecisionPayload {
                        allow: true,
                        always_allow: None,
                        response: None,
                    })
                    .await
                    .unwrap_err()
                    .to_string(),
                "Claude permission occurrence is no longer pending"
            );
            let permissions = events.permissions();
            assert_eq!(permissions.len(), 2);
            assert_matches(
                &permissions[1..],
                &[json!({"kind":"cancelled","permissionOccurrenceId":occurrence})],
            );
            assert_eq!(fake.end_count(), 1);

            let retired_session = Rc::downgrade(&session);
            drop((session, turn, events, decision));
            until(|| {
                retired_session.upgrade().is_none()
                    && process.upgrade().is_none()
                    && callback.upgrade().is_none()
            })
            .await;
            until(|| {
                runtime
                    .retirements
                    .wait(SESSION, PEER_CHAT)
                    .now_or_never()
                    .is_some_and(|result| result.is_ok())
            })
            .await;
            assert_eq!(
                runtime
                    .sessions
                    .borrow()
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                [PEER]
            );
            assert_eq!(
                runtime
                    .pending_permissions
                    .borrow()
                    .iter()
                    .map(|pending| pending.permission_occurrence_id.as_str())
                    .collect::<Vec<_>>(),
                [peer_id.as_str()]
            );
            assert_eq!(peer_events.types(), ["steerable", "permission"]);
            assert_eq!(peer.writes().len(), peer_writes);
        }

        deny(&peer_events, 0).await;
        assert_eq!(
            peer.writes().last().unwrap()["response"]["request_id"],
            NATIVE_PERMISSION
        );
        enqueue_assistant_and_result(
            &peer,
            peer_input["uuid"].as_str().unwrap(),
            "Peer completed.",
        );
        enqueue_provider_state(&peer, "idle");
        assert_eq!(peer_run.await.unwrap().unwrap(), PEER);
        assert_eq!(
            peer_events.terminal(),
            [(
                "peer-run".into(),
                Outcome::Finished(Some("Peer completed.".into()))
            )]
        );
        runtime.shutdown().await.unwrap();
        assert!(runtime.sessions.borrow().is_empty());
        assert!(runtime.pending_permissions.borrow().is_empty());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn tlv5_l07_06_claude_unit_01_keeps_routing_continuation_output_until_claude_reports_provider_idle()
 {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-continuation")));
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_provider_state(&fixture.fake, "running");
        fixture.fake.push_raw(&frames(&[
            json!({"type":"system","subtype":"background_tasks_changed",
                "tasks":[{"task_id":"background-build","task_type":"local_bash"}]}),
            json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
            json!({"type":"system","subtype":"task_notification","task_id":"background-build","status":"completed"}),
            json!({"type":"assistant","content":[{"type":"text","text":"Background build started."}]}),
            json!({"type":"result","subtype":"success","is_error":false,"user_message_uuid":input["uuid"],
                "result":"Background build started."}),
        ]));
        until(|| published.contents().contains(&Some("Background build started.".into()))).await;
        assert!(published.terminal().is_empty());
        assert!(running(&fixture.runtime, SESSION));

        fixture.fake.push_raw(&frames(&[
            json!({"type":"assistant","content":[{"type":"text","text":"Background build finished."}]}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"Background build finished."}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ]));
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_matches(&published.messages(), &[
            json!({"type":"assistant-message","content":"Background build started."}),
            json!({"type":"assistant-message","content":"Background build finished."}),
        ]);
        assert_eq!(
            published.terminal(),
            [("run-continuation".to_owned(), Outcome::Finished(Some("Background build finished.".into())))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_at_idle_when_a_background_task_completed_before_the_input_result() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-background-completed")));
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_provider_state(&fixture.fake, "running");
        fixture.fake.push_raw(&frames(&[
            json!({"type":"system","subtype":"background_tasks_changed",
                "tasks":[{"task_id":"timed-out-watch","task_type":"local_bash"}]}),
            json!({"type":"assistant","content":[{"type":"text","text":"Watch moved to the background."}]}),
            json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
            json!({"type":"system","subtype":"task_notification","task_id":"timed-out-watch","status":"completed"}),
            json!({"type":"assistant","content":[{"type":"text","text":"Checks passed; merged."}]}),
            json!({"type":"result","subtype":"success","is_error":false,"user_message_uuid":input["uuid"],
                "result":"Checks passed; merged."}),
        ]));
        until(|| published.contents().contains(&Some("Checks passed; merged.".into()))).await;
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(
            published.terminal(),
            [("run-background-completed".to_owned(), Outcome::Finished(Some("Checks passed; merged.".into())))]
        );
        assert!(fixture.logger.at("info").iter().all(|(message, _)| message != "Claude CLI became idle while a background continuation remains pending"));
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_waiting_at_idle_while_a_background_task_is_still_running() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-background-pending")));
        let input = enqueue_input_started(&fixture.fake).await;
        enqueue_provider_state(&fixture.fake, "running");
        fixture.fake.push_raw(&frames(&[
            json!({"type":"system","subtype":"background_tasks_changed",
                "tasks":[{"task_id":"long-build","task_type":"local_bash"}]}),
            json!({"type":"assistant","content":[{"type":"text","text":"Build launched in the background."}]}),
            json!({"type":"result","subtype":"success","is_error":false,"user_message_uuid":input["uuid"],
                "result":"Build launched in the background."}),
        ]));
        until(|| published.contents().contains(&Some("Build launched in the background.".into()))).await;
        enqueue_provider_state(&fixture.fake, "idle");
        let pending = "Claude CLI became idle while a background continuation remains pending";
        until(|| fixture.logger.fields("info", pending).is_some()).await;
        assert!(published.terminal().is_empty());
        assert!(running(&fixture.runtime, SESSION));
        assert_logged(&fixture.logger, "info", pending, json!({"backgroundTaskCount":1}));

        fixture.fake.push_raw(&frames(&[
            json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
            json!({"type":"system","subtype":"session_state_changed","state":"running"}),
            json!({"type":"assistant","content":[{"type":"text","text":"Build finished."}]}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"Build finished."}),
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        ]));
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(
            published.terminal(),
            [("run-background-pending".to_owned(), Outcome::Finished(Some("Build finished.".into())))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn tlv5_l07_05_claude_unit_01_logs_and_retires_provider_activity_without_an_active_garcon_turn()
 {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        enqueue_provider_state(&fixture.fake, "running");
        enqueue_provider_state(&fixture.fake, "requires_action");
        let activity = "Claude CLI emitted provider activity without an active Garcon turn";
        until(|| fixture.logger.fields("warn", activity).is_some()).await;
        assert_eq!(fixture.fake.end_count(), 0);
        enqueue_provider_state(&fixture.fake, "idle");
        until(|| fixture.fake.end_count() == 1).await;
        assert_logged(
            &fixture.logger,
            "warn",
            activity,
            json!({"chatId": CHAT_ID, "next": "running"}),
        );
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn tlv5_perm_09_claude_unit_01_rejects_and_logs_a_permission_without_an_active_operation() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-1")));
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        let writes_before = fixture.fake.writes().len();

        fixture.fake.push(json!({
            "type":"control_request","request_id":"sensitive-native-request-id",
            "request":{"subtype":"can_use_tool","tool_name":"Bash",
                "input":{"command":"sensitive-command-must-not-be-logged"},"tool_use_id":"sensitive-tool-id"},
        }));
        until(|| fixture.fake.writes().len() > writes_before).await;
        assert!(published.permissions().is_empty());
        let warnings: Vec<_> = fixture.logger.at("warn").into_iter()
            .filter(|(message, _)| message.contains("permission"))
            .collect();
        assert_eq!(warnings.len(), 1);
        assert!(matches(&warnings[0].1, &json!({"chatId": CHAT_ID, "eventType": "permission"})));
        let warnings = serde_json::to_string(&warnings).unwrap();
        for sensitive in ["sensitive-native-request-id", "sensitive-tool-id", "sensitive-command-must-not-be-logged"] {
            assert!(!warnings.contains(sensitive));
        }
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_result_correlated_to_another_user_input() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-correlated-result")),
        );
        let input = enqueue_input_started(&fixture.fake).await;
        fixture
            .fake
            .push(json!({"type":"result","subtype":"success","is_error":false,
            "user_message_uuid":"another-input","result":"unrelated response"}));
        until(|| {
            fixture
                .logger
                .fields("warn", "Claude CLI emitted a result for another user input")
                .is_some()
        })
        .await;
        assert!(published.terminal().is_empty());
        assert!(running(&fixture.runtime, SESSION));

        fixture
            .fake
            .push(json!({"type":"result","subtype":"success","is_error":false,
            "user_message_uuid":input["uuid"],"result":"correlated response"}));
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(
            published.terminal(),
            [(
                "run-correlated-result".to_owned(),
                Outcome::Finished(Some("correlated response".into()))
            )]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn cancels_a_pending_permission_when_claude_abandons_its_control_request() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-permission-cancel")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture
            .fake
            .push(permission_request("cli-permission-1", json!({})));
        until(|| published.permissions().len() == 1).await;
        assert_eq!(published.permission_kinds(), ["requested"]);

        fixture
            .fake
            .push(json!({"type":"control_cancel_request","request_id":"cli-permission-1"}));
        until(|| published.permissions().len() == 2).await;
        assert_eq!(published.permission_kinds(), ["requested", "cancelled"]);

        fixture
            .fake
            .push(json!({"type":"result","is_error":false,"result":"done"}));
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn publishes_the_reason_claude_code_gives_for_a_permission_it_raises_in_bypass_mode() {
    let fixture = fixture();
    let published = Events::default();
    let mut request = start_request(SESSION, published.operation("run-permission-reason"));
    request.execution.permission_mode = PermissionMode::BypassPermissions;
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, request);
        enqueue_input_started(&fixture.fake).await;
        let raise = |request_id: &str, reason: Option<serde_json::Value>| {
            let extra = reason.map_or_else(|| json!({}), |reason| json!({
                "input": {"command": "rm -rf $D/*"}, "tool_use_id": format!("tool-{request_id}"), "decision_reason": reason,
            }));
            fixture.fake.push(permission_request(request_id, extra));
        };
        raise("with-reason", Some(json!("  Dangerous rm operation on possibly-empty variable path: $D/*  ")));
        raise("blank-reason", Some(json!("   ")));
        raise("non-string-reason", Some(json!({"reason": "not text"})));
        raise("no-reason", None);
        until(|| published.permissions().len() == 4).await;
        let lifecycles = published.permissions();
        assert_eq!(published.permission_kinds(), ["requested"; 4]);
        assert_eq!(
            lifecycles[0]["reason"],
            "Dangerous rm operation on possibly-empty variable path: $D/*"
        );
        assert!(lifecycles[1..].iter().all(|lifecycle| lifecycle.get("reason").is_none()));

        for index in 0..4 {
            deny(&published, index).await;
        }
        fixture.fake.push(json!({"type":"result","is_error":false,"result":"done"}));
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == &b'-',
            14 => byte == &b'4',
            19 => b"89ab".contains(byte),
            _ => byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase(),
        })
}

#[tokio::test(start_paused = true)]
async fn tlv5_perm_01_claude_unit_01_tlv5_perm_04_claude_unit_01_keeps_reused_cli_permission_ids_bound_to_separate_decision_capabilities()
 {
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, events.operation("run-1")));
        enqueue_input_started(&fixture.fake).await;
        let raise = || {
            fixture.fake.push(json!({
                "type":"control_request","request_id":"cli-permission-reused",
                "request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"printf reused"},
                    "tool_use_id":"tool-reused"},
            }));
        };
        raise();
        until(|| events.permissions().len() == 1).await;
        raise();
        until(|| events.permissions().len() == 2).await;

        let occurrences: Vec<String> = events.permissions().iter()
            .map(|lifecycle| lifecycle["permissionOccurrenceId"].as_str().unwrap().to_owned())
            .collect();
        assert!(occurrences.iter().all(|id| is_uuid_v4(id)));
        assert_ne!(occurrences[0], occurrences[1]);
        assert!(occurrences.iter().all(|id| id != "cli-permission-reused"));

        events.decision(0).respond(PermissionDecisionPayload { allow: true, always_allow: Some(false), response: None }).await.unwrap();
        assert_eq!(
            events.decision(0).respond(PermissionDecisionPayload { allow: false, always_allow: None, response: None }).await.unwrap_err().to_string(),
            "Claude permission occurrence is no longer pending"
        );
        deny(&events, 1).await;

        let writes = fixture.fake.writes();
        let responses: Vec<&str> = writes
            .iter()
            .filter(|message| message["type"] == "control_response" && message["response"]["request_id"] == "cli-permission-reused")
            .map(|message| message["response"]["response"]["behavior"].as_str().unwrap())
            .collect();
        assert_eq!(responses, ["allow", "deny"]);

        fixture.fake.push(json!({"type":"result","is_error":false,"result":"done"}));
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn cancels_a_pending_permission_after_name_settles_the_turn() {
    for stdout_failure in [false, true] {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(
                &fixture.runtime,
                start_request(SESSION, published.operation("run-permission")),
            );
            enqueue_input_started(&fixture.fake).await;
            fixture
                .fake
                .push(permission_request("cli-permission-1", json!({})));
            until(|| published.permissions().len() == 1).await;
            assert_eq!(published.permission_kinds(), ["requested"]);

            if stdout_failure {
                fixture.fake.fail_stdout("reader exploded");
            } else {
                fixture
                    .fake
                    .push(json!({"type":"result","is_error":false,"result":"done"}));
                enqueue_provider_state(&fixture.fake, "idle");
            }
            turn.await.unwrap().unwrap();
            until(|| published.permissions().len() == 2).await;
            assert_eq!(published.permission_kinds(), ["requested", "cancelled"]);
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn fails_an_active_turn_when_a_permission_response_cannot_flush() {
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, events.operation("run-1")),
        );
        enqueue_input_started(&fixture.fake).await;
        fixture
            .fake
            .push(permission_request("cli-permission-1", json!({})));
        until(|| events.permissions().len() == 1).await;
        assert!(matches(
            &events.permissions()[0],
            &json!({"kind": "requested"})
        ));
        fixture.fake.fails_next_write("permission flush exploded");

        assert_eq!(
            events
                .decision(0)
                .respond(PermissionDecisionPayload {
                    allow: true,
                    always_allow: Some(false),
                    response: None
                })
                .await
                .unwrap_err()
                .to_string(),
            "permission flush exploded"
        );
        turn.await.unwrap().unwrap();
        assert_eq!(
            events.failures(),
            ["Claude CLI write failed: permission flush exploded"]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_and_retires_the_process_when_init_reports_an_unexpected_session_id() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-wrong-session")),
        );
        fixture
            .fake
            .push(json!({"type":"system","subtype":"init","session_id":"wrong-session"}));
        assert_eq!(
            turn.await.unwrap().unwrap_err().to_string(),
            "Claude CLI process was retired"
        );
        assert_eq!(
            published.failures(),
            ["Unexpected Claude session ID: wrong-session"]
        );
        assert_eq!(fixture.fake.end_count(), 1);
        assert!(!running(&fixture.runtime, SESSION));
    })
    .await;
}
