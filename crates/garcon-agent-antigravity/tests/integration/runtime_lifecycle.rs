use std::{cell::RefCell, rc::Rc};

use crate::{
    acp_runtime_harness::*,
    fake_antigravity_agent::{CancelReply, Deferred},
    support,
};
use futures::future::join_all;
use garcon_agent_antigravity::{
    antigravity_acp_event_converter::AntigravityAcpEventConverter,
    antigravity_acp_policy::create_antigravity_acp_policy,
};
use garcon_agents_common::acp::{
    agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
    execution::AcpExecution,
    policy::AcpAgentPolicy,
    runtime_types::{AcpProjectPathUpdateRequest, AcpResumeRequest, AcpStartRequest},
};
use garcon_agents_common::execution::runtime_events::AgentRuntimeExecution;
use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_contract::{
    chat_modes::PermissionMode,
    transcript_seed::{CarriedContext, receipt_for_carried_context},
};
use garcon_interface::execution::{
    AgentSessionConfigurationUpdate, AgentSessionConfigurationUpdates,
};
use serde_json::json;

#[tokio::test]
async fn reapplies_an_explicitly_saved_default_to_a_turn_with_a_bypass_override() {
    support::bounded(async {
        let h = Harness::default();
        let execution = h.execution();
        let saved = configuration(PermissionMode::Default, "default");
        let mut request = h.start();
        request.execution.permission_mode = PermissionMode::BypassPermissions;
        let started = h.runtime.start_session(request).await.unwrap();
        AgentSessionConfigurationUpdates::apply(
            &execution,
            &started.agent_session_id,
            AgentSessionConfigurationUpdate {
                configuration: saved.clone(),
                permission_mode_explicit: true,
            },
            saved,
            None,
        )
        .await
        .unwrap();
        h.agent
            .request_permission(&started.agent_session_id, "explicit-reset");
        wait_for(|| permission_requested(&h.events)).await;
        assert!(h.agent.answers("permission-1").is_empty());
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn preserves_explicit_approval_during_a_cold_resume_when_only_the_saved_model_changes() {
    support::bounded(async {
        let h = Harness::default();
        let execution = h.execution();
        let saved = configuration(PermissionMode::BypassPermissions, "gemini-test-low");
        let gate = Deferred::<()>::new();
        h.agent.add_session("saved");
        h.agent.resume_gate.replace(Some(gate.clone()));
        h.agent.on_prompt(|fake, id| {
            fake.request_permission(id, "tool-1");
            fake.end_prompt("end_turn", None);
        });
        let turn = launch(h.owned().run_turn(h.resume("saved")));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        let updated = configuration(PermissionMode::BypassPermissions, "gemini-test-high");
        AgentSessionConfigurationUpdates::apply(
            &execution,
            "saved",
            AgentSessionConfigurationUpdate {
                configuration: updated,
                permission_mode_explicit: false,
            },
            saved,
            None,
        )
        .await
        .unwrap();
        gate.resolve(());
        joined(turn).await.unwrap();
        assert!(permission_requested(&h.events));
        assert_eq!(
            h.agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "cancelled" } }))
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn publishes_the_handoff_seed_receipt_only_when_the_first_prompt_is_written() {
    support::bounded(async {
        let h = Harness::default();
        let execution = h.execution();
        let admission = Rc::new(Admission::new());
        h.agent.config_reply.replace(Some(json!({})));
        assert_rejects(
            AgentRuntimeExecution::start(
                &execution,
                handoff_start("run-1", "/work", Rc::clone(&admission)),
                h.publisher(),
            )
            .await,
            "did not confirm",
        );
        assert!(h.agent.requests("session/prompt").is_empty());
        assert_eq!(count(&h.events, "session"), 0);

        h.events.borrow_mut().clear();
        h.agent.config_reply.replace(None);
        // The prompt write fails on its flush, as a `stdin.write` that throws does.
        let flush = Deferred::<usize>::new();
        h.agent.prompt_flush.replace(Some(flush.clone()));
        let task_execution = AcpExecution {
            runtime: h.runtime.clone(),
            native_sessions: Rc::clone(&execution.native_sessions),
        };
        let task_events = h.publisher();
        let task_admission = Rc::clone(&admission);
        let failed = launch(async move {
            AgentRuntimeExecution::start(
                &task_execution,
                handoff_start("failed-write", "/work", task_admission),
                task_events,
            )
            .await
        });
        wait_for_requests(&h.agent, "session/prompt", 1).await;
        flush.reject("Synthetic prompt write failure");
        assert_rejects(joined(failed).await, "prompt write failure");
        assert_eq!(count(&h.events, "session"), 0);

        h.agent.received.borrow_mut().clear();
        h.events.borrow_mut().clear();
        h.agent.prompt_flush.replace(None);
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let result = AgentRuntimeExecution::start(
            &execution,
            handoff_start("run-2", "/work", admission),
            h.publisher(),
        )
        .await
        .unwrap();
        wait_for(|| !run_ended(&h.events).is_empty()).await;
        assert_eq!(
            h.agent
                .requests("session/prompt")
                .iter()
                .map(|frame| frame["params"].clone())
                .collect::<Vec<_>>(),
            [json!({
                "sessionId": result.agent_session_id,
                "prompt": [{ "type": "text", "text": "Selected history.\n\nContinue." }],
            })]
        );
        assert_eq!(
            event_types(&h.events),
            ["session", "steerable", "run-ended"]
        );
        assert_eq!(
            serde_json::to_value(&result.native_seed_receipt).unwrap(),
            serde_json::to_value(
                receipt_for_carried_context(
                    Some(&CarriedContext {
                        prefix: "Selected history.\n\n".into(),
                        summary_truncated: None,
                    }),
                    &result.agent_session_id,
                    None,
                )
                .unwrap()
            )
            .unwrap()
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_acknowledge_a_handoff_when_the_child_closes_stdin_before_confirming_its_mode() {
    support::bounded(async {
        let child = r#"
      import { closeSync, readSync } from 'node:fs';
      const byte = Buffer.alloc(1);
      let line = '';
      while (readSync(0, byte, 0, 1, null)) {
        if (byte[0] !== 10) { line += String.fromCharCode(byte[0]); continue; }
        const { id, method } = JSON.parse(line);
        line = '';
        if (id === undefined) continue;
        let result = {};
        if (method === 'session/new') result = { sessionId: 'synthetic' };
        if (method === 'session/set_config_option') {
          closeSync(0);
          result = { configOptions: [{ id: 'mode', currentValue: 'default' }] };
        }
        console.log(JSON.stringify({ jsonrpc: '2.0', id, result }));
        if (method === 'session/set_config_option') { await Bun.sleep(10_000); break; }
      }
    "#;
        let mut policy: AcpAgentPolicy = create_antigravity_acp_policy(config());
        policy.command = Rc::new(|| Box::pin(std::future::ready(Ok("bun".to_owned()))));
        policy.args = Some(vec!["-e".to_owned(), child.to_owned()]);
        let runtime = AcpAgentRuntime::new(
            policy,
            AcpAgentRuntimeOptions {
                converter: Rc::new(AntigravityAcpEventConverter::default()),
                create_transport: None,
                logger: None,
                clock: None,
                new_permission_id: None,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
            },
        );
        let execution = AcpExecution {
            runtime: runtime.clone(),
            native_sessions: Rc::new(PathNativeSessionCodec::new("antigravity")),
        };
        let events = Events::default();
        let admission = Rc::new(Admission::new());
        let project_path = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let started = AgentRuntimeExecution::start(
            &execution,
            handoff_start("run", &project_path, Rc::clone(&admission)),
            publisher(&events),
        )
        .await;
        assert!(started.is_err());
        assert_eq!(admission.marks.get(), 1);
        assert_eq!(count(&events, "session"), 0);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[derive(Clone, Copy)]
enum Cause {
    Shutdown,
    Cancel,
}

async fn closes_an_unregistered_start(cause: Cause) {
    let h = Harness::default();
    let admission = Rc::new(Admission::new());
    let activated = Rc::new(RefCell::new(Vec::new()));
    let gate = Deferred::<()>::new();
    h.agent.new_session_gate.replace(Some(gate.clone()));
    h.agent
        .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
    let mut request = h.request();
    request.execution_admission = Some(admission.clone());
    let notified = Rc::clone(&activated);
    let start = launch(h.owned().start_session(AcpStartRequest {
        execution: request,
        on_session_activated: Some(Rc::new(move |session| {
            notified.borrow_mut().push(session.agent_session_id.clone());
            Ok(())
        })),
    }));
    wait_for_requests(&h.agent, "session/new", 1).await;
    match cause {
        Cause::Cancel => admission.abort(),
        Cause::Shutdown => {
            h.runtime.shutdown().await.unwrap();
            h.runtime.start_purge_timer();
        }
    }
    // The closed admission ends the opening process before the session replies.
    wait_for(|| h.agent.processes_killed.get() == 1).await;
    gate.resolve(());
    assert!(joined(start).await.is_err());
    assert!(activated.borrow().is_empty());
    assert!(h.agent.requests("session/prompt").is_empty());
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn closes_an_unregistered_start_on_shutdown_without_activating_it() {
    support::bounded(closes_an_unregistered_start(Cause::Shutdown)).await;
}

#[tokio::test]
async fn closes_an_unregistered_start_on_cancel_without_activating_it() {
    support::bounded(closes_an_unregistered_start(Cause::Cancel)).await;
}

#[tokio::test]
async fn cancels_a_cold_restore_without_retaining_its_process_or_blocking_a_fresh_turn() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.add_session("saved");
        let admission = Rc::new(Admission::new());
        let gate = Deferred::<()>::new();
        h.agent.resume_gate.replace(Some(gate.clone()));
        let mut request = h.request();
        request.execution_admission = Some(admission.clone());
        let turn = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: "saved".into(),
            native_path: None,
        }));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        admission.abort();
        // The cancelled restore ends its process before the session replies.
        wait_for(|| h.agent.processes_killed.get() == 1).await;
        gate.resolve(());
        assert_rejects(joined(turn).await, "aborted");
        assert!(h.agent.requests("session/prompt").is_empty());
        h.agent.resume_gate.replace(None);
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        h.runtime.run_turn(h.resume("saved")).await.unwrap();
        assert_eq!(h.agent.requests("session/resume").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_try_an_unadvertised_load_or_substitute_a_new_session_when_resume_is_unavailable()
{
    support::bounded(async {
        let h = Harness::new(HarnessOptions {
            request_timeout_ms: Some(100.0),
            steer_decision_timeout_ms: None,
        });
        h.agent
            .capabilities
            .replace(json!({ "sessionCapabilities": { "resume": {} } }));
        h.agent
            .resume_failure
            .replace(Some("Method not found".into()));
        h.agent.resume_error_code.set(-32601);
        assert_rejects(
            h.runtime.run_turn(h.resume("saved")).await,
            "Unable to restore",
        );
        assert_eq!(h.agent.requests("session/resume").len(), 1);
        assert!(h.agent.requests("session/load").is_empty());
        assert!(h.agent.requests("session/new").is_empty());
        assert_eq!(h.agent.processes_killed.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn never_writes_a_prompt_if_admission_closes_while_mark_started_is_pending() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let marking = Deferred::<()>::new();
        let gate = Deferred::<()>::new();
        let admission = Rc::new(Admission::gated(&marking, &gate));
        let mut request = h.request();
        request.execution_admission = Some(admission.clone());
        let start = launch(h.owned().start_session(AcpStartRequest {
            execution: request,
            on_session_activated: None,
        }));
        marking.clone().await.unwrap();
        admission.abort();
        gate.resolve(());
        assert_rejects(joined(start).await, "aborted");
        assert!(h.agent.requests("session/prompt").is_empty());
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn closes_the_first_process_when_admission_ends_with_its_configuration_rpc_unanswered() {
    support::bounded(async {
        let h = Harness::default();
        let admission = Rc::new(Admission::new());
        h.agent.config_reply_gate.replace(Some(Deferred::new()));
        let mut request = h.request();
        request.execution_admission = Some(admission.clone());
        let start = launch(h.owned().start_session(AcpStartRequest {
            execution: request,
            on_session_activated: None,
        }));
        wait_for_requests(&h.agent, "session/set_config_option", 1).await;
        admission.abort();
        wait_for(|| h.agent.processes_killed.get() == 1).await;
        assert_rejects(joined(start).await, "aborted");
        assert!(h.runtime.get_running_sessions().is_empty());
        assert!(h.agent.requests("session/prompt").is_empty());
    })
    .await;
}

#[tokio::test]
async fn fences_both_restore_waiters_at_every_handoff_from_native_reply_through_prompt_reservation()
{
    support::bounded(async {
        // A yield lets every ready task run once, as each awaited microtask does.
        for handoff in 0..=64 {
            let h = Harness::default();
            let gate = Deferred::<()>::new();
            h.agent.add_session("saved");
            h.agent.resume_gate.replace(Some(gate.clone()));
            let first = launch(h.owned().run_turn(h.resume("saved")));
            let second = launch(h.owned().run_turn(h.resume("saved")));
            wait_for_requests(&h.agent, "session/resume", 1).await;
            gate.resolve(());
            for _ in 0..handoff {
                tokio::task::yield_now().await;
            }
            h.runtime.release_session("chat-1", Some("saved"));
            // Any resurrected prompt settles too, so the assertion reports the extra restore.
            h.agent
                .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
            let _ = joined(first).await;
            let _ = joined(second).await;
            assert_eq!(h.agent.requests("session/resume").len(), 1);
            h.runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn leaves_the_replacement_process_failure_with_its_owning_prompt() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.add_session("saved");
        let marking = Deferred::<()>::new();
        let gate = Deferred::<()>::new();
        let mut request = h.request();
        request.execution_admission = Some(Rc::new(Admission::gated(&marking, &gate)));
        let retired = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: "saved".into(),
            native_path: None,
        }));
        marking.clone().await.unwrap();
        h.runtime.release_session("chat-1", Some("saved"));

        h.agent.on_prompt(|fake, id| {
            fake.update(
                id,
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "text": "\n\u{26a0} agent executor error: synthetic failure" },
                }),
            );
            fake.request_permission(id, "test-command");
        });
        let mut request = h.request();
        request.permission_mode = PermissionMode::ManualBypass;
        let replacement = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: "saved".into(),
            native_path: None,
        }));
        wait_for(|| {
            h.agent
                .answers("permission-1")
                .iter()
                .any(|frame| frame.get("result").is_some())
        })
        .await;
        gate.reject("Retired admission");
        joined(retired).await.unwrap();
        h.agent.end_prompt("end_turn", None);
        assert_rejects(joined(replacement).await, "synthetic failure");
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn lets_session_new_report_a_sign_in_error_when_no_in_band_authentication_is_offered() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.auth_methods.replace(Vec::new());
        h.agent
            .new_session_failure
            .replace(Some("Sign-in required to open session".into()));
        assert_rejects(
            h.runtime.start_session(h.start()).await,
            "Sign-in required to open session",
        );
        assert_eq!(
            h.agent.received_methods(),
            ["initialize", "notifications/initialized", "session/new"]
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn shares_one_restore_between_turns_that_arrive_together() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        let results = join_all([
            h.runtime.run_turn(h.resume(&started.agent_session_id)),
            h.runtime.run_turn(h.resume(&started.agent_session_id)),
        ])
        .await;
        let mut statuses: Vec<bool> = results.iter().map(|result| result.is_ok()).collect();
        statuses.sort();
        assert_eq!(statuses, [false, true]);
        assert_eq!(h.agent.requests("session/resume").len(), 1);
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn leaves_no_session_behind_when_a_restore_fails_partway() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        h.agent
            .resume_failure
            .replace(Some("Synthetic resume failure".into()));
        assert_rejects(
            h.runtime
                .run_turn(h.resume(&started.agent_session_id))
                .await,
            "Synthetic resume failure",
        );
        h.agent.resume_failure.replace(None);

        h.runtime
            .run_turn(h.resume(&started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(h.agent.requests("session/resume").len(), 2);
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_register_a_session_whose_restore_was_released_mid_flight() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        let gate = Deferred::<()>::new();
        h.agent.resume_gate.replace(Some(gate.clone()));

        let turn = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        gate.resolve(());
        assert_rejects(
            joined(turn).await,
            "was released while it was being restored",
        );
        assert!(!h.runtime.is_running(&started.agent_session_id));
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn does_not_restore_a_session_its_chat_released_while_a_follow_up_waited() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.cancel_reply.set(CancelReply::Ignored);
        let started = h.runtime.start_session(h.start()).await.unwrap();
        assert!(h.runtime.abort(&started.agent_session_id));

        let follow_up = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        // The follow-up registers itself before the chat lets go, as it does when called.
        tokio::task::yield_now().await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        assert_rejects(joined(follow_up).await, "was released");
        assert_eq!(h.agent.requests("initialize").len(), 1);
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn shares_a_replacement_restore_between_waiters_after_a_restore_fails() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        h.agent
            .resume_failure
            .replace(Some("Synthetic resume failure".into()));

        let first = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        h.agent.resume_failure.replace(None);
        assert_eq!(
            failure(joined(first).await).as_deref(),
            Some("Synthetic resume failure")
        );
        let waiters = join_all([
            h.runtime.run_turn(h.resume(&started.agent_session_id)),
            h.runtime.run_turn(h.resume(&started.agent_session_id)),
        ])
        .await;
        drop(waiters);

        assert_eq!(h.agent.requests("session/resume").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_let_a_waiter_resurrect_a_session_released_during_its_restore() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        let gate = Deferred::<()>::new();
        h.agent.resume_gate.replace(Some(gate.clone()));

        let first = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        let waiter = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        // The waiter joins the restore in flight before the chat lets go, as it does when called.
        tokio::task::yield_now().await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        h.agent.resume_gate.replace(None);
        gate.resolve(());

        for result in [joined(first).await, joined(waiter).await] {
            assert_rejects(result, "was released while it was being restored");
        }
        assert_eq!(h.agent.requests("session/resume").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn does_not_register_a_session_that_finishes_starting_after_shutdown() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        // The held reply keeps the session starting until the runtime has stopped.
        let gate = Deferred::<()>::new();
        h.agent.new_session_gate.replace(Some(gate.clone()));
        let start = launch(h.owned().start_session(h.start()));
        wait_for_requests(&h.agent, "session/new", 1).await;
        h.runtime.shutdown().await.unwrap();
        gate.resolve(());
        assert_rejects(
            joined(start).await,
            "stopped while the session was starting",
        );
        assert!(h.agent.requests("session/prompt").is_empty());
    })
    .await;
}

#[tokio::test]
async fn lets_a_turn_that_arrives_after_a_release_restore_the_session_afresh() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        let gate = Deferred::<()>::new();
        h.agent.resume_gate.replace(Some(gate.clone()));

        let released = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/resume", 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        let later = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        h.agent.resume_gate.replace(None);
        gate.resolve(());

        assert_rejects(
            joined(released).await,
            "was released while it was being restored",
        );
        joined(later).await.unwrap();
        assert_eq!(h.agent.requests("session/resume").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn reports_a_session_being_restored_as_busy_to_project_path_updates() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));
        let gate = Deferred::<()>::new();
        h.agent.resume_gate.replace(Some(gate.clone()));

        let turn = launch(h.owned().run_turn(h.resume(&started.agent_session_id)));
        wait_for_requests(&h.agent, "session/resume", 1).await;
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
            "is being restored",
        );
        gate.resolve(());
        joined(turn).await.unwrap();
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn does_not_register_a_restore_that_starts_after_shutdown() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.runtime.shutdown().await.unwrap();

        assert_rejects(
            h.runtime
                .run_turn(h.resume(&started.agent_session_id))
                .await,
            "runtime is shutting down",
        );
        assert!(!h.runtime.is_running(&started.agent_session_id));
        assert_eq!(h.agent.requests("initialize").len(), 1);
        assert_eq!(h.agent.requests("session/prompt").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn does_not_spawn_agy_for_a_start_that_arrives_after_shutdown() {
    support::bounded(async {
        let h = Harness::default();
        h.runtime.shutdown().await.unwrap();
        assert_rejects(
            h.runtime.start_session(h.start()).await,
            "runtime is shutting down",
        );
        assert!(h.agent.requests("initialize").is_empty());
    })
    .await;
}

#[tokio::test]
async fn ends_a_configuring_turn_quietly_when_its_chat_is_released() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| run_ended(&h.events).len() == 1).await;
        h.agent.config_reply_gate.replace(Some(Deferred::new()));

        let mut request = h.request();
        request.permission_mode = PermissionMode::Plan;
        let turn = launch(h.owned().run_turn(AcpResumeRequest {
            execution: request,
            agent_session_id: started.agent_session_id.clone(),
            native_path: None,
        }));
        wait_for_requests(&h.agent, "session/set_config_option", 2).await;
        h.runtime
            .release_session("chat-1", Some(&started.agent_session_id));

        joined(turn).await.unwrap();
        assert_eq!(count(&h.events, "rows"), 0);
        assert_eq!(run_ended(&h.events).len(), 1);
    })
    .await;
}
