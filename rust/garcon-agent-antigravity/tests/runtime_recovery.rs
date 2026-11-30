#![cfg(unix)]

#[path = "support/acp_runtime_harness.rs"]
mod acp_runtime_harness;
#[path = "support/fake_antigravity_agent.rs"]
mod fake_antigravity_agent;
#[path = "support/mod.rs"]
#[expect(dead_code, reason = "only the scripted-peer tests write an executable")]
mod support;

use std::{rc::Rc, time::Duration};

use acp_runtime_harness::*;
use fake_antigravity_agent::{CancelReply, Deferred};
use garcon_agents_common::acp::runtime_types::{AcpResumeRequest, AcpStartRequest};
use garcon_contract::chat_modes::PermissionMode;
use serde_json::json;
use tokio::{
    task::{spawn_local, yield_now},
    time::sleep,
};

#[tokio::test]
async fn resumes_on_a_new_pipe_after_a_failed_send_without_waiting_for_the_old_child_to_exit() {
    support::bounded(async {
        let h = Harness::default();
        let exit = Deferred::<()>::new();
        let flush = Deferred::<usize>::new();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.agent.exit_after_kill.replace(Some(exit.clone()));
        h.agent.prompt_flush.replace(Some(flush.clone()));
        let failed = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/prompt", 2).await;
        flush.reject("Prompt pipe failed");
        assert_rejects(joined(failed).await, "Prompt pipe failed");
        assert_eq!(h.agent.processes_killed.get(), 1);
        h.agent.prompt_flush.replace(None);
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        exit.resolve(());
        yield_now().await;
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(
            h.agent
                .requests("session/resume")
                .iter()
                .map(|frame| frame["params"]["sessionId"].clone())
                .collect::<Vec<_>>(),
            [json!(started.agent_session_id)]
        );
        assert_eq!(
            outcomes(&h.events),
            ["finished", "failed", "finished", "finished"]
        );
        h.runtime.shutdown();
    })
    .await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    MidTurn,
}

async fn recovers_from_a_stdout_failure(phase: Phase, eof: bool) {
    let h = Harness::default();
    let exit = Deferred::<()>::new();
    h.agent.exit_after_kill.replace(Some(exit.clone()));
    let started = h.runtime.start_session(h.start()).await.unwrap();
    if phase == Phase::Idle {
        h.agent.end_prompt("end_turn", None);
        wait_for(|| run_ended(&h.events).len() == 1).await;
    }
    if eof {
        h.agent.close_stdout();
    } else {
        h.agent.break_stdout();
    }
    wait_for(|| h.agent.processes_killed.get() == 1 && run_ended(&h.events).len() == 1).await;
    if phase == Phase::MidTurn {
        assert_eq!(
            *h.converter.released.borrow(),
            [started.agent_session_id.as_str()]
        );
        assert_eq!(
            run_ended(&h.events)[0]["error"],
            json!({
                "code": "PROVIDER_FAILURE",
                "message": if eof { "ACP transport stdout closed" } else { "Synthetic stdout failure" },
            })
        );
        assert_eq!(message_types(&h.events), ["error"]);
    }
    h.agent
        .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
    let resume = |command: &str| {
        let mut request = h.request();
        request.command = command.into();
        h.runtime.run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id.clone(),
            native_path: None,
        })
    };
    resume("Continue on the new pipe.").await.unwrap();
    exit.resolve(());
    yield_now().await;
    resume("After the old child exits.").await.unwrap();
    assert_eq!(
        h.agent
            .requests("session/prompt")
            .iter()
            .map(|frame| frame["params"].clone())
            .collect::<Vec<_>>(),
        [
            "Do the thing.",
            "Continue on the new pipe.",
            "After the old child exits.",
        ]
        .map(|text| json!({
            "sessionId": started.agent_session_id,
            "prompt": [{ "type": "text", "text": text }],
        }))
    );
    assert_eq!(
        h.agent
            .requests("session/resume")
            .iter()
            .map(|frame| frame["params"]["sessionId"].clone())
            .collect::<Vec<_>>(),
        [json!(started.agent_session_id)]
    );
    assert_eq!(
        outcomes(&h.events),
        [
            if phase == Phase::Idle {
                "finished"
            } else {
                "failed"
            },
            "finished",
            "finished"
        ]
    );
    h.runtime.shutdown();
}

#[tokio::test]
async fn recovers_from_idle_stdout_error_before_process_exit() {
    support::bounded(recovers_from_a_stdout_failure(Phase::Idle, false)).await;
}

#[tokio::test]
async fn recovers_from_mid_turn_stdout_error_before_process_exit() {
    support::bounded(recovers_from_a_stdout_failure(Phase::MidTurn, false)).await;
}

#[tokio::test]
async fn recovers_from_idle_stdout_eof_before_process_exit() {
    support::bounded(recovers_from_a_stdout_failure(Phase::Idle, true)).await;
}

#[tokio::test]
async fn recovers_from_mid_turn_stdout_eof_before_process_exit() {
    support::bounded(recovers_from_a_stdout_failure(Phase::MidTurn, true)).await;
}

#[tokio::test]
async fn finishes_a_turn_whose_final_prompt_reply_ends_at_eof_and_resumes_on_a_fresh_pipe() {
    support::bounded(async {
        let h = Harness::default();
        let started = h.runtime.start_session(h.start()).await.unwrap();
        h.agent.end_prompt_at_eof();
        h.agent.crash(7);
        wait_for(|| run_ended(&h.events).len() == 1).await;
        assert_eq!(outcomes(&h.events), ["finished"]);
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(h.agent.requests("session/resume").len(), 1);
        assert_eq!(outcomes(&h.events), ["finished", "finished"]);
    })
    .await;
}

#[tokio::test]
async fn publishes_no_error_row_for_a_request_that_fails_after_stop() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        let started = h.runtime.start_session(h.start()).await.unwrap();

        h.runtime.abort(&started.agent_session_id);
        wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
        h.agent.update(
            &started.agent_session_id,
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "\n\u{26a0} agent executor error: context canceled\n" },
            }),
        );
        sleep(Duration::from_millis(10)).await;

        assert!(
            published_messages(&h.events)
                .iter()
                .all(|message| message["type"] != "error")
        );
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn waits_for_a_late_cancel_acknowledgment_before_the_next_prompt() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Deferred);
        let started = h.runtime.start_session(h.start()).await.unwrap();

        assert!(h.runtime.abort(&started.agent_session_id));
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        assert_eq!(h.agent.requests("initialize").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn cancels_cooperatively_and_keeps_the_process_for_the_next_turn() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        let started = h.runtime.start_session(h.start()).await.unwrap();

        assert!(h.runtime.abort(&started.agent_session_id));
        wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
        assert_eq!(
            h.agent.requests("session/cancel")[0],
            json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": "session-1" } })
        );
        assert!(run_ended(&h.events).is_empty());

        h.agent.on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(h.agent.requests("initialize").len(), 1);
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
    })
    .await;
}

#[tokio::test]
async fn replaces_the_process_when_the_agent_ignores_a_cancel() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Ignored);
        let started = h.runtime.start_session(h.start()).await.unwrap();

        assert!(h.runtime.abort(&started.agent_session_id));
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(h.agent.requests("initialize").len(), 2);
        assert_eq!(
            h.agent.requests("session/resume")[0]["params"]["sessionId"],
            json!(started.agent_session_id)
        );
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn resumes_a_session_in_a_new_process_after_it_was_released() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();

        assert_eq!(h.agent.requests("initialize").len(), 2);
        assert_eq!(
            h.agent.requests("session/resume")[0]["params"],
            json!({ "sessionId": "session-1", "cwd": "/work", "mcpServers": [] })
        );
        assert_eq!(h.agent.requests("session/new").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn retires_a_stopped_turn_the_agent_never_settles_even_without_a_next_turn() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Ignored);
        let started = h.runtime.start_session(h.start()).await.unwrap();

        assert!(h.runtime.abort(&started.agent_session_id));
        assert!(h.runtime.is_running(&started.agent_session_id));
        wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
        assert!(h.runtime.get_running_sessions().is_empty());
    })
    .await;
}

#[tokio::test]
async fn cancels_permission_requests_that_arrive_after_stop_instead_of_approving_them() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Deferred);
        let mut request = h.request();
        request.permission_mode = PermissionMode::BypassPermissions;
        let started = h
            .runtime
            .start_session(AcpStartRequest {
                execution: request,
                on_session_activated: None,
            })
            .await
            .unwrap();

        h.runtime.abort(&started.agent_session_id);
        h.agent
            .request_permission(&started.agent_session_id, "tool-late");
        wait_for(|| h.agent.answers("permission-1").len() == 1).await;

        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "cancelled" } }))
        );
        assert_eq!(count(&h.events, "permission"), 0);
    })
    .await;
}

#[tokio::test]
async fn fails_clearly_when_agy_exits_after_configuration_but_before_the_prompt() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        let entered = Deferred::<()>::new();
        let marked = Deferred::<()>::new();

        let mut request = h.request();
        request.execution_admission = Some(Rc::new(Admission::gated(&entered, &marked)));
        let turn = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id.clone(),
            native_path: None,
        }));
        entered.await.unwrap();
        assert_eq!(h.agent.requests("session/set_config_option").len(), 2);
        h.agent.crash(1);
        wait_for(|| {
            h.converter
                .released
                .borrow()
                .contains(&started.agent_session_id)
        })
        .await;
        marked.resolve(());

        let failure = failure(joined(turn).await).unwrap();
        assert!(
            failure.contains("antigravity ACP process exited before the prompt was sent"),
            "{failure}"
        );
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn stops_the_first_turn_while_it_is_still_being_configured_before_any_prompt() {
    support::bounded(async {
        let h = Harness::default();
        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let start = launch(h.owned().start_session(AcpStartRequest {
            execution: request,
            on_session_activated: None,
        }));
        wait_for_requests(&h.agent, "session/set_config_option", 1).await;
        assert!(h.runtime.is_running("session-1"));
        assert!(h.runtime.abort("session-1"));
        gate.resolve(());

        assert!(joined(start).await.is_err());
        assert!(h.agent.requests("session/prompt").is_empty());
    })
    .await;
}

#[tokio::test]
async fn delivers_a_cooperative_stop_held_until_the_prompt_flushes() {
    support::bounded(async {
        let h = Harness::default();
        let flush = Deferred::<usize>::new();
        h.agent.prompt_flush.replace(Some(flush.clone()));
        let start = launch(h.owned().start_session(h.start()));
        wait_for_requests(&h.agent, "session/prompt", 1).await;
        assert!(h.runtime.abort("session-1"));
        assert!(h.agent.requests("session/cancel").is_empty());
        flush.resolve(0);
        joined(start).await.unwrap();
        wait_for(|| !h.runtime.is_running("session-1")).await;
        assert_eq!(h.agent.requests("session/cancel").len(), 1);
        assert_eq!(h.agent.processes_killed.get(), 0);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn stops_waiting_on_a_stopped_turn_when_the_follow_up_itself_is_cancelled() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Ignored);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        assert!(h.runtime.abort(&started.agent_session_id));

        let admission = Rc::new(Admission::new());
        let mut request = h.request();
        request.execution_admission = Some(admission.clone());
        let follow_up = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id,
            native_path: None,
        }));
        yield_now().await;
        admission.abort();
        assert_rejects(joined(follow_up).await, "aborted");
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn does_not_mark_a_turn_started_when_stop_lands_while_it_is_configured() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));
        let admission = Rc::new(Admission::new());

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        request.execution_admission = Some(admission.clone());
        let turn = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id.clone(),
            native_path: None,
        }));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        assert_eq!(
            running_sessions(&h.runtime),
            [json!([started.agent_session_id, "running"])]
        );
        assert!(h.runtime.abort(&started.agent_session_id));
        assert_eq!(
            running_sessions(&h.runtime),
            [json!([started.agent_session_id, "aborted"])]
        );
        gate.resolve(());
        joined(turn).await.unwrap();

        assert_eq!(admission.marks.get(), 0);
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn lets_a_prompt_outlast_the_transport_request_timeout() {
    support::bounded(async {
        let h = Harness::new(HarnessOptions {
            request_timeout_ms: Some(50.0),
            steer_decision_timeout_ms: None,
        });
        h.agent.on_prompt(|fake, session_id| {
            let fake = fake.clone();
            let session_id = session_id.to_owned();
            spawn_local(async move {
                sleep(Duration::from_millis(200)).await;
                fake.update(
                    &session_id,
                    json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "Long turn." },
                    }),
                );
                fake.end_prompt("end_turn", None);
            });
        });

        h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        assert_eq!(run_ended(&h.events)[0]["outcome"], "finished");
    })
    .await;
}

#[tokio::test]
async fn retires_a_session_whose_process_exits_while_a_turn_is_configured() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.agent.config_reply_gate.replace(Some(Deferred::new()));

        let turn = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        h.agent.crash(1);
        assert!(joined(turn).await.is_err());
        h.agent.config_reply_gate.replace(None);

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        h.runtime
            .run_turn(AcpResumeRequest {
                execution: request,
                agent_session_id: started.agent_session_id,
                native_path: None,
            })
            .await
            .unwrap();
        assert_eq!(h.agent.requests("initialize").len(), 2);
        assert_eq!(h.agent.requests("session/resume").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn lets_a_follow_up_wait_for_a_turn_stopped_while_it_was_configured() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        let gate = Deferred::<()>::new();
        h.agent.config_reply_gate.replace(Some(gate.clone()));

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let resume = h.resuming(request, &started.agent_session_id);
        let stopped = launch(h.owned().run_turn(resume));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        h.runtime.abort(&started.agent_session_id);
        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let follow_up = launch(
            h.owned()
                .run_turn(h.resuming(request, &started.agent_session_id)),
        );
        h.agent.config_reply_gate.replace(None);
        gate.resolve(());

        joined(stopped).await.unwrap();
        joined(follow_up).await.unwrap();
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn retires_an_idle_session_whose_process_dies() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;

        h.agent.crash(1);
        wait_for(|| {
            h.converter
                .released
                .borrow()
                .contains(&started.agent_session_id)
        })
        .await;
        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(h.agent.requests("initialize").len(), 2);
        assert_eq!(h.agent.requests("session/resume").len(), 1);
        h.runtime.shutdown();
    })
    .await;
}

#[tokio::test]
async fn publishes_text_streamed_before_an_unanswered_stop_retires_the_process() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.cancel_reply.set(CancelReply::Ignored);
        h.agent.on_prompt(|fake, session_id| {
            for (update, text) in [
                ("agent_message_chunk", "Partial "),
                ("agent_thought_chunk", "Checking."),
                ("agent_message_chunk", "reply."),
            ] {
                fake.update(
                    session_id,
                    json!({ "sessionUpdate": update, "content": { "type": "text", "text": text } }),
                );
            }
        });
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for_requests(&h.agent, "session/prompt", 1).await;
        sleep(Duration::from_millis(10)).await;

        h.runtime.abort(&started.agent_session_id);
        wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
        assert_eq!(
            published_pairs(&h.events),
            [
                json!(["thinking", "Checking."]),
                json!(["assistant-message", "Partial reply."]),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn bounds_a_configure_call_that_hangs_after_stop() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.agent.config_reply_gate.replace(Some(Deferred::new()));

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let stopped = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id.clone(),
            native_path: None,
        }));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        h.runtime.abort(&started.agent_session_id);
        joined(stopped).await.unwrap();
        assert!(!h.runtime.is_running(&started.agent_session_id));
    })
    .await;
}

#[tokio::test]
async fn publishes_no_in_band_error_row_when_stop_retires_an_unanswered_turn() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.cancel_reply.set(CancelReply::Ignored);
        h.agent.on_prompt(|fake, session_id| {
            fake.update(
                session_id,
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "Partial.\n\u{26a0} agent executor error: cancelled upstream\n",
                    },
                }),
            );
        });
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for_requests(&h.agent, "session/prompt", 1).await;
        sleep(Duration::from_millis(10)).await;

        h.runtime.abort(&started.agent_session_id);
        wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
        assert_eq!(message_types(&h.events), ["assistant-message"]);
    })
    .await;
}
