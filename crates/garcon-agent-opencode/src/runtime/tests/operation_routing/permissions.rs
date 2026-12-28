use super::*;
use crate::permissions::OPENCODE_PERMISSION_KEYS;

fn permission(id: &str, session: &str, request: &str, message: &str, call_id: &str) -> Value {
    event(
        "permission.asked",
        id,
        json!({
            "sessionID": session, "requestID": request, "permission": "bash",
            "tool": {"messageID": message, "callID": call_id},
        }),
    )
}

#[tokio::test(start_paused = true)]
async fn passes_comprehensive_bypass_permission_rules_at_session_creation() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["sess-1"]).await;
            let events = Operation::default();
            fixture
                .start(
                    &events,
                    "run-bypass",
                    "test command",
                    "123",
                    PermissionMode::BypassPermissions,
                )
                .await
                .unwrap();
            let rules: Vec<_> = OPENCODE_PERMISSION_KEYS
                .iter()
                .map(|key| {
                    json!({
                        "permission": key, "pattern": "*",
                        "action": "allow",
                    })
                })
                .chain([
                    json!({"permission":"opencode_session_move","pattern":"*","action":"deny"}),
                ])
                .collect();
            let create = parameters(fixture.client(), OpenCodeRequest::SessionCreate, 0);
            assert_eq!(create["permission"], json!(rules));
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::SessionCreate),
                1
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

async fn manual_start(fixture: &mut Fixture, events: &Operation, command: &str) {
    fixture
        .start(
            events,
            "run-manual",
            command,
            "chat-manual",
            PermissionMode::ManualBypass,
        )
        .await
        .unwrap();
    let part = fixture.part_id(0).to_owned();
    fixture
        .push_prompt("evt_prompt_manual", "user-manual", &part, "sess-1", command)
        .await;
    fixture.push(event("message.updated", "evt_assistant_manual", json!({
        "sessionID": "sess-1", "info": {"id": "assistant-manual", "role": "assistant", "parentID": "user-manual"},
    }))).await;
}

#[tokio::test(start_paused = true)]
async fn auto_replies_once_for_manual_bypass_permission_events_without_emitting_a_permission_row() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["sess-1"]).await;
            let published = Operation::default();
            manual_start(&mut fixture, &published, "test command").await;
            fixture
                .push(permission(
                    "evt_permission_manual",
                    "sess-1",
                    "req-manual",
                    "assistant-manual",
                    "call-manual",
                ))
                .await;
            wait_for(|| called(&[fixture.client()], OpenCodeRequest::PermissionReply) == 1).await;
            let actual = parameters(fixture.client(), OpenCodeRequest::PermissionReply, 0);
            assert_eq!(actual["requestID"], "req-manual");
            assert_eq!(actual["reply"], "once");
            assert!(!published.types().contains(&"permission"));
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn drops_and_warns_for_a_permission_naming_a_message_outside_its_turn() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["sess-1"]).await;
            let published = Operation::default();
            fixture
                .start(
                    &published,
                    "run-foreign",
                    "test command",
                    "123",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            let part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt(
                    "evt_foreign_prompt",
                    "user-foreign",
                    &part,
                    "sess-1",
                    "test command",
                )
                .await;
            fixture
                .push(permission(
                    "evt_foreign_permission",
                    "sess-1",
                    "req-foreign",
                    "user-foreign",
                    "call-foreign",
                ))
                .await;
            let warning = "Ignoring an OpenCode permission for a message outside its turn";
            wait_for(|| {
                fixture
                    .diagnostics
                    .warned(warning, "evt_foreign_permission")
            })
            .await;
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(
                warnings,
                [(
                    warning.into(),
                    json!({
                        "agentSessionId": "sess-1",
                        "eventId": "evt_foreign_permission",
                        "toolMessageId": "user-foreign",
                    })
                )]
            );
            assert!(!published.types().contains(&"permission"));
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::PermissionReply),
                0
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn isolates_a_failed_manual_bypass_reply_without_stalling_the_global_event_stream() {
    LocalSet::new().run_until(async {
        let mut fixture = fixture(&["sess-1", "sess-2"]).await;
        let manual = Operation::default();
        let healthy = Operation::default();
        let slot = Cell::new(None);
        let pending = HeldReply::install(&slot);
        fixture.client().answer(OpenCodeRequest::PermissionReply, Answer::Held(slot.take().unwrap()));

        fixture.start(&manual, "run-manual", "manual command", "chat-manual", PermissionMode::ManualBypass)
            .await.unwrap();
        fixture.start(&healthy, "run-healthy", "healthy command", "chat-healthy", PermissionMode::Default)
            .await.unwrap();
        let part = fixture.part_id(0).to_owned();
        fixture.push_prompt("evt_manual_prompt", "user-manual", &part, "sess-1", "manual command").await;
        fixture.push(event("message.updated", "evt_manual_assistant", json!({
            "sessionID": "sess-1", "info": {"id": "assistant-manual", "role": "assistant", "parentID": "user-manual"},
        }))).await;
        fixture.push(permission("evt_0001", "sess-1", "req-manual", "assistant-manual", "call-manual")).await;
        wait_for(|| called(&[fixture.client()], OpenCodeRequest::PermissionReply) == 1).await;

        fixture.push(event("message.updated", "evt_0002", json!({
            "sessionID": "sess-2", "info": {"id": "user-2", "role": "user"},
        }))).await;
        let part = fixture.part_id(1).to_owned();
        fixture.push_prompt("evt_0003", "user-2", &part, "sess-2", "healthy command").await;
        fixture.push(event("message.updated", "evt_0004", json!({
            "sessionID": "sess-2", "info": {"id": "assistant-2", "role": "assistant", "parentID": "user-2"},
        }))).await;
        fixture.push_terminal("evt_0005", "assistant-2", "user-2", "sess-2").await;
        fixture.settle().await;
        wait_for(|| healthy.ended()).await;
        assert_finished(&healthy, "run-healthy");
        assert!(!manual.ended());

        pending.send(Err(error("Error", "permission endpoint failed"))).await;
        wait_for(|| manual.ended()).await;
        assert!(manual.json().contains("could not confirm"));
        assert!(manual.permissions().is_empty());
        assert_eq!(called(&[fixture.client()], OpenCodeRequest::SessionAbort), 1);
        assert_eq!(fixture.client().subscriptions.borrow().len(), 1);
        fixture.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn switching_out_of_manual_bypass_asks_on_the_current_turn() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["sess-1"]).await;
            let published = Operation::default();
            manual_start(&mut fixture, &published, "test command").await;
            fixture.runtime.update_session_settings(
                "sess-1",
                crate::runtime_types::OpenCodeSessionSettingsPatch {
                    permission_mode: Some(PermissionMode::Default),
                },
            );
            fixture
                .push(permission(
                    "evt_ask",
                    "sess-1",
                    "req-ask",
                    "assistant-manual",
                    "call-ask",
                ))
                .await;
            wait_for(|| !published.permissions().is_empty()).await;
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::PermissionReply),
                0
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

enum ApprovalOutcome {
    Bypass,
    Delivered,
    Timeout,
    Pending,
    Answered,
    RepliedDuringLookup,
    Unknown,
}

async fn reconcile_automatic_reply(outcome: ApprovalOutcome) -> ExecutorResult<()> {
    let mut fixture = fixture(&["sess-1"]).await;
    let published = Operation::default();
    manual_start(&mut fixture, &published, "test command").await;
    let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
    fixture.client().scripted.replace(Some(send));
    fixture
        .push(permission(
            "evt_auto",
            "sess-1",
            "req-auto",
            "assistant-manual",
            "call-auto",
        ))
        .await;
    let pending = requests
        .recv()
        .await
        .ok_or_else(|| error("Error", "Missing permission reply"))?;
    assert_eq!(pending.operation, OpenCodeRequest::PermissionReply);
    let bypass = matches!(outcome, ApprovalOutcome::Bypass);
    fixture.runtime.update_session_settings(
        "sess-1",
        crate::runtime_types::OpenCodeSessionSettingsPatch {
            permission_mode: Some(if bypass {
                PermissionMode::BypassPermissions
            } else {
                PermissionMode::Default
            }),
        },
    );
    tokio::task::yield_now().await;
    assert!(!pending.signal.aborted());
    assert!(published.permissions().is_empty());
    assert!(requests.is_empty());
    if bypass || matches!(outcome, ApprovalOutcome::Delivered) {
        fixture.client().scripted.take();
        pending.settle(Ok(OpenCodeSdkResult::success(Value::Null, 204)));
    } else {
        if matches!(outcome, ApprovalOutcome::Timeout) {
            tokio::time::advance(std::time::Duration::from_millis(600)).await;
            fixture
                .push(event("server.heartbeat", "evt_heartbeat", json!({})))
                .await;
            tokio::time::advance(std::time::Duration::from_millis(500)).await;
            wait_for(|| pending.signal.aborted()).await;
        } else {
            pending.settle(Ok(OpenCodeSdkResult::thrown(
                json!({"message":"connection lost"}),
            )));
        }
        wait_for(|| !requests.is_empty() || published.ended()).await;
        let lookup = requests
            .try_recv()
            .map_err(|_| error("Error", "No permission status check"))?;
        assert_eq!(lookup.operation, OpenCodeRequest::PermissionList);
        assert_eq!(lookup.parameters["sessionID"], "sess-1");
        fixture.client().scripted.take();
        if matches!(outcome, ApprovalOutcome::RepliedDuringLookup) {
            fixture
                .push(event(
                    "permission.replied",
                    "evt_reply",
                    json!({
                        "sessionID":"sess-1","requestID":"req-auto","reply":"once"
                    }),
                ))
                .await;
        }
        match outcome {
            ApprovalOutcome::Pending
            | ApprovalOutcome::Timeout
            | ApprovalOutcome::RepliedDuringLookup => {
                lookup.success(json!([{"sessionID":"sess-1","id":"req-auto"}]))
            }
            ApprovalOutcome::Unknown => {
                lookup.settle(Err(error("Error", "permission status unavailable")))
            }
            _ => lookup.success(json!([])),
        }
    }
    wait_for(|| fixture.runtime.decisions.automatic_replies_finished()).await;
    match outcome {
        ApprovalOutcome::Delivered
        | ApprovalOutcome::Bypass
        | ApprovalOutcome::Answered
        | ApprovalOutcome::RepliedDuringLookup => {
            assert!(published.permissions().is_empty());
            assert!(fixture.runtime.is_running("sess-1"));
        }
        ApprovalOutcome::Unknown | ApprovalOutcome::Pending | ApprovalOutcome::Timeout => {
            assert!(published.permissions().is_empty());
            wait_for(|| published.ended()).await;
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::SessionAbort),
                1
            );
            assert!(published.json().contains("could not confirm"));
            assert!(!fixture.runtime.is_running("sess-1"));
        }
    }
    if !matches!(
        outcome,
        ApprovalOutcome::Unknown | ApprovalOutcome::Pending | ApprovalOutcome::Timeout
    ) {
        fixture
            .push_terminal("evt_finish", "assistant-manual", "user-manual", "sess-1")
            .await;
        fixture.settle().await;
        wait_for(|| published.ended()).await;
        assert_finished(&published, "run-manual");
    }
    fixture.runtime.shutdown().await;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_before_dispatch_restores_the_dialog() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["sess-1"]).await;
            let published = Operation::default();
            manual_start(&mut fixture, &published, "test command").await;
            let event = permission(
                "evt_auto",
                "sess-1",
                "req-auto",
                "assistant-manual",
                "call-auto",
            );
            fixture.runtime.handle_global_event(
                fixture.instance.client.clone(),
                crate::sse_events::unwrap_global_event(&event)
                    .ok_or_else(|| error("Error", "missing event"))?,
            )?;
            fixture.runtime.update_session_settings(
                "sess-1",
                crate::runtime_types::OpenCodeSessionSettingsPatch {
                    permission_mode: Some(PermissionMode::Default),
                },
            );
            wait_for(|| fixture.runtime.decisions.automatic_replies_finished()).await;
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::PermissionReply),
                0
            );
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::PermissionList),
                0
            );
            assert!(fixture.runtime.is_running("sess-1"));
            assert_eq!(published.permissions().len(), 1);
            published.permissions()[0].decision.respond(allow()).await?;
            assert_eq!(
                parameters(fixture.client(), OpenCodeRequest::PermissionReply, 0)["requestID"],
                "req-auto"
            );
            fixture.runtime.shutdown().await;
            Ok(())
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_waits_for_sent_reply() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Delivered))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_stops_on_timeout_with_open_request() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Timeout))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_stops_after_lost_reply_with_open_request() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Pending))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_continues_after_an_answer() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Answered))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_honors_a_reply_during_lookup() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(
            ApprovalOutcome::RepliedDuringLookup,
        ))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_stops_when_status_is_unknown() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Unknown))
        .await
}

#[tokio::test(start_paused = true)]
async fn leaving_manual_bypass_for_bypass_keeps_the_automatic_reply() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(reconcile_automatic_reply(ApprovalOutcome::Bypass))
        .await
}
