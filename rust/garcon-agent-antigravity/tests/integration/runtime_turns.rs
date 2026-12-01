use crate::{
    acp_runtime_harness::*,
    fake_antigravity_agent::{self, CancelReply, Deferred, permission_options},
    support,
};
use garcon_agents_common::acp::runtime_types::{
    AcpProjectPathUpdateRequest, AcpSessionSettingsPatch,
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse,
};
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::producer::{AgentProviderPermissionLifecycle, AgentRequestedPermission};
use serde_json::json;
use std::rc::Rc;

fn end_prompt(fake: &fake_antigravity_agent::FakeAntigravityAgent, _: &str) {
    fake.end_prompt("end_turn", None);
}

fn chunk(text: &str) -> serde_json::Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

#[tokio::test]
async fn authenticates_applies_model_and_mode_and_sends_images_inline() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(session_id, chunk("Hello."));
            fake.end_prompt("end_turn", None);
        });

        let mut request = h.request();
        request.model = "gemini-test-high".into();
        request.permission_mode = PermissionMode::AcceptEdits;
        request.images = Some(vec![image("dot.png", "image/png")]);
        let started = h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;

        assert_eq!(started.agent_session_id, "session-1");
        assert_eq!(
            h.agent.requests("authenticate")[0]["params"],
            json!({ "methodId": "oauth-personal" })
        );
        assert_eq!(
            h.agent.requests("session/set_model")[0]["params"],
            json!({ "sessionId": "session-1", "modelId": "gemini-test-high" })
        );
        assert_eq!(
            h.agent.requests("session/set_config_option")[0]["params"],
            json!({ "sessionId": "session-1", "configId": "mode", "value": "accept-edits" })
        );
        assert_eq!(
            h.agent.requests("session/prompt")[0]["params"],
            json!({
                "sessionId": "session-1",
                "prompt": [
                    { "type": "text", "text": "Do the thing." },
                    { "type": "image", "mimeType": "image/png", "data": "AAAA" },
                ],
            })
        );
        assert_eq!(
            run_ended(&h.events),
            [json!({
                "type": "run-ended", "runId": "run-1", "outcome": "finished",
                "finalResponse": { "type": "text", "text": "Hello." },
            })]
        );
    })
    .await;
}

#[tokio::test]
async fn publishes_prose_between_pending_tools_without_including_it_in_the_final_response() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, id| {
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "send", "name": "send_message", "rawInput": { "Recipient": "peer" } }),
            );
            fake.update(id, chunk("Intermediate prose"));
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "task", "name": "manage_task", "rawInput": { "Action": "kill" } }),
            );
            fake.update(id, chunk("Final answer"));
            fake.end_prompt("end_turn", None);
        });

        h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;
        let answers: Vec<_> = published_messages(&h.events)
            .into_iter()
            .filter(|message| message["type"] == "assistant-message")
            .map(|message| message["content"].clone())
            .collect();
        assert_eq!(answers, ["Intermediate prose", "Final answer"]);
        assert_eq!(
            run_ended(&h.events)[0]["finalResponse"],
            json!({ "type": "text", "text": "Final answer" })
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn publishes_pending_rows_separately_so_an_aggregate_flush_cannot_exceed_the_executor_frame_limit()
 {
    support::bounded(async {
        let h = Harness::default();
        let value = "x".repeat(512 * 1024);
        let count = 33;
        h.agent.on_prompt(move |fake, id| {
            for index in 0..count {
                fake.update(
                    id,
                    json!({ "sessionUpdate": "tool_call", "toolCallId": format!("pending-{index}"), "rawInput": { "value": value } }),
                );
            }
            fake.end_prompt("end_turn", None);
        });

        h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;
        let rows = row_events(&h.events);
        assert_eq!(rows.len(), count);
        for (index, rows) in rows.iter().enumerate() {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["toolId"], format!("pending-{index}"));
        }
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

async fn orders_pending_tools(mode: PermissionMode, expected: &[&str]) {
    let h = Harness::default();
    h.agent.on_prompt(|fake, id| {
        fake.update(
            id,
            json!({ "sessionUpdate": "tool_call", "toolCallId": "send", "name": "send_message", "rawInput": { "Recipient": "peer" } }),
        );
        fake.update(
            id,
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "Checking permissions" } }),
        );
        fake.request_permission(id, "cmd");
        fake.update(
            id,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "send", "status": "completed", "rawInput": { "Message": "Hello" } }),
        );
        fake.end_prompt("end_turn", None);
    });

    let mut request = h.request();
    request.permission_mode = mode;
    h.runtime.start_session(h.starting(request)).await.unwrap();
    wait_ended(&h.events, 1).await;
    assert_eq!(published_order(&h.events), expected);
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn orders_pending_tools_at_durable_but_not_automatic_permissions_default() {
    support::bounded(orders_pending_tools(
        PermissionMode::Default,
        &[
            "external-tool-use",
            "assistant-message",
            "permission",
            "tool-result",
        ],
    ))
    .await;
}

#[tokio::test]
async fn orders_pending_tools_at_durable_but_not_automatic_permissions_bypass_permissions() {
    support::bounded(orders_pending_tools(
        PermissionMode::BypassPermissions,
        &["agent-message-tool-use", "assistant-message", "tool-result"],
    ))
    .await;
}

#[tokio::test]
async fn keeps_a_streamed_answer_whole_across_stderr_while_a_tool_is_pending() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, id| {
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "send", "name": "send_message" }),
            );
            fake.update(
                id,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "**Report" } }),
            );
        });

        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| h.converter.updates.get() == 2).await;
        h.agent.stderr("Diagnostic");
        wait_for(|| {
            h.events.borrow().iter().any(|event| match event {
                AgentRuntimeEvent::Rows { rows } => rows.iter().any(|row| row_is(row, "error")),
                _ => false,
            })
        })
        .await;
        h.agent.update(&started.agent_session_id, chunk(" complete**"));
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        assert_eq!(
            message_types(&h.events),
            ["external-tool-use", "error", "assistant-message"]
        );
        assert_eq!(
            run_ended(&h.events)[0]["finalResponse"]["text"],
            "**Report complete**"
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn leaves_the_requested_call_and_newer_calls_open_to_later_identity_and_arguments() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, id| {
            fake.update(id, json!({ "sessionUpdate": "tool_call", "toolCallId": "first" }));
            fake.update(id, chunk("Before approval"));
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "preview", "title": "Run update_steps", "rawInput": { "steps": [] } }),
            );
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "after", "name": "send_message", "rawInput": { "Recipient": "peer" } }),
            );
            fake.request_tool_permission(id, json!({ "toolCallId": "preview" }), permission_options(), "permission-1");
        });

        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| count(&h.events, "permission") > 0).await;
        let (lifecycle, decision) = interactive_permission(&h.events);
        assert_eq!(permission_kind(&lifecycle), "requested");
        assert_eq!(requested_tool_json(&lifecycle)["type"], "unknown-tool-use");
        let messages = published_messages(&h.events);
        assert_eq!(messages.len(), 2);
        assert_eq!(pick(&messages[0], &["toolId"]), json!({ "toolId": "first" }));
        assert_eq!(
            pick(&messages[1], &["type", "content"]),
            json!({ "type": "assistant-message", "content": "Before approval" })
        );
        respond(decision, true).await;
        h.agent.update(
            &started.agent_session_id,
            json!({
                "sessionUpdate": "tool_call_update", "toolCallId": "preview",
                "_meta": { "is_mcp_tool_call": true }, "rawInput": { "server": "docs", "tool": "lookup" },
            }),
        );
        h.agent.update(
            &started.agent_session_id,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "after", "rawInput": { "Message": "Hello" }, "status": "completed" }),
        );
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        let messages = published_messages(&h.events);
        let tail = &messages[2..];
        assert_eq!(tail.len(), 3);
        assert_eq!(
            pick(&tail[0], &["type", "server"]),
            json!({ "type": "mcp-tool-use", "server": "docs" })
        );
        assert_eq!(
            pick(&tail[1], &["type", "message"]),
            json!({ "type": "agent-message-tool-use", "message": "Hello" })
        );
        assert_eq!(tail[2]["type"], "tool-result");
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn publishes_unrelated_pending_calls_before_the_controller_can_record_a_successful_permission_response()
 {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, id| {
            fake.request_permission(id, "cmd");
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "later", "name": "send_message", "rawInput": { "Recipient": "peer" } }),
            );
            fake.update(
                id,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "**Report" } }),
            );
        });

        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| h.converter.updates.get() == 2).await;
        let (_, decision) = interactive_permission(&h.events);
        respond(decision, true).await;
        let messages = published_messages(&h.events);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["toolId"], "later");
        h.agent.update(&started.agent_session_id, chunk(" complete**"));
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        assert_eq!(
            run_ended(&h.events)[0]["finalResponse"]["text"],
            "**Report complete**"
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_freeze_a_newer_plan_while_approving_an_already_published_command() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, id| {
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "cmd", "name": "run_command", "rawInput": { "CommandLine": "echo test" } }),
            );
            fake.update(
                id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "plan", "title": "Run update_steps" }),
            );
            fake.request_permission(id, "cmd");
        });

        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| count(&h.events, "permission") > 0).await;
        let (_, decision) = interactive_permission(&h.events);
        respond(decision, true).await;
        h.agent.update(
            &started.agent_session_id,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "plan", "rawInput": { "steps": [] }, "status": "completed" }),
        );
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        assert_eq!(
            message_types(&h.events),
            ["bash-tool-use", "update-plan-tool-use", "tool-result"]
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn sends_an_image_only_message_without_an_empty_text_part() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);

        let mut request = h.request();
        request.command = "  ".into();
        request.images = Some(vec![image("dot.png", "image/png")]);
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;

        assert_eq!(
            h.agent.requests("session/prompt")[0]["params"]["prompt"],
            json!([{ "type": "image", "mimeType": "image/png", "data": "AAAA" }])
        );
    })
    .await;
}

#[tokio::test]
async fn skips_a_model_call_that_would_not_change_the_session_but_always_sets_the_mode() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);

        let mut request = h.request();
        request.model = "gemini-test-low".into();
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;

        assert!(h.agent.requests("session/set_model").is_empty());
        assert_eq!(
            h.agent
                .requests("session/set_config_option")
                .iter()
                .map(|frame| frame["params"]["value"].clone())
                .collect::<Vec<_>>(),
            ["default"]
        );
    })
    .await;
}

#[tokio::test]
async fn rejects_a_model_the_account_does_not_offer_before_prompting() {
    support::bounded(async {
        let h = Harness::default();
        let mut request = h.request();
        request.model = "gemini-missing".into();
        let result = h.runtime.start_session(h.starting(request)).await;
        assert_eq!(
            failure(result).as_deref(),
            Some("Antigravity model gemini-missing is not available for this account.")
        );
        assert!(h.agent.requests("session/prompt").is_empty());
    })
    .await;
}

#[tokio::test]
async fn answers_a_denial_with_the_agent_defined_deny_option() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, session_id| fake.request_permission(session_id, "tool-1"));

        h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| count(&h.events, "permission") > 0).await;
        let (lifecycle, decision) = interactive_permission(&h.events);
        assert_eq!(permission_kind(&lifecycle), "requested");
        assert_eq!(
            pick(&requested_tool_json(&lifecycle), &["type", "command"]),
            json!({ "type": "bash-tool-use", "command": "echo synthetic" })
        );

        respond(decision, false).await;
        wait_for(|| h.agent.answers("permission-1").len() == 1).await;
        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "deny" } }))
        );
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
    })
    .await;
}

#[tokio::test]
async fn leaves_non_edit_requests_to_the_user_in_accept_edits_where_agy_approves_edits_itself() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, session_id| fake.request_permission(session_id, "tool-1"));

        let mut request = h.request();
        request.permission_mode = PermissionMode::AcceptEdits;
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_for(|| count(&h.events, "permission") > 0).await;

        assert!(h.agent.answers("permission-1").is_empty());
        assert_eq!(
            h.agent.requests("session/set_config_option")[0]["params"]["value"],
            "accept-edits"
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn applies_the_mode_after_a_resume_that_reports_no_config_options() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;
        h.runtime.release_session("chat-1", Some(&started.agent_session_id));
        h.agent.resume_config_options.replace(None);

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        h.runtime
            .run_turn(h.resuming(request, &started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(
            h.agent.requests("session/set_config_option").iter().map(|frame| frame["params"].clone()).collect::<Vec<_>>(),
            [
                json!({ "sessionId": started.agent_session_id, "configId": "mode", "value": "default" }),
                json!({ "sessionId": started.agent_session_id, "configId": "mode", "value": "plan" }),
            ]
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn auto_approves_with_the_allow_option_in_bypass_modes() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, session_id| fake.request_permission(session_id, "tool-1"));

        let mut request = h.request();
        request.permission_mode = PermissionMode::BypassPermissions;
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_for(|| h.agent.answers("permission-1").len() == 1).await;
        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "allow" } }))
        );
        assert_eq!(count(&h.events, "permission"), 0);
        // Bypass runs in agy's default mode; the runtime answers its requests.
        assert_eq!(
            h.agent
                .requests("session/set_config_option")
                .iter()
                .map(|frame| frame["params"]["value"].clone())
                .collect::<Vec<_>>(),
            ["default"]
        );
        h.agent.end_prompt("end_turn", None);
    })
    .await;
}

#[tokio::test]
async fn approves_once_in_bypass_even_when_a_persistent_grant_is_offered() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.request_permission_with(
                session_id,
                "tool-1",
                json!([
                    { "optionId": "always", "name": "Always", "kind": "allow_always" },
                    { "optionId": "once", "name": "Once", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                ]),
            );
        });

        let mut request = h.request();
        request.permission_mode = PermissionMode::BypassPermissions;
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_for(|| h.agent.answers("permission-1").len() == 1).await;
        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "once" } }))
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_reinterpret_an_executor_error_when_the_same_pipe_read_also_carries_later_output()
{
    support::bounded(async {
        let h = Harness::default();
        let started = h.runtime.start_session(h.start()).await.unwrap();
        let agent = h.agent.clone();
        let id = started.agent_session_id.clone();
        agent.batch_output(|| {
            agent.update(&id, chunk("\n\u{26a0} agent executor error: model failed"));
            agent.end_prompt("end_turn", None);
            agent.update(&id, chunk("Late output."));
        });
        wait_ended(&h.events, 1).await;
        assert_eq!(outcomes(&h.events), ["failed"]);
        let messages = published_messages(&h.events);
        let contents = |kind: &str| -> Vec<serde_json::Value> {
            messages
                .iter()
                .filter(|message| message["type"] == kind)
                .map(|message| message["content"].clone())
                .collect()
        };
        let errors = contents("error");
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0]
                .as_str()
                .is_some_and(|text| text.contains("model failed")),
            "{errors:?}"
        );
        assert_eq!(contents("assistant-message"), ["Late output."]);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn keeps_the_arguments_an_auto_approved_permission_request_carried() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(
                session_id,
                json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "name": "run_command", "kind": "execute", "status": "pending" }),
            );
            fake.request_permission(session_id, "tool-1");
            fake.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed", "rawOutput": { "output": "synthetic" } }),
            );
            fake.end_prompt("end_turn", None);
        });

        let mut request = h.request();
        request.permission_mode = PermissionMode::BypassPermissions;
        h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;

        let rows = published_messages(&h.events);
        let bash = rows
            .iter()
            .find(|message| message["type"] == "bash-tool-use")
            .expect("a command row");
        assert_eq!(pick(bash, &["command"]), json!({ "command": "echo synthetic" }));
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_resume_in_an_unconfirmed_default_mode_when_the_native_options_omit_mode() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.add_session("restored");
        h.agent.resume_config_options.replace(Some(Vec::new()));
        h.agent.config_reply.replace(Some(json!({})));
        h.agent.on_prompt(end_prompt);
        assert_rejects(
            h.runtime.run_turn(h.resume("restored")).await,
            "did not confirm",
        );
        assert_eq!(
            h.agent.requests("session/set_config_option")[0]["params"]["value"],
            "default"
        );
        assert!(h.agent.requests("session/prompt").is_empty());
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn refuses_a_mode_the_session_does_not_offer_instead_of_running_in_another_one() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .mode_options
            .replace(vec![json!({ "value": "default" })]);
        h.agent.on_prompt(end_prompt);

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let result = h.runtime.start_session(h.starting(request)).await;
        assert_eq!(
            failure(result).as_deref(),
            Some("Antigravity does not offer the plan mode for this session.")
        );
        assert!(h.agent.requests("session/prompt").is_empty());
    })
    .await;
}

#[tokio::test]
async fn rejects_malformed_mode_options_instead_of_treating_them_as_omitted() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        // The native options arrive malformed, as the setter would read them.
        h.agent
            .new_session_config_options
            .replace(Some(json!(false)));

        assert_rejects(
            h.runtime.start_session(h.start()).await,
            "Antigravity returned invalid session config options.",
        );
        assert_eq!(
            run_ended(&h.events),
            [json!({
                "type": "run-ended", "runId": "run-1", "outcome": "failed",
                "error": {
                    "code": "PROVIDER_FAILURE",
                    "message": "Antigravity returned invalid session config options.",
                },
            })]
        );
        assert!(h.agent.requests("session/set_config_option").is_empty());
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn sets_the_mode_again_on_a_turn_whose_cached_mode_already_matches() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let started = h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        h.runtime
            .run_turn(h.resuming(request, &started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(
            h.agent
                .requests("session/set_config_option")
                .iter()
                .map(|frame| frame["params"]["value"].clone())
                .collect::<Vec<_>>(),
            ["plan", "plan"]
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn rejects_a_second_turn_that_starts_while_the_first_is_still_being_configured() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        // The held reply keeps the first turn configuring while the second arrives.
        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));
        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let first = launch(
            h.owned()
                .run_turn(h.resuming(request, &started.agent_session_id)),
        );
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        assert_rejects(
            h.runtime
                .run_turn(h.resume(&started.agent_session_id))
                .await,
            "is already running",
        );
        gate.resolve(());
        joined(first).await.unwrap();
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn starts_the_next_turn_after_stop_on_a_turn_that_run_turn_started() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Deferred);
        let second = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for(|| {
            h.runtime.is_running(&started.agent_session_id)
                && h.agent.requests("session/prompt").len() == 2
        })
        .await;
        h.runtime.abort(&started.agent_session_id);

        h.agent.on_prompt(end_prompt);
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        joined(second).await.unwrap();
        assert_eq!(h.agent.requests("session/prompt").len(), 3);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn counts_a_turn_that_is_still_being_configured_as_busy() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));
        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let turn = launch(
            h.owned()
                .run_turn(h.resuming(request, &started.agent_session_id)),
        );
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
        assert!(h.runtime.is_running(&started.agent_session_id));
        assert_rejects(
            h.runtime
                .prepare_project_path_update(AcpProjectPathUpdateRequest {
                    chat_id: "chat-1".into(),
                    agent_session_id: Some(started.agent_session_id.clone()),
                    previous_project_path: "/work".into(),
                    next_project_path: "/next".into(),
                    native_path: None,
                })
                .await,
            "is already running",
        );
        gate.resolve(());
        joined(turn).await.unwrap();
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn remembers_a_model_switch_made_before_a_later_configuration_step_failed() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .mode_options
            .replace(vec![json!({ "value": "default" })]);
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        let mut request = h.request();
        request.model = "gemini-test-high".into();
        request.permission_mode = PermissionMode::Plan;
        let result = h
            .runtime
            .run_turn(h.resuming(request, &started.agent_session_id))
            .await;
        assert_eq!(
            failure(result).as_deref(),
            Some("Antigravity does not offer the plan mode for this session.")
        );
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(model_ids(&h), ["gemini-test-high", "gemini-test-low"]);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

fn model_ids(h: &Harness) -> Vec<serde_json::Value> {
    h.agent
        .requests("session/set_model")
        .iter()
        .map(|frame| frame["params"]["modelId"].clone())
        .collect()
}

#[tokio::test]
async fn returns_to_the_agent_default_after_a_resumed_session_reports_another_model() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let mut request = h.request();
        request.model = "gemini-test-high".into();
        let started = h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        let mut request = h.request();
        request.model = "default".into();
        h.runtime
            .run_turn(h.resuming(request, &started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(h.agent.requests("session/resume").len(), 1);
        assert_eq!(model_ids(&h), ["gemini-test-high", "gemini-test-low"]);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn gives_a_session_resumed_first_the_default_a_later_new_session_reveals() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let mut request = h.request();
        request.model = "gemini-test-high".into();
        let started = h.runtime.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 1).await;
        h.runtime.shutdown().await.unwrap();
        // A server restart: a new runtime whose first act is resuming the chat.
        let restarted = restarted_runtime(&h.agent);

        let mut request = h.request();
        request.model = "gemini-test-high".into();
        restarted
            .run_turn(h.resuming(request, &started.agent_session_id))
            .await
            .unwrap();
        let mut request = h.request();
        request.chat_id = "chat-2".into();
        let other = restarted.start_session(h.starting(request)).await.unwrap();
        wait_ended(&h.events, 3).await;
        // The fake serves one process at a time, so both chats let go of theirs.
        restarted.release_session("chat-2", Some(&other.agent_session_id));
        restarted.release_session("chat-1", Some(&started.agent_session_id));

        restarted
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();

        assert_ne!(other.agent_session_id, started.agent_session_id);
        assert_eq!(model_ids(&h), ["gemini-test-high", "gemini-test-low"]);
        restarted.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn keeps_the_current_selection_on_default_when_only_a_resumed_model_is_known() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.add_session("restored");
        h.agent.on_prompt(end_prompt);
        let mut request = h.request();
        request.model = "gemini-test-high".into();
        h.runtime
            .run_turn(h.resuming(request, "restored"))
            .await
            .unwrap();
        let mut request = h.request();
        request.model = "default".into();
        h.runtime
            .run_turn(h.resuming(request, "restored"))
            .await
            .unwrap();
        assert_eq!(h.agent.requests("session/new").len(), 0);
        assert_eq!(
            h.agent
                .requests("session/set_model")
                .iter()
                .map(|frame| frame["params"].clone())
                .collect::<Vec<_>>(),
            [json!({ "sessionId": "restored", "modelId": "gemini-test-high" })]
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

async fn leaves_a_remembered_default_alone(resume_available_models: serde_json::Value) {
    let h = Harness::default();
    h.agent.on_prompt(end_prompt);
    let mut request = h.request();
    request.model = "gemini-test-high".into();
    let started = h.runtime.start_session(h.starting(request)).await.unwrap();
    wait_ended(&h.events, 1).await;
    h.runtime
        .release_session("chat-1", Some(&started.agent_session_id));
    h.agent
        .resume_available_models
        .replace(resume_available_models);

    h.runtime
        .run_turn(h.resume(&started.agent_session_id))
        .await
        .unwrap();

    assert_eq!(model_ids(&h), ["gemini-test-high"]);
    assert_eq!(h.agent.requests("session/prompt").len(), 2);
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn leaves_a_remembered_default_alone_when_the_resumed_list_offers_only_the_high_model() {
    support::bounded(leaves_a_remembered_default_alone(json!([
        { "modelId": "gemini-test-high", "name": "Gemini Test (High)" }
    ])))
    .await;
}

#[tokio::test]
async fn leaves_a_remembered_default_alone_when_the_resumed_list_is_an_empty_object() {
    support::bounded(leaves_a_remembered_default_alone(json!({}))).await;
}

#[tokio::test]
async fn leaves_a_remembered_default_alone_when_the_resumed_list_is_null() {
    support::bounded(leaves_a_remembered_default_alone(serde_json::Value::Null)).await;
}

#[tokio::test]
async fn applies_a_permission_mode_change_made_while_the_turn_is_configured() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;
        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));
        h.agent
            .on_prompt(|fake, session_id| fake.request_permission(session_id, "tool-1"));

        let turn = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        h.runtime.update_session_settings(
            &started.agent_session_id,
            AcpSessionSettingsPatch {
                permission_mode: Some(PermissionMode::BypassPermissions),
                ..Default::default()
            },
        );
        h.agent.config_reply_gate.replace(None);
        gate.resolve(());
        wait_for(|| h.agent.answers("permission-1").len() == 1).await;

        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "allow" } }))
        );
        assert_eq!(count(&h.events, "permission"), 0);
        h.agent.end_prompt("end_turn", None);
        joined(turn).await.unwrap();
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn rejects_a_message_with_neither_text_nor_an_image_before_spawning_agy() {
    support::bounded(async {
        let h = Harness::default();

        let mut request = h.request();
        request.command = "  ".into();
        let result = h.runtime.start_session(h.starting(request)).await;
        assert_eq!(
            failure(result).as_deref(),
            Some("Antigravity needs a message or an image to send.")
        );
        assert!(h.agent.requests("initialize").is_empty());
    })
    .await;
}

#[tokio::test]
async fn rejects_an_unsupported_attachment_on_start_before_spawning_agy() {
    support::bounded(async {
        let h = Harness::default();

        let mut request = h.request();
        request.images = Some(vec![image("notes.txt", "text/plain")]);
        assert_rejects(
            h.runtime.start_session(h.starting(request)).await,
            "Antigravity cannot attach notes.txt",
        );
        assert!(h.agent.requests("initialize").is_empty());
    })
    .await;
}

#[tokio::test]
async fn rejects_an_unsupported_attachment_before_changing_the_session_model_or_mode() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(end_prompt);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        let mut request = h.request();
        request.model = "gemini-test-high".into();
        request.permission_mode = PermissionMode::Plan;
        request.images = Some(vec![image("notes.txt", "text/plain")]);
        assert_rejects(
            h.runtime
                .run_turn(h.resuming(request, &started.agent_session_id))
                .await,
            "Antigravity cannot attach notes.txt",
        );

        assert!(h.agent.requests("session/set_model").is_empty());
        assert_eq!(h.agent.requests("session/set_config_option").len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn fails_the_run_when_agy_reports_an_executor_error_in_band() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(
                session_id,
                chunk("\n\u{26a0} agent executor error: generating and executing: Error 429, Status: RESOURCE_EXHAUSTED\n"),
            );
            fake.update(
                session_id,
                json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "" } }),
            );
            fake.end_prompt("end_turn", None);
        });

        h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;

        let message = "Antigravity agent executor error: generating and executing: Error 429, Status: RESOURCE_EXHAUSTED";
        assert_eq!(
            run_ended(&h.events),
            [json!({ "type": "run-ended", "runId": "run-1", "outcome": "failed", "error": { "code": "PROVIDER_FAILURE", "message": message } })]
        );
        assert_eq!(message_types(&h.events), ["error"]);
    })
    .await;
}

#[tokio::test]
async fn reports_one_error_row_when_the_prompt_fails_after_an_in_band_error() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(
                session_id,
                chunk("\n\u{26a0} agent executor error: Error 500\n"),
            );
            fake.fail_prompt("Synthetic prompt failure");
        });

        h.runtime.start_session(h.start()).await.unwrap();
        wait_ended(&h.events, 1).await;
        let rows = published_messages(&h.events);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            pick(&rows[0], &["type", "content"]),
            json!({ "type": "error", "content": "Synthetic prompt failure" })
        );
    })
    .await;
}

/// The pending permissions in event order: occurrence, requested command and answer.
fn pending_permissions(
    events: &Events,
) -> Vec<(String, serde_json::Value, Rc<dyn RuntimePermissionResponse>)> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::Permission {
                lifecycle:
                    AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
                        permission_occurrence_id,
                        requested_tool,
                        ..
                    }),
                decision: Some(decision),
                ..
            } => Some((
                permission_occurrence_id.clone(),
                serde_json::to_value(requested_tool).expect("a tool use is JSON")["command"]
                    .clone(),
                Rc::clone(decision),
            )),
            _ => None,
        })
        .collect()
}

/// `requestIds` and `toolCallIds` each name two permission requests, as a reused
/// native id does. Both stay separately actionable occurrences.
async fn keeps_reused_native_ids_on_two_actionable_occurrences(
    request_ids: [&'static str; 2],
    tool_call_ids: [&'static str; 2],
) {
    let h = Harness::default();
    let tool_call = |id: &str, command: &str| {
        json!({
            "toolCallId": id, "name": "run_command", "kind": "execute", "status": "pending",
            "rawInput": { "CommandLine": command },
        })
    };
    h.agent.on_prompt(move |fake, session_id| {
        fake.request_tool_permission(
            session_id,
            tool_call(tool_call_ids[0], "echo first"),
            permission_options(),
            request_ids[0],
        );
        fake.request_tool_permission(
            session_id,
            tool_call(tool_call_ids[1], "echo second"),
            permission_options(),
            request_ids[1],
        );
    });
    h.runtime.start_session(h.start()).await.unwrap();
    wait_for(|| count(&h.events, "permission") == 2).await;
    let pending = pending_permissions(&h.events);
    let commands: Vec<_> = pending
        .iter()
        .map(|(_, command, _)| command.clone())
        .collect();
    assert_eq!(commands, ["echo first", "echo second"]);
    for (occurrence, _, _) in &pending {
        assert_eq!(
            uuid::Uuid::parse_str(occurrence).unwrap().get_version_num(),
            4
        );
    }
    assert_ne!(pending[0].0, pending[1].0);

    // Each decision reaches agy as one callback addressed to its own request.
    let callbacks = || {
        h.agent
            .received()
            .into_iter()
            .filter(|frame| {
                frame.get("result").is_some()
                    && request_ids.contains(&frame["id"].as_str().unwrap_or(""))
            })
            .map(|frame| frame["result"].clone())
            .collect::<Vec<_>>()
    };
    let allow = || json!({ "outcome": { "outcome": "selected", "optionId": "allow" } });
    let deny = || json!({ "outcome": { "outcome": "selected", "optionId": "deny" } });

    // Both are actionable while both are open; the later one answers first.
    respond(Rc::clone(&pending[1].2), true).await;
    assert_eq!(callbacks(), [allow()]);
    respond(Rc::clone(&pending[0].2), false).await;
    assert_eq!(callbacks(), [allow(), deny()]);
    for (_, _, decision) in &pending {
        let stale = decision
            .clone()
            .respond(PermissionDecisionPayload {
                allow: true,
                always_allow: None,
                response: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(stale.contains("no longer pending"), "{stale}");
    }
    assert_eq!(callbacks(), [allow(), deny()]);
    h.agent.end_prompt("end_turn", None);
    wait_ended(&h.events, 1).await;
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn keeps_one_reused_request_id_and_tool_call_id_on_two_actionable_permission_occurrences() {
    support::bounded(keeps_reused_native_ids_on_two_actionable_occurrences(
        ["reused-request"; 2],
        ["reused-call"; 2],
    ))
    .await;
}

#[tokio::test]
async fn keeps_one_reused_request_id_on_two_actionable_permission_occurrences() {
    support::bounded(keeps_reused_native_ids_on_two_actionable_occurrences(
        ["reused-request"; 2],
        ["first-call", "second-call"],
    ))
    .await;
}

#[tokio::test]
async fn keeps_one_reused_tool_call_id_on_two_actionable_permission_occurrences() {
    support::bounded(keeps_reused_native_ids_on_two_actionable_occurrences(
        ["first-request", "second-request"],
        ["reused-call"; 2],
    ))
    .await;
}
