use std::rc::Rc;

use garcon_agents_acp::event_converter::MAX_TOOL_ENTRIES_PER_SESSION;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse,
};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload, chat_modes::PermissionMode,
};
use garcon_interface::producer::AgentProviderPermissionLifecycle;
use serde_json::{Value, json};

use crate::{
    acp_runtime_harness::*,
    fake_antigravity_agent::{FakeAntigravityAgent, permission_options},
    support,
};

fn call(kind: &str, status: &str) -> Value {
    let input = json!({"questions": [{
        "question": "Pick color", "options": ["Blue", "Green"], "is_multi_select": false,
    }]});
    json!({
        "sessionUpdate": kind, "toolCallId": "ask", "name": "ask_question", "kind": "other",
        "title": "ask_question", "status": status, "args": input, "rawInput": input,
    })
}

fn unnamed_call(id: &str) -> Value {
    let mut unnamed = call("tool_call", "pending");
    unnamed.as_object_mut().unwrap().remove("name");
    unnamed["toolCallId"] = json!(id);
    unnamed
}

fn form(session_id: &str) -> Value {
    json!({
        "sessionId": session_id,
        "toolCallId": "ask",
        "mode": "form",
        "message": "Pick color",
        "requestedSchema": {"type": "object", "properties": {
            "q1": {"type": "string", "title": "Pick color", "oneOf": [
                {"const": "1", "title": "Blue"}, {"const": "2", "title": "Green"},
            ]},
            "q1_other": {"type": "string", "title": "Other"},
        }},
    })
}

fn ask(fake: &FakeAntigravityAgent, session_id: &str) {
    fake.update(session_id, call("tool_call", "pending"));
    fake.request_elicitation("form-1", form(session_id));
}

type Request = (
    AgentProviderPermissionLifecycle,
    Rc<dyn RuntimePermissionResponse>,
);

fn requests(events: &Events) -> Vec<Request> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::Permission {
                lifecycle,
                decision: Some(decision),
                ..
            } => Some((lifecycle.clone(), Rc::clone(decision))),
            _ => None,
        })
        .collect()
}

async fn next_request(h: &Harness, count: usize) -> Request {
    wait_for(|| requests(&h.events).len() == count).await;
    requests(&h.events).pop().unwrap()
}

fn answer(answers: Value) -> PermissionDecisionPayload {
    serde_json::from_value(json!({
        "allow": true,
        "response": {
            "type": "ask-user-question-response", "outcome": "answered", "answers": answers,
        },
    }))
    .unwrap()
}

fn tool_result(h: &Harness) -> Value {
    published_messages(&h.events)
        .into_iter()
        .find(|message| message["type"] == "tool-result")
        .expect("a tool result")
}

#[tokio::test]
async fn asks_the_question_separately_after_its_tool_is_approved() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(session_id, call("tool_call", "pending"));
            fake.request_tool_permission(
                session_id,
                call("tool_call", "pending"),
                permission_options(),
                "permission-1",
            );
        });
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        assert_eq!(
            h.agent.requests("initialize")[0]["params"]["clientCapabilities"],
            json!({"elicitation": {"form": {}}})
        );

        let (approval, decision) = next_request(&h, 1).await;
        let approval_tool = requested_tool_json(&approval);
        assert_eq!(approval_tool["type"], "external-tool-use");
        assert_eq!(approval_tool["name"], "ask_question");
        let approval_id = decision.permission_occurrence_id().to_owned();
        respond(decision, true).await;
        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({"outcome": {"outcome": "selected", "optionId": "allow"}}))
        );

        h.agent.request_elicitation("form-1", form(&id));
        let (question, decision) = next_request(&h, 2).await;
        assert_ne!(decision.permission_occurrence_id(), approval_id);
        let tool = requested_tool_json(&question);
        assert_eq!(tool["type"], "ask-user-question-tool-use");
        assert_eq!(tool["toolId"], "ask");
        let rows = published_messages(&h.events);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["questions"], tool["questions"]);
        assert!(h.runtime.capture_steer_target(&id).is_none());

        let choice = answer(json!([{"questionId": "q1", "selectedOptionIds": ["1"]}]));
        decision.respond(choice.clone()).await.unwrap();
        assert_rejects(decision.respond(choice).await, "no longer pending");
        assert_eq!(h.agent.answers("form-1").len(), 1);
        assert_eq!(
            h.agent.result_for("form-1"),
            Some(json!({"action": "accept", "content": {"q1": "1"}}))
        );
        assert!(h.runtime.capture_steer_target(&id).is_some());

        h.agent.update(&id, call("tool_call_update", "in_progress"));
        h.agent.update(&id, call("tool_call_update", "completed"));
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        assert_eq!(
            tool_result(&h)["content"],
            json!({"toolUseResult": {"answers": {"q1": "Blue"}}})
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn bypassing_permissions_still_asks_and_a_skip_is_declined() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(session_id, call("tool_call", "pending"));
            fake.request_tool_permission(
                session_id,
                call("tool_call", "pending"),
                permission_options(),
                "permission-1",
            );
            fake.request_elicitation("form-1", form(session_id));
        });
        let mut execution = h.request();
        execution.permission_mode = PermissionMode::BypassPermissions;
        let id = h
            .runtime
            .start_session(h.starting(execution))
            .await
            .unwrap()
            .agent_session_id;
        let (question, decision) = next_request(&h, 1).await;
        assert_eq!(
            requested_tool_json(&question)["type"],
            "ask-user-question-tool-use"
        );
        assert!(h.agent.result_for("permission-1").is_some());
        respond(decision, false).await;
        assert_eq!(
            h.agent.result_for("form-1"),
            Some(json!({"action": "decline"}))
        );
        h.agent.update(&id, call("tool_call_update", "completed"));
        h.agent.end_prompt("end_turn", None);
        wait_ended(&h.events, 1).await;
        assert_eq!(
            tool_result(&h)["content"],
            json!({"toolUseResult": {"answers": {}}})
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn stopping_sends_the_session_cancel_before_the_question_is_cancelled() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(ask);
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        let (_, decision) = next_request(&h, 1).await;
        assert!(h.runtime.abort(&id));
        let choice = answer(json!([{"questionId": "q1", "selectedOptionIds": ["1"]}]));
        assert_rejects(decision.respond(choice).await, "no longer pending");
        let received = h.agent.received();
        let cancel = received
            .iter()
            .position(|frame| frame["method"] == "session/cancel")
            .unwrap();
        let reply = received
            .iter()
            .position(|frame| frame["id"] == "form-1")
            .unwrap();
        assert!(cancel < reply);
        assert_eq!(received[reply]["result"], json!({"action": "cancel"}));
        assert_eq!(h.agent.answers("form-1").len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn refuses_malformed_foreign_and_stale_questions_without_publishing_them() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.request_elicitation("unannounced", form(session_id));
            fake.update(session_id, call("tool_call", "pending"));
            fake.update(
                session_id,
                json!({
                    "sessionUpdate": "tool_call", "toolCallId": "command", "name": "run_command",
                    "status": "pending", "rawInput": {"CommandLine": "echo synthetic"},
                }),
            );
            let mut malformed = form(session_id);
            malformed["requestedSchema"] = json!({"type": "object", "properties": {}});
            fake.request_elicitation("malformed", malformed);
            let mut restricted = form(session_id);
            restricted["requestedSchema"]["properties"]["q1_other"]["enum"] = json!(["Red"]);
            fake.request_elicitation("restricted-text", restricted);
            fake.request_elicitation("foreign", form("another-session"));
            let mut unnamed = form(session_id);
            unnamed["toolCallId"] = json!(7);
            fake.request_elicitation("bad-call", unnamed);
            let mut unrelated = form(session_id);
            unrelated["toolCallId"] = json!("command");
            fake.request_elicitation("unrelated", unrelated);
            fake.update(session_id, call("tool_call_update", "completed"));
            fake.request_elicitation("stale", form(session_id));
        });
        h.runtime.start_session(h.start()).await.unwrap();
        for id in [
            "unannounced",
            "malformed",
            "restricted-text",
            "foreign",
            "bad-call",
            "unrelated",
            "stale",
        ] {
            wait_for(|| !h.agent.answers(id).is_empty()).await;
            assert_eq!(
                h.agent.answers(id)[0]["error"]["code"].as_f64(),
                Some(-32602.0),
                "{id}"
            );
        }
        assert!(!permission_requested(&h.events));
        assert_eq!(tool_result(&h)["content"], json!({}));
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_second_form_for_the_same_call_leaves_the_first_answerable() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            ask(fake, session_id);
            fake.request_elicitation("form-2", form(session_id));
        });
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        wait_for(|| !h.agent.answers("form-2").is_empty()).await;
        assert_eq!(
            h.agent.answers("form-2")[0]["error"]["code"].as_f64(),
            Some(-32602.0)
        );
        let (_, decision) = next_request(&h, 1).await;
        let choice = answer(json!([
            {"questionId": "q1", "selectedOptionIds": [], "text": "Free text"},
        ]));
        decision.respond(choice).await.unwrap();
        assert_eq!(
            h.agent.result_for("form-1"),
            Some(json!({"action": "accept", "content": {"q1_other": "Free text"}}))
        );
        h.agent.request_elicitation("form-3", form(&id));
        wait_for(|| !h.agent.answers("form-3").is_empty()).await;
        assert_eq!(
            h.agent.answers("form-3")[0]["error"]["code"].as_f64(),
            Some(-32602.0)
        );
        assert_eq!(requests(&h.events).len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_unfinished_question_from_a_stopped_turn_cannot_be_asked_in_the_next() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            if fake.requests("session/prompt").len() == 1 {
                fake.update(session_id, unnamed_call("ask-unnamed"));
                fake.update(session_id, call("tool_call", "pending"));
                return;
            }
            let mut late_name = call("tool_call_update", "in_progress");
            late_name["toolCallId"] = json!("ask-unnamed");
            fake.update(session_id, late_name);
            let mut late_form = form(session_id);
            late_form["toolCallId"] = json!("ask-unnamed");
            fake.request_elicitation("stale-late-name", late_form);
            fake.request_elicitation("stale", form(session_id));
            fake.update(session_id, call("tool_call_update", "in_progress"));
            fake.request_elicitation("stale-after-update", form(session_id));
            let mut fresh_call = call("tool_call", "pending");
            fresh_call["toolCallId"] = json!("ask-again");
            fake.update(session_id, fresh_call);
            let mut fresh = form(session_id);
            fresh["toolCallId"] = json!("ask-again");
            fake.request_elicitation("fresh", fresh);
        });
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        wait_for(|| published_messages(&h.events).len() == 2).await;
        assert!(h.runtime.abort(&id));
        wait_for(|| !h.runtime.is_running(&id)).await;

        let resumed = launch(h.owned().run_turn(h.resume(&id)));
        let (question, decision) = next_request(&h, 1).await;
        assert_eq!(requested_tool_json(&question)["toolId"], "ask-again");
        for stale in ["stale-late-name", "stale", "stale-after-update"] {
            assert_eq!(
                h.agent.answers(stale)[0]["error"]["code"].as_f64(),
                Some(-32602.0)
            );
        }
        respond(decision, false).await;
        h.agent.end_prompt("end_turn", None);
        joined(resumed).await.unwrap();
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_question_named_after_its_first_frame_is_asked_once() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(session_id, unnamed_call("ask"));
            fake.request_elicitation("before-name", form(session_id));
            fake.update(session_id, unnamed_call("command"));
            fake.update(
                session_id,
                json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "command",
                    "name": "run_command", "status": "in_progress",
                    "rawInput": {"CommandLine": "echo synthetic"},
                }),
            );
            let mut command = form(session_id);
            command["toolCallId"] = json!("command");
            fake.request_elicitation("other-tool", command);
            fake.update(session_id, call("tool_call_update", "in_progress"));
            fake.request_elicitation("form-1", form(session_id));
            fake.update(session_id, call("tool_call_update", "in_progress"));
            fake.request_elicitation("duplicate", form(session_id));
        });
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        let (question, decision) = next_request(&h, 1).await;
        assert_eq!(requested_tool_json(&question)["toolId"], "ask");
        let choice = answer(json!([{"questionId": "q1", "selectedOptionIds": ["2"]}]));
        decision.respond(choice).await.unwrap();
        assert_eq!(
            h.agent.result_for("form-1"),
            Some(json!({"action": "accept", "content": {"q1": "2"}}))
        );
        h.agent.update(&id, call("tool_call_update", "completed"));
        h.agent.update(&id, unnamed_call("ask"));
        h.agent.update(&id, call("tool_call_update", "in_progress"));
        h.agent.request_elicitation("completed", form(&id));
        for refused in ["before-name", "other-tool", "duplicate", "completed"] {
            wait_for(|| !h.agent.answers(refused).is_empty()).await;
            assert_eq!(
                h.agent.answers(refused)[0]["error"]["code"].as_f64(),
                Some(-32602.0),
                "{refused}"
            );
        }
        assert_eq!(requests(&h.events).len(), 1);
        assert_eq!(
            tool_result(&h)["content"],
            json!({"toolUseResult": {"answers": {"q1": "Green"}}})
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_question_whose_tool_ends_or_changes_is_retired_while_the_prompt_runs() {
    support::bounded(async {
        let mut mcp = call("tool_call_update", "in_progress");
        mcp["_meta"] = json!({"is_mcp_tool_call": true});
        let mut renamed = call("tool_call_update", "in_progress");
        renamed["name"] = json!("run_command");
        for ending in [call("tool_call_update", "completed"), mcp, renamed] {
            let h = Harness::default();
            h.agent.on_prompt(ask);
            let id = h
                .runtime
                .start_session(h.start())
                .await
                .unwrap()
                .agent_session_id;
            let (_, decision) = next_request(&h, 1).await;
            assert!(h.runtime.capture_steer_target(&id).is_none());

            h.agent.update(&id, ending);
            wait_for(|| h.agent.result_for("form-1").is_some()).await;
            assert_eq!(
                h.agent.result_for("form-1"),
                Some(json!({"action": "cancel"}))
            );
            assert!(h.runtime.is_running(&id));
            assert!(h.runtime.capture_steer_target(&id).is_some());
            let cancelled = h
                .events
                .borrow()
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        AgentRuntimeEvent::Permission {
                            lifecycle: AgentProviderPermissionLifecycle::Terminal(_),
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(cancelled, 1);
            let choice = answer(json!([{"questionId": "q1", "selectedOptionIds": ["1"]}]));
            assert_rejects(decision.respond(choice).await, "no longer pending");

            h.agent.request_elicitation("again", form(&id));
            wait_for(|| !h.agent.answers("again").is_empty()).await;
            assert_eq!(
                h.agent.answers("again")[0]["error"]["code"].as_f64(),
                Some(-32602.0)
            );
            assert_eq!(h.agent.answers("form-1").len(), 1);
            assert!(h.agent.requests("session/cancel").is_empty());
            h.agent.end_prompt("end_turn", None);
            wait_ended(&h.events, 1).await;
            h.runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn an_open_question_reclassified_as_another_tool_cannot_be_asked() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            fake.update(session_id, call("tool_call", "pending"));
            let mut approval = call("tool_call", "pending");
            approval["_meta"] = json!({"is_mcp_tool_call": true});
            fake.request_tool_permission(
                session_id,
                approval,
                permission_options(),
                "permission-1",
            );
            fake.request_elicitation("form-1", form(session_id));
            let mut other = call("tool_call", "pending");
            other["toolCallId"] = json!("other");
            fake.update(session_id, other.clone());
            other["name"] = json!("run_command");
            fake.update(session_id, other);
            let mut renamed = form(session_id);
            renamed["toolCallId"] = json!("other");
            fake.request_elicitation("form-2", renamed);
        });
        h.runtime.start_session(h.start()).await.unwrap();
        for refused in ["form-1", "form-2"] {
            wait_for(|| !h.agent.answers(refused).is_empty()).await;
            assert_eq!(
                h.agent.answers(refused)[0]["error"]["code"].as_f64(),
                Some(-32602.0),
                "{refused}"
            );
        }
        assert_eq!(requests(&h.events).len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_question_awaiting_or_refused_approval_cannot_be_asked() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|fake, session_id| {
            for (id, options) in [("ask", permission_options()), ("unanswerable", json!([]))] {
                let mut guarded = call("tool_call", "pending");
                guarded["toolCallId"] = json!(id);
                fake.update(session_id, guarded.clone());
                fake.request_tool_permission(
                    session_id,
                    guarded,
                    options,
                    &format!("permission-{id}"),
                );
                let mut early = form(session_id);
                early["toolCallId"] = json!(id);
                fake.request_elicitation(&format!("form-{id}"), early);
            }
        });
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        let (approval, decision) = next_request(&h, 1).await;
        assert_eq!(requested_tool_json(&approval)["toolId"], "ask");
        wait_for(|| !h.agent.answers("form-unanswerable").is_empty()).await;
        respond(decision, false).await;
        h.agent.request_elicitation("form-denied", form(&id));
        for refused in ["form-ask", "form-unanswerable", "form-denied"] {
            wait_for(|| !h.agent.answers(refused).is_empty()).await;
            assert_eq!(
                h.agent.answers(refused)[0]["error"]["code"].as_f64(),
                Some(-32602.0),
                "{refused}"
            );
        }
        assert_eq!(requests(&h.events).len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_question_evicted_by_later_calls_is_retired() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(ask);
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        let (_, decision) = next_request(&h, 1).await;
        h.agent.batch_output(|| {
            for index in 0..MAX_TOOL_ENTRIES_PER_SESSION {
                h.agent.update(&id, unnamed_call(&format!("later-{index}")));
            }
        });
        wait_for(|| h.agent.result_for("form-1").is_some()).await;
        assert_eq!(
            h.agent.result_for("form-1"),
            Some(json!({"action": "cancel"}))
        );
        assert!(h.runtime.capture_steer_target(&id).is_some());
        let choice = answer(json!([{"questionId": "q1", "selectedOptionIds": ["1"]}]));
        assert_rejects(decision.respond(choice).await, "no longer pending");
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn overlapping_approvals_open_the_question_only_when_all_are_allowed() {
    support::bounded(async {
        for (first, decisions) in [
            (0, [true, false]),
            (1, [true, false]),
            (0, [false, true]),
            (1, [false, true]),
            (0, [true, true]),
            (1, [true, true]),
        ] {
            let h = Harness::default();
            h.agent.on_prompt(|fake, session_id| {
                fake.update(session_id, call("tool_call", "pending"));
                for id in ["permission-1", "permission-2"] {
                    fake.request_tool_permission(
                        session_id,
                        call("tool_call", "pending"),
                        permission_options(),
                        id,
                    );
                }
            });
            let id = h
                .runtime
                .start_session(h.start())
                .await
                .unwrap()
                .agent_session_id;
            wait_for(|| requests(&h.events).len() == 2).await;
            let approvals = requests(&h.events);
            respond(Rc::clone(&approvals[first].1), decisions[0]).await;
            h.agent.request_elicitation("between", form(&id));
            wait_for(|| !h.agent.answers("between").is_empty()).await;
            respond(Rc::clone(&approvals[1 - first].1), decisions[1]).await;
            h.agent.request_elicitation("after", form(&id));
            let mut refused = vec!["between"];
            if decisions == [true, true] {
                let (question, _) = next_request(&h, 3).await;
                assert_eq!(
                    requested_tool_json(&question)["type"],
                    "ask-user-question-tool-use"
                );
            } else {
                wait_for(|| !h.agent.answers("after").is_empty()).await;
                assert_eq!(requests(&h.events).len(), 2);
                refused.push("after");
            }
            for refused in refused {
                assert_eq!(
                    h.agent.answers(refused)[0]["error"]["code"].as_f64(),
                    Some(-32602.0),
                    "{refused} {first} {decisions:?}"
                );
            }
            h.runtime.shutdown().await.unwrap();
        }
    })
    .await;
}
