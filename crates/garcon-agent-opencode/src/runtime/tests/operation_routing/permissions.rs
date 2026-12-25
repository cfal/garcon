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
            let rules: Vec<_> = OPENCODE_PERMISSION_KEYS.iter().map(|key| json!({
            "permission": key, "pattern": "*",
            "action": if matches!(*key, "plan_enter" | "plan_exit") { "deny" } else { "allow" },
        })).collect();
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
        assert_eq!(manual.terminal(), Some(Terminal::Failed {
            run: "run-manual".into(),
            error: Some(AgentRunFailureDetail {
                code: "PROVIDER_FAILURE".into(),
                message: Some("permission endpoint failed".into()),
            }),
        }));
        let rows = manual.rows();
        assert!(rows.iter().any(|row| matches(row, &json!({
            "message": {"type": "error", "content": "permission endpoint failed"},
            "providerMeta": {"entryId": "assistant-manual"},
        }))), "{rows:?}");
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
