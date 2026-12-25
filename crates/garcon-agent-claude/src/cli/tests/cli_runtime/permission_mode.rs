use std::time::Duration;

use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    resources::ExecutorResult,
};
use tokio::task::JoinHandle;

use super::*;

fn permission_update(
    mode: PermissionMode,
) -> garcon_interface::execution::AgentSessionConfigurationUpdate {
    use garcon_contract::agent_integration::AgentSettingsEnvelope;
    use garcon_interface::execution::{AgentSessionConfiguration, AgentSessionConfigurationUpdate};

    AgentSessionConfigurationUpdate {
        configuration: AgentSessionConfiguration {
            model: "sonnet".into(),
            permission_mode: mode,
            thinking_mode: ThinkingMode::None,
            settings: AgentSettingsEnvelope {
                owner_id: "claude".into(),
                schema_version: 1,
                values: json!({}).into(),
            },
            endpoint: None,
        },
        permission_mode_explicit: true,
    }
}

async fn permission_request(fake: &FakeClaude) -> serde_json::Value {
    let request = || {
        fake.writes()
            .into_iter()
            .find(|frame| frame["request"]["subtype"] == "set_permission_mode")
    };
    until(|| request().is_some()).await;
    request().unwrap()
}

async fn pending_permission_update(
    fixture: &Fixture,
) -> (JoinHandle<ExecutorResult<()>>, serde_json::Value) {
    let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
    enqueue_result(&fixture.fake).await;
    turn.await.unwrap().unwrap();
    let runtime = fixture.runtime.clone();
    let pending = tokio::task::spawn_local(async move {
        runtime
            .apply_configuration(
                SESSION,
                permission_update(PermissionMode::ManualBypass),
                None,
            )
            .await
    });
    let request = permission_request(&fixture.fake).await;
    assert_eq!(request["request"]["mode"], "default");
    assert!(!pending.is_finished());
    let session = fixture.runtime.session(SESSION).unwrap();
    assert_eq!(session.current_permission_mode(), PermissionMode::Default);
    assert_eq!(session.options().permission_mode, PermissionMode::Default);
    (pending, request["request_id"].clone())
}

#[tokio::test(start_paused = true)]
async fn confirms_manual_bypass_and_preserves_it_across_implicit_edits() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let (pending, id) = pending_permission_update(&fixture).await;
        fixture
            .fake
            .push(json!({"type":"control_response","response":{
                "request_id":id,"subtype":"success","response":{"mode":"manual"}
            }}));
        pending.await.unwrap().unwrap();
        let mut update = permission_update(PermissionMode::Default);
        update.permission_mode_explicit = false;
        let writes = fixture.fake.writes().len();
        fixture
            .runtime
            .apply_configuration(SESSION, update, None)
            .await
            .unwrap();
        assert_eq!(fixture.fake.writes().len(), writes);
        let session = fixture.runtime.session(SESSION).unwrap();
        assert_eq!(
            session.current_permission_mode(),
            PermissionMode::ManualBypass
        );
        assert_eq!(
            session.options().permission_mode,
            PermissionMode::ManualBypass
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn refuses_or_fences_unconfirmed_permission_changes_without_widening() {
    for (reply, expected) in [
        (
            Some(json!({"subtype":"error","error":"denied"})),
            AgentIntegrationErrorCode::INVALID_SETTINGS,
        ),
        (
            Some(json!({"subtype":"success","response":{"mode":"plan"}})),
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN,
        ),
        (
            Some(json!({"subtype":"success","response":{}})),
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN,
        ),
        (None, AgentIntegrationErrorCode::OUTCOME_UNKNOWN),
    ] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let (pending, id) = pending_permission_update(&fixture).await;
            let session = fixture.runtime.session(SESSION).unwrap();
            if let Some(mut response) = reply {
                response["request_id"] = id;
                fixture
                    .fake
                    .push(json!({"type":"control_response","response":response}));
            } else {
                tokio::time::advance(Duration::from_secs(10)).await;
            }
            let error = pending.await.unwrap().unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentIntegrationError>().unwrap().code,
                expected
            );
            assert_eq!(
                session.has_process(),
                expected == AgentIntegrationErrorCode::INVALID_SETTINGS
            );
            assert_eq!(session.current_permission_mode(), PermissionMode::Default);
            assert_eq!(session.options().permission_mode, PermissionMode::Default);
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_permission_reply_cannot_update_a_replacement_session() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let (pending, id) = pending_permission_update(&fixture).await;
        let original = fixture.runtime.session(SESSION).unwrap();
        let successor = Rc::new(crate::runtime_state::ClaudeRunningSession::new(
            original.options(),
        ));
        assert!(fixture.runtime.control.handle_response(
            SESSION,
            &json!({"type":"control_response","response":{
                "request_id":id,"subtype":"success","response":{"mode":"default"}
            }})
        ));
        fixture.runtime.register_session(successor.clone());
        let error = pending.await.unwrap().unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN
        );
        assert_eq!(successor.current_permission_mode(), PermissionMode::Default);
        assert_eq!(successor.options().permission_mode, PermissionMode::Default);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn disconnect_is_uncertain_and_a_processless_update_needs_no_reply() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let (pending, _) = pending_permission_update(&fixture).await;
        fixture.fake.exit(1);
        let error = pending.await.unwrap().unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN
        );
        let session = fixture.runtime.session(SESSION).unwrap();
        assert_eq!(session.current_permission_mode(), PermissionMode::Default);
        assert!(!session.has_process());
        fixture
            .runtime
            .apply_configuration(SESSION, permission_update(PermissionMode::Plan), None)
            .await
            .unwrap();
        assert_eq!(session.current_permission_mode(), PermissionMode::Plan);
        assert_eq!(session.options().permission_mode, PermissionMode::Plan);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn resume_does_not_submit_a_prompt_after_permission_refusal() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        let mut request = resume_request(SESSION, quiet());
        request.execution.permission_mode = PermissionMode::AcceptEdits;
        let resumed = resume(&fixture.runtime, request);
        let control = permission_request(&fixture.fake).await;
        assert_eq!(control["request"]["mode"], "acceptEdits");
        fixture
            .fake
            .push(json!({"type":"control_response","response":{
                "request_id":control["request_id"],"subtype":"error","error":"denied"
            }}));
        let error = resumed.await.unwrap().unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::INVALID_SETTINGS
        );
        assert_eq!(fixture.fake.user_messages().len(), 1);
        let session = fixture.runtime.session(SESSION).unwrap();
        assert_eq!(session.options().permission_mode, PermissionMode::Default);
    })
    .await;
}

fn permission_requests(fake: &FakeClaude) -> Vec<serde_json::Value> {
    fake.writes()
        .into_iter()
        .filter(|frame| frame["request"]["subtype"] == "set_permission_mode")
        .collect()
}

fn answer_permission(fake: &FakeClaude, request: &serde_json::Value, mode: &str) {
    fake.push(json!({"type":"control_response","response":{
        "request_id":request["request_id"],"subtype":"success","response":{"mode":mode}
    }}));
}

fn error_code(error: &(dyn std::error::Error + 'static)) -> AgentIntegrationErrorCode {
    error.downcast_ref::<AgentIntegrationError>().unwrap().code
}

async fn turn_during_an_open_update(
    fixture: &Fixture,
    mode: PermissionMode,
) -> (
    JoinHandle<ExecutorResult<()>>,
    JoinHandle<ExecutorResult<()>>,
    [serde_json::Value; 2],
) {
    let first = start(&fixture.runtime, start_request(SESSION, quiet()));
    enqueue_result(&fixture.fake).await;
    first.await.unwrap().unwrap();
    let runtime = fixture.runtime.clone();
    let update = tokio::task::spawn_local(async move {
        runtime
            .apply_configuration(
                SESSION,
                permission_update(PermissionMode::AcceptEdits),
                None,
            )
            .await
    });
    permission_request(&fixture.fake).await;
    let mut request = resume_request(SESSION, quiet());
    request.execution.permission_mode = mode;
    let turn = resume(&fixture.runtime, request);
    until(|| permission_requests(&fixture.fake).len() == 2).await;
    let requests: [_; 2] = permission_requests(&fixture.fake).try_into().unwrap();
    assert_eq!(requests[0]["request"]["mode"], "acceptEdits");
    assert_eq!(requests[1]["request"]["mode"], mode.as_str());
    assert_eq!(fixture.fake.user_messages().len(), 1);
    (update, turn, requests)
}

#[tokio::test(start_paused = true)]
async fn a_turn_during_an_open_update_sends_its_mode_before_the_prompt() {
    for mode in [PermissionMode::Default, PermissionMode::AcceptEdits] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let (update, turn, [older, newer]) = turn_during_an_open_update(&fixture, mode).await;
            answer_permission(&fixture.fake, &older, "acceptEdits");
            assert_eq!(
                error_code(update.await.unwrap().unwrap_err().as_ref()),
                AgentIntegrationErrorCode::OUTCOME_UNKNOWN
            );
            assert_eq!(fixture.fake.user_messages().len(), 1);
            answer_permission(&fixture.fake, &newer, mode.as_str());
            until(|| fixture.fake.user_messages().len() == 2).await;
            assert!(
                fixture
                    .runtime
                    .session(SESSION)
                    .unwrap()
                    .has_installed_permission_mode(mode)
            );
            enqueue_result(&fixture.fake).await;
            turn.await.unwrap().unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_older_update_settling_late_cannot_change_a_newer_confirmed_mode() {
    for answered in [true, false] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let (update, turn, [older, newer]) =
                turn_during_an_open_update(&fixture, PermissionMode::Default).await;
            answer_permission(&fixture.fake, &newer, "default");
            until(|| fixture.fake.user_messages().len() == 2).await;
            if answered {
                answer_permission(&fixture.fake, &older, "acceptEdits");
            } else {
                tokio::time::advance(Duration::from_secs(10)).await;
            }
            assert_eq!(
                error_code(update.await.unwrap().unwrap_err().as_ref()),
                AgentIntegrationErrorCode::OUTCOME_UNKNOWN
            );
            let session = fixture.runtime.session(SESSION).unwrap();
            assert!(session.has_process());
            assert!(session.has_installed_permission_mode(PermissionMode::Default));
            assert_eq!(session.options().permission_mode, PermissionMode::Default);
            enqueue_result(&fixture.fake).await;
            turn.await.unwrap().unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_turn_after_a_refused_update_sends_its_mode_again() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let (pending, id) = pending_permission_update(&fixture).await;
        fixture
            .fake
            .push(json!({"type":"control_response","response":{
                "request_id":id,"subtype":"error","error":"denied"
            }}));
        pending.await.unwrap().unwrap_err();
        let turn = resume(&fixture.runtime, resume_request(SESSION, quiet()));
        until(|| permission_requests(&fixture.fake).len() == 2).await;
        assert_eq!(fixture.fake.user_messages().len(), 1);
        let retry = permission_requests(&fixture.fake).remove(1);
        assert_eq!(retry["request"]["mode"], "default");
        answer_permission(&fixture.fake, &retry, "default");
        until(|| fixture.fake.user_messages().len() == 2).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_turn_after_a_timed_out_update_launches_a_process_with_its_mode() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let next = FakeClaude::new();
    spawner.then(first.clone()).then(next.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();
        let updater = runtime.clone();
        let pending = tokio::task::spawn_local(async move {
            updater
                .apply_configuration(
                    SESSION,
                    permission_update(PermissionMode::AcceptEdits),
                    None,
                )
                .await
        });
        permission_request(&first).await;
        tokio::time::advance(Duration::from_secs(10)).await;
        assert_eq!(
            error_code(pending.await.unwrap().unwrap_err().as_ref()),
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN
        );
        assert_eq!(first.kill_signals(), [ClaudeProcessSignal::Sigterm]);
        let turn = resume(&runtime, resume_request(SESSION, quiet()));
        enqueue_result(&next).await;
        turn.await.unwrap().unwrap();
        assert_eq!(first.user_messages().len(), 1);
        let arguments = spawner.arguments(1);
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair[0] == "--permission-mode" && pair[1] == "default")
        );
        assert!(permission_requests(&next).is_empty());
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn turns_with_an_unchanged_mode_send_no_permission_update() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        let mut accept_edits = resume_request(SESSION, quiet());
        accept_edits.execution.permission_mode = PermissionMode::AcceptEdits;
        for (request, updates) in [(resume_request(SESSION, quiet()), 0), (accept_edits, 1)] {
            let turn = resume(&fixture.runtime, request);
            if updates == 1 {
                let update = permission_request(&fixture.fake).await;
                answer_permission(&fixture.fake, &update, "acceptEdits");
            }
            enqueue_result(&fixture.fake).await;
            turn.await.unwrap().unwrap();
            assert_eq!(permission_requests(&fixture.fake).len(), updates);
        }
        let mut unchanged = resume_request(SESSION, quiet());
        unchanged.execution.permission_mode = PermissionMode::AcceptEdits;
        let turn = resume(&fixture.runtime, unchanged);
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        assert_eq!(permission_requests(&fixture.fake).len(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_confirmed_reply_cannot_change_a_successor_process_in_the_same_session() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let (pending, id) = pending_permission_update(&fixture).await;
        let session = fixture.runtime.session(SESSION).unwrap();
        assert!(fixture.runtime.control.handle_response(
            SESSION,
            &json!({"response":{"request_id":id,"subtype":"success","response":{"mode":"default"}}})
        ));
        let mut process = session.take_process().unwrap();
        let identity = Rc::new(());
        process.identity = identity.clone();
        session.attach_process(process);
        let error = pending.await.unwrap().unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN
        );
        assert!(session.is_current_process(&identity));
        assert_eq!(session.current_permission_mode(), PermissionMode::Default);
        assert_eq!(session.options().permission_mode, PermissionMode::Default);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn narrowing_manual_bypass_prompts_for_tools_in_the_reply_batch_and_after_refusal() {
    for refused in [false, true] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let events = Events::default();
            let mut request = start_request(SESSION, events.operation("active"));
            request.execution.permission_mode = PermissionMode::ManualBypass;
            let turn = start(&fixture.runtime, request);
            enqueue_input_started(&fixture.fake).await;
            let tool = |id: &str| {
                json!({
                    "type":"control_request","request_id":id,
                    "request":{"subtype":"can_use_tool","tool_name":"Bash",
                        "tool_use_id":id,"input":{"command":"printf ok"}}
                })
            };
            fixture.fake.push(tool("before"));
            until(|| {
                fixture.fake.writes().iter().any(|frame| {
                    frame["response"]["request_id"] == "before"
                        && frame["response"]["response"]["behavior"] == "allow"
                })
            })
            .await;
            let runtime = fixture.runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                runtime
                    .apply_configuration(SESSION, permission_update(PermissionMode::Default), None)
                    .await
            });
            let change = permission_request(&fixture.fake).await;
            let mut response = if refused {
                json!({"subtype":"error","error":"denied"})
            } else {
                json!({"subtype":"success","response":{"mode":"default"}})
            };
            response["request_id"] = change["request_id"].clone();
            let reply = json!({"type":"control_response","response":response});
            fixture
                .fake
                .push_raw(&format!("{reply}\n{}\n", tool("batched")));
            let result = pending.await.unwrap();
            if refused {
                let error = result.unwrap_err();
                assert_eq!(
                    error.downcast_ref::<AgentIntegrationError>().unwrap().code,
                    AgentIntegrationErrorCode::OUTCOME_UNKNOWN
                );
            } else {
                result.unwrap();
            }
            until(|| events.permissions().len() == 1).await;
            fixture.fake.push(tool("later"));
            until(|| events.permissions().len() == 2).await;
            assert!(!fixture.fake.writes().iter().any(|frame| {
                matches!(
                    frame["response"]["request_id"].as_str(),
                    Some("batched" | "later")
                )
            }));
            fixture.runtime.shutdown().await.unwrap();
            turn.await.unwrap().unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn idle_native_bypass_changes_retire_before_reuse_in_both_directions() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let bypass = FakeClaude::new();
    let next = FakeClaude::new();
    spawner
        .then(first.clone())
        .then(bypass.clone())
        .then(next.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();
        for (index, mode, child) in [
            (1, PermissionMode::BypassPermissions, &bypass),
            (2, PermissionMode::Default, &next),
        ] {
            runtime
                .apply_configuration(SESSION, permission_update(mode), None)
                .await
                .unwrap();
            assert!(!runtime.session(SESSION).unwrap().has_process());
            let mut request = resume_request(SESSION, quiet());
            request.execution.permission_mode = mode;
            let turn = resume(&runtime, request);
            enqueue_result(child).await;
            turn.await.unwrap().unwrap();
            assert_eq!(
                spawner
                    .arguments(index)
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions"),
                mode == PermissionMode::BypassPermissions
            );
        }
        for child in [first, bypass, next] {
            assert!(
                !child
                    .writes()
                    .iter()
                    .any(|frame| frame["request"]["subtype"] == "set_permission_mode")
            );
        }
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn active_native_bypass_narrowing_requires_confirmation_and_fences_reuse() {
    for refused in [false, true] {
        let spawner = Spawner::shared();
        let first = FakeClaude::new();
        let next = FakeClaude::new();
        spawner.then(first.clone()).then(next.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner.clone(), async {
            let mut request = start_request(SESSION, quiet());
            request.execution.permission_mode = PermissionMode::BypassPermissions;
            let turn = start(&runtime, request);
            enqueue_input_started(&first).await;
            let updater = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                updater
                    .apply_configuration(SESSION, permission_update(PermissionMode::Default), None)
                    .await
            });
            let change = permission_request(&first).await;
            let mut response = if refused {
                json!({"subtype":"error","error":"denied"})
            } else {
                json!({"subtype":"success","response":{"mode":"default"}})
            };
            response["request_id"] = change["request_id"].clone();
            first.push(json!({"type":"control_response","response":response}));
            let result = pending.await.unwrap();
            let session = runtime.session(SESSION).unwrap();
            if refused {
                assert_eq!(
                    result
                        .unwrap_err()
                        .downcast_ref::<AgentIntegrationError>()
                        .unwrap()
                        .code,
                    AgentIntegrationErrorCode::OUTCOME_UNKNOWN
                );
                assert!(!session.has_process());
                assert_eq!(first.kill_signals(), [ClaudeProcessSignal::Sigterm]);
                assert_eq!(
                    session.current_permission_mode(),
                    PermissionMode::BypassPermissions
                );
            } else {
                result.unwrap();
                assert!(session.has_process());
                assert_eq!(session.current_permission_mode(), PermissionMode::Default);
                first.push(json!({"type":"result","is_error":false,"result":"done"}));
                enqueue_provider_state(&first, "idle");
            }
            turn.await.unwrap().unwrap();
            let resumed = resume(&runtime, resume_request(SESSION, quiet()));
            enqueue_result(&next).await;
            resumed.await.unwrap().unwrap();
            assert!(
                !spawner
                    .arguments(1)
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions")
            );
            assert!(
                !next
                    .writes()
                    .iter()
                    .any(|frame| frame["request"]["subtype"] == "set_permission_mode")
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_narrowing_retires_a_process_with_an_unconfirmed_return_to_native_bypass() {
    for (reopened, code) in [
        (
            PermissionMode::BypassPermissions,
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN,
        ),
        (
            PermissionMode::AcceptEdits,
            AgentIntegrationErrorCode::INVALID_SETTINGS,
        ),
    ] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let mut request = start_request(SESSION, quiet());
            request.execution.permission_mode = PermissionMode::BypassPermissions;
            let turn = start(&fixture.runtime, request);
            enqueue_input_started(&fixture.fake).await;
            let mut updates = Vec::new();
            for mode in [PermissionMode::Default, reopened, PermissionMode::Plan] {
                let runtime = fixture.runtime.clone();
                updates.push(tokio::task::spawn_local(async move {
                    runtime
                        .apply_configuration(SESSION, permission_update(mode), None)
                        .await
                }));
                until(|| permission_requests(&fixture.fake).len() == updates.len()).await;
                if mode == PermissionMode::Default {
                    let narrowed = permission_requests(&fixture.fake).remove(0);
                    answer_permission(&fixture.fake, &narrowed, "default");
                    let session = fixture.runtime.session(SESSION).unwrap();
                    until(|| session.has_installed_permission_mode(PermissionMode::Default)).await;
                }
            }
            let refused = permission_requests(&fixture.fake).remove(2);
            assert_eq!(refused["request"]["mode"], "plan");
            fixture
                .fake
                .push(json!({"type":"control_response","response":{
                    "request_id":refused["request_id"],"subtype":"error","error":"denied"
                }}));
            let error = updates.remove(2).await.unwrap().unwrap_err();
            assert_eq!(error_code(error.as_ref()), code);
            let retired = reopened == PermissionMode::BypassPermissions;
            let session = fixture.runtime.session(SESSION).unwrap();
            assert_eq!(session.has_process(), !retired);
            assert_eq!(
                fixture.fake.kill_signals().as_slice(),
                if retired {
                    &[ClaudeProcessSignal::Sigterm][..]
                } else {
                    &[]
                }
            );
            fixture.runtime.shutdown().await.unwrap();
            turn.await.unwrap().unwrap();
        })
        .await;
    }
}
