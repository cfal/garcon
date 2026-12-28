use std::path::Path;

use garcon_agents_common::execution::runtime_events::{AgentRuntimeOperation, PrepareDelivery};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_test_doubles::conformance_host;
use tokio::{io::AsyncWriteExt, process::Command, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    config::create_pi_config,
    lazy_runtime::PiRuntime,
    rpc_client::{PiRpcClient, PiRpcClientOptions},
};

fn runtime(root: &Path) -> PiRpcRuntime {
    let host = conformance_host("pi", root).unwrap();
    let config = Rc::new(create_pi_config(host.environment));
    let models = Rc::new(PiModelCatalogService::new(config.clone()));
    PiRpcRuntime::new(config, host.logger, models)
}

async fn steerable_session(runtime: &PiRpcRuntime) -> Session {
    let mut command = Command::new("cat");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut child = ProcessGroupChild::spawn(command).await.unwrap();
    let stdin = child.take_stdin().unwrap();
    let stdout = child.take_stdout().unwrap();
    let process = PiProcess::supervise(child);
    let client = PiRpcClient::new(
        Some(Box::new(stdin)),
        Some(Box::new(stdout)),
        process.exit_receiver(),
        process.killed_flag(),
        PiRpcClientOptions {
            on_event: Rc::new(|_| {}),
            on_malformed: Rc::new(|_| {}),
            on_stdout_overflow: Rc::new(|_| {}),
        },
    );
    let id = "pi-steer-session";
    let turn = Rc::new(RefCell::new(PiActiveTurn {
        operation: AgentRuntimeOperation {
            run_id: "steer".into(),
            publish: Rc::new(|_| {}),
        },
        bound: true,
        dialogs: Default::default(),
        notices: Default::default(),
        stop_requested: false,
        pending_steer_confirmations: Vec::new(),
        settlement: Settlement::Running,
        completion: Completion::Pending,
        failure_message: None,
        final_response: None,
        steering_queue: Vec::new(),
        follow_up_queue: Vec::new(),
        settle: None,
    }));
    let session = Rc::new(RefCell::new(PiRpcSession {
        project: ".".into(),
        plan: false,
        mark: "test".into(),
        ready: true,
        revision: 0,
        mode: PermissionMode::Default,
        generation: 0,
        state: SessionState::Active,
        id: id.to_owned(),
        chat_id: "chat-1".to_owned(),
        native_path: None,
        model: "fake/model".to_owned(),
        thinking: None,
        process: Some(process),
        client: Some(client),
        turn: Some(turn),
        native_run_open: true,
        conversation_observed: true,
        delivery_reservations: 0,
        pending_finish: false,
        start_time: 0,
        last_activity_at: 0,
        exit_promise: None,
    }));
    runtime
        .0
        .sessions
        .borrow_mut()
        .insert(id.to_owned(), session.clone());
    runtime.0.live.borrow_mut().push(session.clone());
    session
}

#[tokio::test]
async fn a_second_settle_during_steering_preserves_evidence_of_a_restarted_run() {
    LocalSet::new()
        .run_until(timeout(std::time::Duration::from_secs(12), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            session.borrow_mut().delivery_reservations = 1;
            for kind in ["agent_settled", "agent_start", "agent_settled"] {
                runtime
                    .route_event(&session, 0, &json!({"type": kind}))
                    .unwrap();
            }
            assert!(!session.borrow().native_run_open);
            assert!(session.borrow().pending_finish);
            assert_eq!(session.borrow().state, SessionState::Active);
            session.borrow_mut().delivery_reservations = 0;
            runtime.flush_pending_finish(&session);
            assert_eq!(
                session.borrow().state,
                SessionState::Retiring,
                "restarted session was reusable"
            );
            let retired = session.borrow().exit_promise.clone().unwrap();
            retired.await.unwrap();
            assert!(runtime.0.sessions.borrow().is_empty());
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn oversized_stdout_retires_the_session_and_fails_the_active_turn() {
    LocalSet::new()
        .run_until(timeout(std::time::Duration::from_secs(12), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let (process, _held_client, turn) = {
                let state = session.borrow();
                (
                    state.process.clone().unwrap(),
                    state.client.clone().unwrap(),
                    state.turn.clone().unwrap(),
                )
            };
            let published = Rc::new(RefCell::new(Vec::new()));
            turn.borrow_mut().operation.publish = Rc::new({
                let published = published.clone();
                move |event| published.borrow_mut().push(event)
            });
            let accepted = Rc::new(RefCell::new(Vec::new()));
            let frame = br#"{"type":"within_limit"}"#;
            let (mut stdout, read) = tokio::io::duplex(128);
            let client = PiRpcClient::new_with_stdout_cap(
                Some(Box::new(tokio::io::sink())),
                Some(Box::new(read)),
                process.exit_receiver(),
                process.killed_flag(),
                PiRpcClientOptions {
                    on_event: Rc::new({
                        let accepted = accepted.clone();
                        move |event| accepted.borrow_mut().push(event["type"].clone())
                    }),
                    on_malformed: Rc::new(|_| panic!("expected a framed event")),
                    on_stdout_overflow: Rc::new({
                        let runtime = runtime.clone();
                        let session = Rc::downgrade(&session);
                        move |message| runtime.handle_stdout_overflow(&session.upgrade().unwrap(), 0, message)
                    }),
                },
                frame.len(),
            );
            session.borrow_mut().client = Some(client.clone());
            let pending = client.send_unbounded(command("get_state", []), None);
            stdout.write_all(frame).await.unwrap();
            stdout.write_all(b"\n").await.unwrap();
            stdout.write_all(&vec![b'x'; frame.len() + 1]).await.unwrap();

            let failure = timeout(std::time::Duration::from_secs(5), pending)
                .await
                .unwrap_or_else(|_| panic!(
                    "Pi RPC did not fail the pending call after {} oversized frame bytes without LF",
                    frame.len() + 1
                ))
                .unwrap_err();
            let failure = failure.downcast_ref::<PiRpcTransportError>().unwrap();
            let message = "Pi RPC emitted an oversized JSON frame";
            assert_eq!(failure.to_string(), message);
            assert_eq!(*accepted.borrow(), ["within_limit"]);
            assert!(matches!(
                published.borrow().as_slice(),
                [AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(detail) }, .. }]
                    if detail.code == "PROVIDER_FAILURE" && detail.message.as_deref() == Some(message)
            ));
            assert!(client.exited().await.is_some());
            let retired = session.borrow().exit_promise.clone().unwrap();
            retired.await.unwrap();
            assert!(runtime.0.sessions.borrow().is_empty());
            assert_eq!(client.check_stdout().unwrap_err().to_string(), message);
        }))
        .await
        .expect("Pi RPC did not complete oversized stdout teardown");
}

#[derive(Default)]
struct PromptAdmission {
    signal: CancellationToken,
    started: Cell<bool>,
    on_start: Option<Rc<dyn Fn()>>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for PromptAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.started.set(true);
        if let Some(callback) = &self.on_start {
            callback();
        }
        Ok(())
    }
}

#[tokio::test]
async fn idle_stdout_overflow_rejects_dispatch_before_marking_the_run_started() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let process = session.borrow().process.clone().unwrap();
            let (observed, overflow) = oneshot::channel();
            let observed = RefCell::new(Some(observed));
            let client = PiRpcClient::new_with_stdout_cap(
                Some(Box::new(tokio::io::sink())),
                Some(Box::new(&b"xx"[..])),
                process.exit_receiver(),
                process.killed_flag(),
                PiRpcClientOptions {
                    on_event: Rc::new(|_| panic!("unexpected stdout event")),
                    on_malformed: Rc::new(|_| panic!("unexpected malformed frame")),
                    on_stdout_overflow: Rc::new(move |_| {
                        observed.take().unwrap().send(()).unwrap()
                    }),
                },
                1,
            );
            {
                let mut session = session.borrow_mut();
                session.state = SessionState::Idle;
                session.turn = None;
                session.client = Some(client);
            }
            timeout(std::time::Duration::from_secs(5), overflow)
                .await
                .expect("Pi RPC did not report overflow after two bytes with a one-byte cap")
                .unwrap();
            let admission = Rc::new(PromptAdmission::default());
            let request = PiExecutionRequest {
                chat_id: "chat-1".into(),
                project_path: "/synthetic".into(),
                model: "fake/model".into(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                operation: AgentRuntimeOperation {
                    run_id: "idle-overflow".into(),
                    publish: Rc::new(|_| panic!("unexpected runtime event")),
                },
                execution_admission: Some(admission.clone()),
                command: "hello".into(),
                images: vec![],
                env_overrides: None,
            };
            let prompt =
                prepare_pi_rpc_prompt(&request.command, request.permission_mode, &[]).unwrap();
            let result = runtime.dispatch_prompt(&session, &request, prompt).await;
            runtime.shutdown().await.unwrap();
            let error = result.err().expect("overflow must reject the prompt");
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
            assert_eq!(error.message, "Pi RPC emitted an oversized JSON frame");
            assert!(
                !admission.started.get(),
                "overflowed client marked the run started"
            );
        })
        .await;
}

fn steer_request(
    runtime: &PiRpcRuntime,
    session: &Session,
    prepare_delivery: PrepareDelivery,
) -> RuntimeSteerRequest {
    let id = session.borrow().id.clone();
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat-1".into(),
        project_path: "/synthetic".into(),
        agent_session_id: id.clone(),
        native_session: None,
        target: Some(runtime.capture_steer_target(&id).unwrap()),
        input: "guidance".into(),
        client_message_id: "input".into(),
        prepare_delivery,
    }
}

#[tokio::test]
async fn final_output_closes_steering_before_settlement_until_pi_continues() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let id = session.borrow().id.clone();
            let output = json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "stopReason": "stop",
                    "content": [{"type": "text", "text": "Synthetic request"}]
                }
            });
            runtime.route_event(&session, 0, &output).unwrap();
            assert!(runtime.capture_steer_target(&id).is_none());
            let custom = json!({
                "role": "custom", "customType": "synthetic", "content": "Extension notice",
                "display": true, "timestamp": 0
            });
            for kind in ["message_start", "message_end"] {
                let event = json!({"type": kind, "message": custom});
                runtime.route_event(&session, 0, &event).unwrap();
                assert!(runtime.capture_steer_target(&id).is_none());
            }
            runtime
                .route_event(&session, 0, &json!({"type": "turn_start"}))
                .unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            runtime.route_event(&session, 0, &output).unwrap();
            let start = json!({"type": "message_start", "message": {"role": "assistant"}});
            runtime.route_event(&session, 0, &start).unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            let mut tool = output.clone();
            let call = json!({
                "type": "toolCall", "name": "bash", "id": "call", "arguments": {}
            });
            tool["message"]["content"]
                .as_array_mut()
                .unwrap()
                .push(call);
            runtime.route_event(&session, 0, &tool).unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            let mut error = tool.clone();
            error["message"]["stopReason"] = json!("error");
            let mut aborted = tool.clone();
            aborted["message"]["stopReason"] = json!("aborted");
            let mut empty = output.clone();
            empty["message"]["content"] = json!([]);
            for boundary in [
                error,
                aborted,
                empty,
                json!({"type": "agent_end", "willRetry": false}),
            ] {
                runtime.route_event(&session, 0, &boundary).unwrap();
                assert!(runtime.capture_steer_target(&id).is_none());
                runtime
                    .route_event(&session, 0, &json!({"type": "turn_start"}))
                    .unwrap();
                assert!(runtime.capture_steer_target(&id).is_some());
            }

            runtime.route_event(&session, 0, &output).unwrap();
            let settled = json!({"type": "agent_settled"});
            runtime.route_event(&session, 0, &settled).unwrap();
            assert!(session.borrow().turn.is_none());
        })
        .await;
}

#[tokio::test]
async fn starts_steering_preparation_before_the_caller_can_continue() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let prepared = Rc::new(Cell::new(false));
            let (release, held) = oneshot::channel();
            let held = RefCell::new(Some(held));
            let steer = runtime.steer(steer_request(
                &runtime,
                &session,
                Rc::new({
                    let prepared = prepared.clone();
                    move || {
                        let prepared = prepared.clone();
                        let held = held.borrow_mut().take().unwrap();
                        async move {
                            prepared.set(true);
                            let _ = held.await;
                            Ok(())
                        }
                        .boxed_local()
                    }
                }),
            ));
            tokio::pin!(steer);

            assert!(futures::poll!(&mut steer).is_pending());
            assert!(
                prepared.get(),
                "preparation must start on the caller's poll"
            );

            release.send(()).unwrap();
            session.borrow().client.as_ref().unwrap().dispose("test");
            assert!(
                matches!(steer.await.unwrap(), AgentSteerResult::Failed { .. }),
                "a disposed client fails the steering"
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let turn = session.borrow().turn.clone().unwrap();
            let steer = runtime.steer(steer_request(
                &runtime,
                &session,
                Rc::new(move || {
                    let turn = turn.clone();
                    async move {
                        turn.borrow_mut().settlement = Settlement::Settled;
                        Ok(())
                    }
                    .boxed_local()
                }),
            ));
            tokio::pin!(steer);

            assert!(futures::poll!(&mut steer).is_pending());
            assert_eq!(
                session.borrow().delivery_reservations,
                1,
                "the steer continued in the caller's stack"
            );
            assert_eq!(
                steer.await.unwrap(),
                rejected_pi_steer(
                    Reason::TurnChanged,
                    "The active Pi turn settled before steering"
                )
            );
            assert_eq!(session.borrow().delivery_reservations, 0);
        })
        .await;
}

#[tokio::test]
async fn retires_an_already_exited_process_after_the_callers_stack() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let process = PiProcess::supervise(
                ProcessGroupChild::spawn({
                    let mut command = Command::new("sh");
                    command.args(["-c", "exit 0"]);
                    command
                })
                .await
                .unwrap(),
            );
            let mut exit = process.exit_receiver();
            assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));

            let id = "pi-finished-session";
            let session = Rc::new(RefCell::new(PiRpcSession {
                project: ".".into(),
                plan: false,
                mark: "test".into(),
                ready: true,
                revision: 0,
                mode: PermissionMode::Default,
                generation: 0,
                state: SessionState::Active,
                id: id.to_owned(),
                chat_id: "chat-1".to_owned(),
                native_path: None,
                model: "fake/model".to_owned(),
                thinking: None,
                process: Some(process),
                client: None,
                turn: None,
                native_run_open: false,
                conversation_observed: true,
                delivery_reservations: 0,
                pending_finish: false,
                start_time: 0,
                last_activity_at: 0,
                exit_promise: None,
            }));
            runtime
                .0
                .sessions
                .borrow_mut()
                .insert(id.to_owned(), session.clone());
            runtime.0.live.borrow_mut().push(session.clone());

            let retired = runtime.retire(&session, "test release", PiRetireOptions::default());
            assert_eq!(session.borrow().state, SessionState::Retiring);
            assert!(session.borrow().process.is_some());
            assert!(runtime.session(id).is_some());
            assert_eq!(runtime.0.live.borrow().len(), 1);

            retired.await.unwrap();
            assert!(session.borrow().process.is_none());
            assert!(runtime.session(id).is_none());
            assert!(runtime.0.live.borrow().is_empty());
        })
        .await;
}

mod owned_grandchild {
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};

    use super::*;

    use garcon_test_doubles::TestEnvironment;

    #[tokio::test]
    async fn shutdown_sweeps_a_term_ignoring_grandchild_of_the_rpc_process() {
        LocalSet::new()
            .run_until(async {
                let grandchild = OwnedGrandchild::default();
                let rpc = grandchild.directory().join("pi.ts");
                garcon_cases::fixtures::write_executable(
                    &rpc,
                    include_bytes!("../../tests/fixtures/rpc-pi.ts"),
                    0o700,
                )
                .unwrap();
                let launcher = grandchild.directory().join("pi");
                let script = grandchild.script(GrandchildTerm::Ignore, r#"exec "$0.ts" "$@""#);
                garcon_cases::fixtures::write_executable(
                    &launcher,
                    format!("#!/bin/sh\n{script}").as_bytes(),
                    0o700,
                )
                .unwrap();
                let host = conformance_host("pi", grandchild.directory()).unwrap();
                let config = Rc::new(create_pi_config(Rc::new(TestEnvironment::new([(
                    "GARCON_PI_BINARY",
                    launcher.to_str().unwrap().to_owned(),
                )]))));
                let models = Rc::new(PiModelCatalogService::new(config.clone()));
                let runtime = PiRpcRuntime::new(config, host.logger, models);
                let started = runtime
                    .start_session(PiStartRequest {
                        execution: PiExecutionRequest {
                            chat_id: "chat-1".into(),
                            project_path: grandchild.directory().to_str().unwrap().into(),
                            model: "github-copilot/gpt-5.4".into(),
                            permission_mode: PermissionMode::Default,
                            thinking_mode: ThinkingMode::None,
                            operation: AgentRuntimeOperation {
                                run_id: "owned-grandchild".into(),
                                publish: Rc::new(|_| {}),
                            },
                            execution_admission: None,
                            command: "hello".into(),
                            images: vec![],
                            env_overrides: None,
                        },
                        on_session_activated: None,
                    })
                    .await;
                started.unwrap();
                grandchild.assert_running().await;
                timeout(std::time::Duration::from_secs(10), runtime.shutdown())
                    .await
                    .unwrap()
                    .unwrap();
                grandchild.assert_gone().await;
            })
            .await;
    }
}

#[tokio::test]
async fn shutdown_rejects_prepared_rpc_session() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    let admission = runtime.0.pending_launches.token();
    let mut command = Command::new("sh");
    command
        .current_dir(root.path())
        .args(["-c", "echo started > marker"]);
    let prepared = ProcessGroupChild::prepare(command).await.unwrap();
    let mut shutdown = std::pin::pin!(runtime.shutdown());
    assert!(futures::poll!(&mut shutdown).is_pending());
    let result = runtime.activate_session_process("sh", prepared).await;
    assert!(
        matches!(result, Err(error) if error.to_string().contains("Pi runtime is shutting down"))
    );
    assert!(runtime.0.live.borrow().is_empty());
    drop(admission);
    shutdown.await.unwrap();
    assert!(!root.path().join("marker").exists());
}

#[tokio::test]
async fn permission_modes_resolve_pi_paths_and_protect_private_files() -> ExecutorResult<()> {
    use PermissionMode::{AcceptEdits, BypassPermissions, Default, ManualBypass, Plan};
    use policy::{Call, Decision};
    let home = tempfile::tempdir()?;
    let root = home.path();
    let project = root.join("project");
    for dir in [
        "project/agent",
        ".agents",
        "skill-one",
        "skill-two",
        "project/docs",
        "project/.pi",
    ] {
        std::fs::create_dir_all(root.join(dir))?;
    }
    for file in [
        "project/file",
        "project/notes",
        "project/my notes",
        "project/.pi/settings.json",
        "outside",
        "project/agent/auth.json",
        "skill-one/info",
        "skill-two/info",
    ] {
        std::fs::write(root.join(file), "test")?;
    }
    std::os::unix::fs::symlink(root.join("skill-one"), project.join("agent/skills"))?;
    std::os::unix::fs::symlink(root.join("skill-two"), root.join(".agents/skills"))?;
    for name in ["link", "@notes", "my\u{a0}notes"] {
        std::os::unix::fs::symlink(root.join("outside"), project.join(name))?;
    }
    std::os::unix::fs::symlink(project.join("docs"), project.join(".git"))?;
    let alias = root.join("project-link");
    std::os::unix::fs::symlink(&project, &alias)?;
    let protected = alias.join(".git/config").to_string_lossy().into_owned();
    let ordinary = alias.join("file").to_string_lossy().into_owned();
    let detached = root.join("docs-link");
    std::os::unix::fs::symlink(project.join("docs"), &detached)?;
    let detached = detached.join("note").to_string_lossy().into_owned();
    std::os::unix::fs::symlink(project.join(".pi"), project.join("alias"))?;
    std::os::unix::fs::symlink(root.join("missing"), project.join("dangling"))?;
    let config = create_pi_config(Rc::new(garcon_test_doubles::TestEnvironment::new(vec![
        ("HOME", root.to_str().ok_or("Invalid test path")?),
        ("PI_CODING_AGENT_DIR", "~/project/agent"),
    ])));
    let project = project.to_string_lossy().into_owned();
    let no_agent = create_pi_config(Rc::new(garcon_test_doubles::TestEnvironment::new(vec![(
        "HOME",
        root.to_str().ok_or("Invalid test path")?,
    )])));
    for mode in [Default, AcceptEdits, BypassPermissions, ManualBypass, Plan] {
        for (name, path, builtin, allowed) in [
            ("read", "@notes", true, false),
            ("read", "my\u{a0}notes", true, false),
            ("read", "@~/project/file", true, false),
            ("read", "~/project/file", true, true),
            ("read", "my notes", true, true),
            ("write", "@new", true, false),
            ("write", "my\u{2005}file", true, false),
            ("edit", "missing", true, false),
            ("read", "file", false, false),
            ("ls", ".", true, true),
            ("grep", ".", true, false),
            ("find", ".", true, false),
            ("find", "docs", true, true),
            ("grep", "docs", true, true),
            ("read", "../outside", true, false),
            ("read", "link", true, false),
            ("read", "missing", true, false),
            ("read", "agent/auth.json", true, false),
            ("read", "agent/skills/info", true, true),
            ("read", "~/.agents/skills/info", true, true),
            ("edit", "file", true, mode == AcceptEdits),
            ("write", ".pi/extensions/x.ts", true, false),
            ("write", ".git/hooks/pre-commit", true, false),
            ("write", "docs/.pi/settings.json", true, false),
            ("write", ".PI/x", true, false),
            ("write", "docs/.Git", true, false),
            ("write", "alias/x", true, false),
            ("write", protected.as_str(), true, false),
            ("write", ordinary.as_str(), true, mode == AcceptEdits),
            ("write", detached.as_str(), true, false),
            ("read", ".pi/settings.json", true, true),
            ("edit", ".pi/settings.json", true, false),
            ("write", ".pirate/note", true, mode == AcceptEdits),
            ("write", ".github/x", true, mode == AcceptEdits),
            ("write", "new/deep/note", true, mode == AcceptEdits),
            ("write", "dangling/note", true, false),
            ("write", "link", true, false),
            ("tool_search", "", true, true),
            ("bash", "", true, false),
            ("codemode", "", true, false),
        ] {
            let mut call = Call {
                cwd: project.clone(),
                call_id: "id".into(),
                parent_call_id: None,
                name: name.into(),
                builtin,
                cut: false,
                sensitive_cut: false,
                omitted: false,
                input: Some(json!({"path":path})),
            };
            if name == "read" && path == "~/project/file" {
                assert_eq!(
                    call.decide(mode, project.clone(), &no_agent).await,
                    Decision::Allow
                );
            }
            let result = call.decide(mode, project.clone(), &config).await;
            if allowed || mode.is_bypass() {
                assert_eq!(result, Decision::Allow, "{name} {path} {mode:?}");
            } else if mode == Plan {
                assert!(matches!(result, Decision::Deny(_)));
            } else {
                assert_eq!(result, Decision::Ask);
            }
            call.sensitive_cut = true;
            call.cut = true;
            if mode == Default {
                assert_eq!(
                    call.decide(mode, project.clone(), &config).await,
                    Decision::Ask
                );
            }
            call.omitted = true;
            call.input = None;
            assert_eq!(
                call.decide(mode, project.clone(), &config).await == Decision::Allow,
                mode.is_bypass()
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn parallel_dialogs_are_bounded_and_late_answers_are_inert() -> ExecutorResult<()> {
    LocalSet::new().run_until(check_parallel_dialogs()).await
}

async fn check_parallel_dialogs() -> ExecutorResult<()> {
    let root = tempfile::tempdir()?;
    for stop in [true, false] {
        let runtime = runtime(root.path());
        let session = steerable_session(&runtime).await;
        let turn = session.borrow().turn.clone().ok_or("Missing turn")?;
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        turn.borrow_mut().operation.publish = Rc::new(move |event| sink.borrow_mut().push(event));
        let mut event = json!({
            "type":"extension_ui_request","method":"confirm","title":"test","id":"bad","message":"{"
        });
        runtime.route_event(&session, 0, &event)?;
        assert!(turn.borrow().dialogs.is_empty());
        event["message"] = json!("x".repeat(1048577));
        runtime.route_event(&session, 0, &event)?;
        assert!(turn.borrow().dialogs.is_empty());
        let call = json!({
            "cwd":"/synthetic","callId":"call","name":"bash","builtin":true,
            "input":{"command":"true"},"cut":false,"sensitiveCut":false,"omitted":false
        });
        event["message"] = json!(call.to_string());
        for id in 0..=extension::MAX_DIALOGS {
            event["id"] = json!(id.to_string());
            runtime.route_event(&session, 0, &event)?;
        }
        tokio::task::yield_now().await;
        let decisions: Vec<_> = events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Permission { decision, .. } => decision.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(decisions.len(), extension::MAX_DIALOGS);
        let allow = garcon_contract::chat_command_contracts::PermissionDecisionPayload {
            allow: true,
            always_allow: None,
            response: None,
        };
        decisions[0].respond(allow.clone()).await?;
        assert!(decisions[0].respond(allow.clone()).await.is_err());
        assert_eq!(turn.borrow().dialogs.len(), extension::MAX_DIALOGS - 1);
        if stop {
            assert!(runtime.abort("pi-steer-session").await?);
        } else {
            runtime.handle_exit(&session, 0, 1);
        }
        assert!(decisions[1].respond(allow).await.is_err());
        assert!(turn.borrow().dialogs.is_empty());
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|event| matches!(
                    event,
                    AgentRuntimeEvent::Permission { decision: None, .. }
                ))
                .count(),
            extension::MAX_DIALOGS - 1
        );
        runtime.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn permission_response_uses_the_latest_mode() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let turn = session.borrow().turn.clone().ok_or("Missing turn")?;
            runtime.set_mode("pi-steer-session", PermissionMode::BypassPermissions);
            let call = json!({
                "cwd":"/synthetic","callId":"call", "name":"write", "builtin":true,
                "input":{"path":"note"}, "cut":false, "sensitiveCut":false, "omitted":false
            });
            let event = json!({
                "type":"extension_ui_request", "method":"confirm", "title":"test",
                "id":"dialog", "message":call.to_string()
            });
            runtime.route_event(&session, 0, &event)?;
            runtime.set_mode("pi-steer-session", PermissionMode::Default);
            tokio::task::yield_now().await;
            assert!(
                turn.borrow()
                    .dialogs
                    .get("dialog")
                    .is_some_and(Option::is_some)
            );
            runtime.shutdown().await
        })
        .await
}

#[tokio::test]
async fn changing_mode_during_start_wins_over_the_request() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            session.borrow_mut().turn = None;
            let settings = runtime.clone();
            let admission = Rc::new(PromptAdmission {
                on_start: Some(Rc::new(move || {
                    settings.set_mode("pi-steer-session", PermissionMode::Default)
                })),
                ..Default::default()
            });
            let request = PiExecutionRequest {
                chat_id: "chat-1".into(),
                project_path: ".".into(),
                model: "fake/model".into(),
                permission_mode: PermissionMode::BypassPermissions,
                thinking_mode: ThinkingMode::None,
                operation: AgentRuntimeOperation {
                    run_id: "mode".into(),
                    publish: Rc::new(|_| {}),
                },
                execution_admission: Some(admission.clone()),
                command: "hello".into(),
                images: vec![],
                env_overrides: None,
            };
            let prompt = prepare_pi_rpc_prompt(&request.command, request.permission_mode, &[])?;
            let dispatch = runtime.dispatch_prompt(&session, &request, prompt);
            tokio::pin!(dispatch);
            let _ = futures::poll!(&mut dispatch);
            assert!(admission.started.get());
            assert_eq!(session.borrow().mode, PermissionMode::Default);
            runtime.shutdown().await
        })
        .await
}

#[tokio::test]
async fn repeated_extension_status_preserves_the_revision() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            for (status, revision) in [("ready", 0), ("closed", 1), ("closed", 1), ("ready", 2)] {
                runtime.extension_event(
                    &session,
                    &json!({"method":"setStatus","statusKey":"test","statusText":status}),
                )?;
                assert_eq!(session.borrow().revision, revision);
            }
            runtime.shutdown().await
        })
        .await
}

fn dialog_client(
    session: &Session,
    writer: tokio::io::DuplexStream,
) -> ExecutorResult<PiRpcClient> {
    let process = session
        .borrow()
        .process
        .clone()
        .ok_or("Missing Pi process")?;
    let client = PiRpcClient::new(
        Some(Box::new(writer)),
        None,
        process.exit_receiver(),
        process.killed_flag(),
        PiRpcClientOptions {
            on_event: Rc::new(|_| {}),
            on_malformed: Rc::new(|_| {}),
            on_stdout_overflow: Rc::new(|_| {}),
        },
    );
    session.borrow_mut().client = Some(client.clone());
    Ok(client)
}

fn shell_dialog(id: usize) -> Value {
    let call = json!({
        "cwd":"/synthetic","callId":format!("call-{id}"),"name":"bash","builtin":true,
        "input":{"command":"true"},"cut":true,"sensitiveCut":true,"omitted":false,"parentCallId":"parent"
    });
    json!({"method":"confirm","id":id.to_string(),"title":"test","message":call.to_string()})
}

#[tokio::test]
async fn bypass_never_consumes_approval_slots() -> ExecutorResult<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir()?;
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let (writer, reader) = tokio::io::duplex(8192);
            let _process_input = session.borrow().client.clone();
            let client = dialog_client(&session, writer)?;
            runtime.set_mode("pi-steer-session", PermissionMode::BypassPermissions);
            for id in 0..40 {
                runtime.extension_event(&session, &shell_dialog(id))?;
            }
            let mut lines = BufReader::new(reader).lines();
            for _ in 0..40 {
                let line = timeout(std::time::Duration::from_secs(3), lines.next_line())
                    .await??
                    .ok_or("No response")?;
                let reply: Value = garcon_js::json::from_str(&line)?;
                assert_eq!(reply["confirmed"], true);
            }
            client.dispose("closed");
            assert!(client.answer_dialog("late", true).is_err());
            runtime.shutdown().await
        })
        .await
}

#[tokio::test]
async fn failed_dialog_write_ends_the_process_and_rejects_the_decision() -> ExecutorResult<()> {
    LocalSet::new().run_until(check_failed_dialog_write()).await
}

async fn check_failed_dialog_write() -> ExecutorResult<()> {
    let root = tempfile::tempdir()?;
    let runtime = runtime(root.path());
    let session = steerable_session(&runtime).await;
    let turn = session.borrow().turn.clone().ok_or("Missing turn")?;
    let (writer, reader) = tokio::io::duplex(512);
    let _process_input = session.borrow().client.clone();
    let client = dialog_client(&session, writer)?;
    drop(reader);
    let response = open_dialog(&runtime, &session, &turn).await?;
    assert!(response.respond(allow_once()).await.is_err());
    assert_eq!(turn.borrow().completion, Completion::Failed);
    assert!(
        timeout(std::time::Duration::from_secs(5), client.exited())
            .await?
            .is_some()
    );
    assert!(client.answer_dialog("late", true).is_err());
    runtime.shutdown().await
}

async fn open_dialog(
    runtime: &PiRpcRuntime,
    session: &Session,
    turn: &Turn,
) -> ExecutorResult<
    Rc<dyn garcon_agents_common::execution::runtime_events::RuntimePermissionResponse>,
> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    turn.borrow_mut().operation.publish = Rc::new(move |event| sink.borrow_mut().push(event));
    runtime.extension_event(session, &shell_dialog(1))?;
    tokio::task::yield_now().await;
    let event = events.borrow_mut().pop().ok_or("Missing approval")?;
    let AgentRuntimeEvent::Permission {
        decision: Some(response),
        lifecycle:
            garcon_interface::producer::AgentProviderPermissionLifecycle::Requested(
                garcon_interface::producer::AgentRequestedPermission::Requested {
                    reason: Some(reason),
                    ..
                },
            ),
        ..
    } = event
    else {
        return Err("Missing approval details".into());
    };
    assert!(reason.contains("parent") && reason.contains("truncated"));
    Ok(response)
}

fn allow_once() -> garcon_contract::chat_command_contracts::PermissionDecisionPayload {
    garcon_contract::chat_command_contracts::PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    }
}

#[tokio::test(start_paused = true)]
async fn a_full_pipe_times_out_a_queued_dialog_and_discards_pending_writes() -> ExecutorResult<()> {
    LocalSet::new().run_until(check_stalled_dialog()).await
}

async fn check_stalled_dialog() -> ExecutorResult<()> {
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    let root = tempfile::tempdir()?;
    let runtime = runtime(root.path());
    let session = steerable_session(&runtime).await;
    let turn = session.borrow().turn.clone().ok_or("Missing turn")?;
    let (writer, mut reader) = tokio::io::duplex(1);
    let _process_input = session.borrow().client.clone();
    let client = dialog_client(&session, writer)?;
    let blocked = client.answer_dialog("blocked", false)?;
    let response = open_dialog(&runtime, &session, &turn).await?;
    let decision = response.respond(allow_once());
    tokio::pin!(decision);
    assert!(futures::poll!(&mut decision).is_pending());
    let queued = client.answer_dialog("queued", false)?;
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(futures::poll!(&mut decision).is_pending());
    let result = timeout(Duration::from_secs(2), decision).await?;
    assert!(result.is_err_and(|error| error.to_string().contains("timed out")));
    assert_eq!(turn.borrow().completion, Completion::Failed);
    assert!(timeout(Duration::from_secs(1), blocked).await?.is_err());
    assert!(timeout(Duration::from_secs(1), queued).await?.is_err());
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    assert_eq!(bytes, b"{");
    tokio::time::resume();
    assert!(
        timeout(Duration::from_secs(5), client.exited())
            .await?
            .is_some()
    );
    runtime.shutdown().await
}
