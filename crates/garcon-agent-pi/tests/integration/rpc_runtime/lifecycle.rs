use std::{cell::RefCell, rc::Rc, time::Duration};

use garcon_agent_pi::{
    lazy_runtime::PiRuntime,
    runtime_types::{PiExecutionRequest, PiResumeRequest, PiStartRequest},
};
use garcon_agents_common::execution::provider_proxy::{PROXY_ENV_VARS, testing::TestProxy};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    chat_modes::ThinkingMode,
};
use serde_json::json;
use tokio::{
    fs,
    task::LocalSet,
    time::{sleep, timeout},
};

use super::harness::{
    ExecutionOptions, Fake, Harness, IdlePurgeTiming, SESSION_ID, WAIT, assert_contains,
    assert_flag, assert_matches, joined, settle_io, settled, spawn_start, spawn_turn,
};

#[tokio::test]
async fn starts_a_session_with_rpc_args_readiness_handshake_and_no_session_flag() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let activated = Rc::new(RefCell::new(None));
            let callback_activation = Rc::clone(&activated);
            let (request, published) = harness.start(ExecutionOptions {
                run_id: Some("run-start"),
                ..Default::default()
            });
            let started = runtime
                .start_session(PiStartRequest {
                    on_session_activated: Some(Rc::new(move |session| {
                        callback_activation.replace(Some(session.clone()));
                        Ok(())
                    })),
                    ..request
                })
                .await
                .unwrap();

            assert_eq!(started.agent_session_id, SESSION_ID);
            assert_eq!(
                started.native_path.as_deref(),
                Some(harness.session_path(SESSION_ID).as_str())
            );
            let activated = activated
                .borrow_mut()
                .take()
                .expect("the activation callback did not run");
            assert_eq!(activated.agent_session_id, started.agent_session_id);
            assert_eq!(activated.native_path, started.native_path);

            let fake = harness.fake(0).await;
            assert_eq!(harness.spawn_count(), 1);
            let args = fake.args();
            assert_flag(&args, "--mode", "rpc");
            assert_flag(&args, "--model", "github-copilot/gpt-5.4");
            assert_flag(&args, "--thinking", "off");
            assert!(!args.iter().any(|arg| arg == "--session"));
            let prompt = fake.wait_for_command("prompt").await;
            let commands = fake.commands();
            let kinds = commands
                .iter()
                .filter_map(|command| command["type"].as_str())
                .collect::<Vec<_>>();
            assert_eq!(kinds, ["set_steering_mode", "get_state", "prompt"]);
            assert_eq!(fake.commands()[0]["mode"], "all");
            assert_eq!(prompt["message"], "hello");

            harness.wait_for_active(SESSION_ID).await;
            fake.push_event(settled()).await;
            published.wait_for_events(1).await;
            assert_eq!(
                json!(published.events()),
                json!([{ "type": "run-ended", "runId": "run-start", "outcome": "finished" }])
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn scrubs_nested_pi_session_environment_and_preserves_extension_configuration() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (request, _unused) = harness.start(ExecutionOptions {
                env: vec![
                    ("PI_SESSION_FILE", "/home/someone/session.jsonl".to_owned()),
                    ("PI_SESSION_ID", "outer-session".to_owned()),
                    ("PI_CODING_AGENT_SESSION_DIR", harness.sessions_directory()),
                    ("PI_MODELS_DEV_OVERRIDE_PROVIDERS", "all".to_owned()),
                ],
                ..Default::default()
            });
            harness.runtime().start_session(request).await.unwrap();
            let fake = harness.fake(0).await;

            let env = fake.environment();
            for name in [
                "PI_SESSION_FILE",
                "PI_SESSION_ID",
                "PI_CODING_AGENT_SESSION_DIR",
            ] {
                assert!(env.get(name).is_none(), "{name} reached the child: {env}");
            }
            assert_eq!(env["PI_OFFLINE"], "1");
            assert_eq!(env["PI_SKIP_VERSION_CHECK"], "1");
            assert_eq!(env["PI_TELEMETRY"], "0");
            assert_eq!(env["PI_MODELS_DEV_OVERRIDE_PROVIDERS"], "all");
            harness.runtime().shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_startsession_when_the_resolved_model_differs_from_the_requested_one() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                command: Some("must not launch"),
                spawn: Some(json!({ "modelId": "other-model" })),
                ..Default::default()
            });
            let started = runtime.start_session(request).await;
            runtime.shutdown().await.unwrap();

            let error = started.err().unwrap().to_string();
            assert!(error.contains("resolved model"), "{error}");
            let fake = harness.fake(0).await;
            assert!(
                fake.commands()
                    .iter()
                    .all(|command| command["type"] != "prompt")
            );
        })
        .await;
}

#[tokio::test]
async fn accepts_a_requested_thinking_level_that_pi_clamps_for_the_resolved_model() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                model: Some("fireworks/accounts/fireworks/models/kimi-k3"),
                spawn: Some(json!({
                    "modelProvider": "fireworks",
                    "modelId": "accounts/fireworks/models/kimi-k3",
                    "thinkingLevel": "minimal",
                    "thinkingLevelMap": { "off": null, "minimal": "low" },
                })),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();
            assert_eq!(started.agent_session_id, SESSION_ID);
            let fake = harness.fake(0).await;
            harness.wait_for_active(SESSION_ID).await;
            fake.push_event(settled()).await;
            settle_io().await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_startsession_when_the_process_exits_before_readiness() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                spawn: Some(json!({ "exitAfterMs": 1 })),
                ..Default::default()
            });
            let started = timeout(WAIT, runtime.start_session(request)).await.unwrap();
            assert!(
                started
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("Pi process exited with code 1")
            );
            assert!(!runtime.is_running(SESSION_ID));
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_initial_session_identity_before_prompt_preflight_completes() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, published) = harness.start(ExecutionOptions {
                run_id: Some("run-start"),
                spawn: Some(json!({ "prompt": "hold" })),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();

            assert_eq!(started.agent_session_id, SESSION_ID);
            assert!(runtime.is_running(&started.agent_session_id));
            assert!(
                runtime
                    .capture_steer_target(&started.agent_session_id)
                    .is_none()
            );
            assert!(runtime.abort(&started.agent_session_id).await.unwrap());
            published.wait_for_events(1).await;
            let fake = harness.fake(0).await;
            fake.wait_killed().await;
            assert_eq!(
                json!(published.events()),
                json!([{ "type": "run-ended", "runId": "run-start", "outcome": "finished" }])
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reports_an_initial_prompt_rejection_after_session_identity_is_returned() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, published) = harness.start(ExecutionOptions {
                run_id: Some("run-start"),
                spawn: Some(json!({ "prompt": "reject" })),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();
            assert_eq!(started.agent_session_id, SESSION_ID);
            published.wait_for_events(1).await;
            let fake = harness.fake(0).await;
            fake.wait_killed().await;

            let events = published.events();
            assert_eq!(events.len(), 1);
            assert_matches(
                &events[0],
                &json!({
                    "type": "run-ended",
                    "runId": "run-start",
                    "outcome": "failed",
                    "error": { "code": "PROVIDER_FAILURE" },
                }),
            );
            assert_contains(&events[0]["error"]["message"], "scripted prompt rejection");
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn kills_a_process_whose_readiness_handshake_is_still_pending_during_shutdown() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                spawn: Some(json!({ "setSteeringMode": "hold" })),
                ..Default::default()
            });
            let starting = spawn_start(runtime.clone(), request);
            let fake = harness.fake(0).await;
            fake.wait_for_command("set_steering_mode").await;

            runtime.shutdown().await.unwrap();

            assert!(joined(starting).await.is_err());
            fake.wait_killed().await;
            assert!(runtime.running_sessions().is_empty());
        })
        .await;
}

#[tokio::test]
async fn reuses_a_warm_session_for_matching_turns_and_respawns_on_model_drift() {
    LocalSet::new()
        .run_until(async {
            let proxy = Rc::new(TestProxy::direct());
            let harness = Harness::with_proxy(None, proxy.clone()).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;

            let steering_modes = |fake: &Fake| {
                fake.commands()
                    .iter()
                    .filter(|command| command["type"] == "set_steering_mode")
                    .count()
            };
            let options = ExecutionOptions {
                env: PROXY_ENV_VARS
                    .into_iter()
                    .map(|name| (name, "http://synthetic.invalid:8080".to_owned()))
                    .chain([("PI_PROXY_CHECK", "yes".to_owned())])
                    .collect(),
                ..Default::default()
            };
            let (request, _first) = harness.resume(options, SESSION_ID, None);
            let first_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let first_started_at = runtime.running_sessions()[0].started_at.clone();
            let fake = harness.fake(0).await;
            assert_eq!(fake.environment()["PI_PROXY_CHECK"], "yes");
            assert_eq!(fake.environment()["PI_PROXY_PRESENT"], "false");
            fake.push_event(settled()).await;
            joined(first_turn).await.unwrap();

            sleep(Duration::from_millis(5)).await;
            let (request, _second) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let second_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let second_started_at = runtime.running_sessions()[0].started_at.clone();
            assert!(second_started_at > first_started_at);
            fake.push_event(settled()).await;
            joined(second_turn).await.unwrap();
            assert_eq!(harness.spawn_count(), 1);
            assert_eq!(proxy.calls(), 1);
            assert_eq!(steering_modes(&fake), 1);

            fs::create_dir_all(harness.root().join("moved-project"))
                .await
                .unwrap();
            let PiResumeRequest {
                execution,
                agent_session_id,
                native_path,
            } = harness
                .resume(ExecutionOptions::default(), SESSION_ID, None)
                .0;
            let moved = PiResumeRequest {
                execution: PiExecutionRequest {
                    project_path: harness
                        .root()
                        .join("moved-project")
                        .to_str()
                        .unwrap()
                        .to_owned(),
                    ..execution
                },
                agent_session_id,
                native_path,
            };
            let moved_turn = spawn_turn(runtime.clone(), moved);
            harness.wait_for_active(SESSION_ID).await;
            harness.fake(1).await.push_event(settled()).await;
            joined(moved_turn).await.unwrap();
            assert_eq!(harness.spawn_count(), 2);

            let (request, _drift) = harness.resume(
                ExecutionOptions {
                    model: Some("github-copilot/gpt-9"),
                    spawn: Some(json!({ "modelId": "gpt-9" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let drift_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 3);
            let replacement = harness.fake(2).await;
            assert_eq!(steering_modes(&replacement), 1);
            replacement.push_event(settled()).await;
            joined(drift_turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn serializes_turn_launch_and_never_starts_two_processes_for_one_session_concurrently() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _first) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "setSteeringMode": "hold" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let first = spawn_turn(runtime.clone(), request);
            let fake = harness.fake(0).await;
            fake.wait_for_command("set_steering_mode").await;

            let (second, _second_events) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let error = runtime.run_turn(second).await.unwrap_err();
            assert!(
                error.to_string().contains("already starting a turn"),
                "{error}"
            );

            fake.set_behavior(json!({ "setSteeringMode": "accept" }))
                .await;
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 1);
            fake.push_event(settled()).await;
            joined(first).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn awaits_old_process_exit_and_fences_its_buffered_events_before_a_drift_respawn() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, first_published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-first"),
                    spawn: Some(json!({ "holdExit": true })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let first = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let old = harness.fake(0).await;
            old.push_event(settled()).await;
            joined(first).await.unwrap();
            assert_eq!(first_published.events().len(), 1);

            let (request, drift_published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-drift"),
                    model: Some("github-copilot/gpt-9"),
                    spawn: Some(json!({ "modelId": "gpt-9" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let drift = spawn_turn(runtime.clone(), request);
            old.wait_killed().await;
            assert_eq!(old.signals(), ["SIGTERM"]);
            assert_eq!(harness.spawn_count(), 1);

            old.push_event(settled()).await;
            old.close(143).await;
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 2);
            assert_eq!(first_published.events().len(), 1);
            assert_eq!(json!(drift_published.events()), json!([]));
            let replacement = harness.fake(1).await;
            replacement.push_event(settled()).await;
            joined(drift).await.unwrap();
            assert_eq!(
                json!(drift_published.events()),
                json!([{ "type": "run-ended", "runId": "run-drift", "outcome": "finished" }])
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn releases_an_session_without_retiring_a_sibling_or_replacement() {
    for phase in ["idle", "active"] {
        LocalSet::new()
            .run_until(releases_without_retiring(phase))
            .await;
    }
}

async fn releases_without_retiring(phase: &'static str) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    let path = harness
        .write_session_file(SESSION_ID, "native history")
        .await;
    let (request, _turn_events) =
        harness.resume(ExecutionOptions::default(), SESSION_ID, Some(path.clone()));
    let mut turn = Some(spawn_turn(runtime.clone(), request));
    harness.wait_for_active(SESSION_ID).await;
    let released = harness.fake(0).await;
    if phase == "idle" {
        released.push_event(settled()).await;
        joined(turn.take().unwrap()).await.unwrap();
    }
    let (request, _sibling) = harness.start(ExecutionOptions {
        chat_id: Some("sibling-chat"),
        spawn: Some(json!({ "sessionId": "pi-sibling" })),
        ..Default::default()
    });
    runtime.start_session(request).await.unwrap();
    harness.wait_for_active("pi-sibling").await;
    let sibling = harness.fake(1).await;

    runtime
        .release_session("different-chat", SESSION_ID)
        .await
        .unwrap();
    runtime
        .release_session("chat-2", "unrelated-session")
        .await
        .unwrap();
    settle_io().await;
    assert!(!released.killed(), "{phase}");
    runtime.release_session("chat-2", SESSION_ID).await.unwrap();
    if let Some(turn) = turn {
        joined(turn).await.unwrap();
    }
    released.wait_killed().await;
    assert_eq!(released.signals(), ["SIGTERM"], "{phase}");
    settle_io().await;
    assert!(!sibling.killed(), "{phase}");
    assert!(runtime.is_running("pi-sibling"), "{phase}");
    assert_eq!(fs::read_to_string(&path).await.unwrap(), "native history");

    let (request, _replacement) = harness.start(ExecutionOptions {
        chat_id: Some("chat-2"),
        spawn: Some(json!({ "sessionId": "pi-replacement" })),
        ..Default::default()
    });
    runtime.start_session(request).await.unwrap();
    harness.wait_for_active("pi-replacement").await;
    let replacement = harness.fake(2).await;
    runtime.release_session("chat-2", SESSION_ID).await.unwrap();
    settle_io().await;
    assert!(!replacement.killed(), "{phase}");
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn awaits_a_session_retirement_already_requested_by_stop() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                spawn: Some(json!({ "holdExit": true })),
                ..Default::default()
            });
            runtime.start_session(request).await.unwrap();
            harness.wait_for_active(SESSION_ID).await;
            assert!(runtime.abort(SESSION_ID).await.unwrap());
            let fake = harness.fake(0).await;
            fake.wait_killed().await;
            assert!(!fake.disconnected());

            let mut release = std::pin::pin!(runtime.release_session("chat-1", SESSION_ID));
            assert!(futures::poll!(&mut release).is_pending());

            fake.close(143).await;
            timeout(WAIT, release).await.unwrap().unwrap();
            fake.wait_disconnected().await;
            assert_eq!(fake.signals(), ["SIGTERM"]);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn keeps_active_sessions_through_purge_ticks_and_awaits_an_idle_purge_tombstone() {
    LocalSet::new()
        .run_until(async {
            struct PurgeClock(tokio::sync::Notify);

            impl garcon_js::Clock for PurgeClock {
                fn now_ms(&self) -> i64 {
                    self.0.notify_waiters();
                    0
                }
            }

            let clock = Rc::new(PurgeClock(tokio::sync::Notify::new()));
            let harness = Harness::new(Some(IdlePurgeTiming {
                clock: clock.clone(),
                interval_ms: 1,
                max_idle_ms: 0,
            }))
            .await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _first) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "holdExit": true })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let first = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let tick = clock.0.notified();
            runtime.start_purge_timer();
            timeout(WAIT, tick).await.expect("active purge tick");
            assert!(runtime.is_running(SESSION_ID));
            let fake = harness.fake(0).await;
            assert!(!fake.killed());

            fake.push_event(settled()).await;
            joined(first).await.unwrap();
            fake.wait_killed().await;

            let (request, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let owner = runtime.clone();
            let mut next = Box::pin(async move { owner.run_turn(request).await });
            assert!(futures::poll!(&mut next).is_pending());
            let next = tokio::task::spawn_local(next);
            assert_eq!(harness.spawn_count(), 1);
            fake.close(143).await;
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 2);
            let replacement = harness.fake(1).await;
            replacement.push_event(settled()).await;
            joined(next).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn verifies_thinking_identity_and_respawns_when_thinking_changes() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let high = || ExecutionOptions {
                thinking_mode: Some(ThinkingMode::High),
                ..Default::default()
            };
            let (request, _unused) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "thinkingLevel": "medium" })),
                    ..high()
                },
                SESSION_ID,
                None,
            );
            let error = runtime.run_turn(request).await.unwrap_err();
            assert!(error.to_string().contains("thinking level"), "{error}");

            let (request, _turn) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "thinkingLevel": "high" })),
                    ..high()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let second = harness.fake(1).await;
            assert_flag(&second.args(), "--thinking", "high");
            second.push_event(settled()).await;
            joined(turn).await.unwrap();

            let (request, _turn) = harness.resume(
                ExecutionOptions {
                    thinking_mode: Some(ThinkingMode::Ultra),
                    spawn: Some(json!({ "thinkingLevel": "xhigh" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let ultra_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let third = harness.fake(2).await;
            assert_flag(&third.args(), "--thinking", "xhigh");
            third.push_event(settled()).await;
            joined(ultra_turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn resumes_only_with_an_existing_absolute_session_path_never_a_bare_id() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (missing, _unused) = harness.resume(
                ExecutionOptions::default(),
                "missing-session",
                Some(harness.session_path("missing")),
            );
            let error = runtime.run_turn(missing).await.unwrap_err();
            assert!(
                error.to_string().contains("could not be resolved"),
                "{error}"
            );
            assert_eq!(harness.spawn_count(), 0);

            harness.write_session_file(SESSION_ID, "").await;
            let path = harness.session_path(SESSION_ID);
            let (request, _turn) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, Some(path.clone()));
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            assert_flag(&fake.args(), "--session", &path);
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn canonicalizes_resume_paths_and_rejects_non_files_before_spawning() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let real_path = harness.write_session_file(SESSION_ID, "").await;
            let symlink = harness.root().join("sessions").join("linked-session.jsonl");
            std::os::unix::fs::symlink(&real_path, &symlink).unwrap();
            let symlink = symlink.to_str().unwrap().to_owned();

            let (request, _turn) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, Some(symlink));
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            assert_flag(&fake.args(), "--session", &real_path);
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            runtime.shutdown().await.unwrap();

            fs::remove_file(&real_path).await.unwrap();
            fs::create_dir(&real_path).await.unwrap();
            let invalid_runtime = harness.another_runtime();
            let (request, _turn) = harness.resume(
                ExecutionOptions::default(),
                SESSION_ID,
                Some(real_path.clone()),
            );
            let error = invalid_runtime.run_turn(request).await.unwrap_err();
            assert!(
                error.to_string().contains("could not be resolved"),
                "{error}"
            );
            assert_eq!(harness.spawn_count(), 1);
            invalid_runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn maps_valid_image_data_urls_to_rpc_prompt_images_and_rejects_malformed_attachments() {
    LocalSet::new()
        .run_until(async {
            let attachment = |name: &str, mime_type: &str, data: &str| AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data: data.to_owned(),
                name: Some(name.to_owned()),
                mime_type: mime_type.to_owned(),
            };
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                images: vec![attachment(
                    "screen.png",
                    "image/png",
                    "data:image/png;base64,aW1hZ2U=",
                )],
                ..Default::default()
            });
            runtime.start_session(request).await.unwrap();
            let fake = harness.fake(0).await;
            let prompt = fake.wait_for_command("prompt").await;
            assert_eq!(
                prompt["images"],
                json!([{ "type": "image", "data": "aW1hZ2U=", "mimeType": "image/png" }])
            );
            settle_io().await;
            runtime.shutdown().await.unwrap();

            let malformed_runtime = harness.another_runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                images: vec![attachment("notes.txt", "text/plain", "not-a-data-url")],
                ..Default::default()
            });
            let error = malformed_runtime
                .start_session(request)
                .await
                .err()
                .expect("malformed attachment must fail the start");
            assert!(
                error.to_string().contains("only base64 image data URLs"),
                "{error}"
            );
            assert_eq!(harness.spawn_count(), 1);
            malformed_runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn fails_the_turn_when_the_resumed_identity_does_not_match_the_registry() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _unused) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "sessionId": "some-other-session" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let error = runtime.run_turn(request).await.unwrap_err();
            assert!(error.to_string().contains("resumed session"), "{error}");
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn replaces_plan_process_when_the_tool_set_changes()
-> garcon_interface::resources::ExecutorResult<()> {
    use garcon_contract::chat_modes::PermissionMode::{Default, Plan};
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            for (index, mode) in [(0, Plan), (0, Plan), (1, Default), (2, Plan)] {
                let (mut request, _events) =
                    harness.resume(ExecutionOptions::default(), SESSION_ID, None);
                request.execution.permission_mode = mode;
                let turn = spawn_turn(runtime.clone(), request);
                harness.wait_for_active(SESSION_ID).await;
                assert_eq!(harness.spawn_count(), index + 1);
                harness.fake(index).await.push_event(settled()).await;
                joined(turn).await?;
            }
            runtime.shutdown().await
        })
        .await
}
