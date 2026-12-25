use std::{panic::AssertUnwindSafe, path::PathBuf};

use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};
use garcon_agents_common::lifecycle::process_exit_fence::PreviousProcessNotExited;
use garcon_base::event_loop::spawn_started;
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_test_doubles::RecordingLogger;
use tokio::{
    net::{UnixListener, UnixStream},
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::{ProcessGroupChild as AppServerChild, *};
use crate::{
    app_server::{
        native_path_discovery_refresh::NativePathDiscoveryRefreshLimiter,
        operation_routes::codex_operation,
        request_builders::{ThreadActivationSettings, ThreadForkSource},
        runtime::{
            managed::{CodexAppServerRuntime, CodexAppServerRuntimeOptions},
            utility::CodexAppServerUtility,
        },
    },
    runtime_types::{
        CodexExecutionRequest, CodexProviderConfig, CodexResumeRequest, CodexStartRequest,
    },
    slash_command_discovery::CodexSkillDiscovery,
};

const LIMIT: Duration = Duration::from_secs(10);
const WRAPPER: &str = "#!/bin/sh\nexec bun \"$SYNTHETIC_GROUP_FIXTURE\" \"$@\"\n";
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/oracles/app-server-process-group.ts"
);

struct Fixture {
    dir: tempfile::TempDir,
    binary: PathBuf,
    listener: UnixListener,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("codex");
        garcon_cases::fixtures::write_executable(&binary, WRAPPER, 0o755).unwrap();
        let listener = UnixListener::bind(dir.path().join("peer.sock")).unwrap();
        Self {
            dir,
            binary,
            listener,
        }
    }

    fn env(&self, mode: &str) -> IndexMap<String, String> {
        [
            ("SYNTHETIC_GROUP_FIXTURE".into(), FIXTURE.into()),
            (
                "SYNTHETIC_GROUP_SOCKET".into(),
                self.listener
                    .local_addr()
                    .unwrap()
                    .as_pathname()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
            ),
            ("SYNTHETIC_EXIT_MODE".into(), mode.into()),
            (
                "SYNTHETIC_NATIVE_PATH".into(),
                self.dir
                    .path()
                    .join("native.jsonl")
                    .to_str()
                    .unwrap()
                    .into(),
            ),
        ]
        .into_iter()
        .collect()
    }

    fn options(&self, mode: &str) -> CodexAppServerClientOptions {
        let command = self.binary.to_str().unwrap().to_owned();
        let mut options = CodexAppServerClientOptions::new(Rc::new(move |_| {
            let command = command.clone();
            async move {
                Ok(ResolvedCodexCli {
                    command,
                    source: CodexCommandSource::Env,
                })
            }
            .boxed_local()
        }));
        options.env = self.env(mode);
        if mode == "term" {
            options.shutdown_grace = Duration::ZERO;
        }
        options
    }

    fn client(&self, mode: &str) -> CodexAppServerClient {
        CodexAppServerClient::new(self.options(mode))
    }

    async fn peer(&self, tag: u8) -> UnixStream {
        let (mut stream, _) = self.listener.accept().await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), tag);
        stream
    }

    async fn spawn(&self, client: &CodexAppServerClient) -> Rc<CodexAppServerProcess> {
        client
            .spawn(self.binary.to_str().unwrap(), &[])
            .await
            .unwrap();
        client.0.state.borrow().process.clone().unwrap()
    }

    fn request(&self, publish: impl Fn(AgentRuntimeEvent) + 'static) -> CodexStartRequest {
        CodexStartRequest {
            execution: CodexExecutionRequest {
                activation: ThreadActivationSettings {
                    model: "synthetic-model".into(),
                    project_path: self.dir.path().to_str().unwrap().into(),
                    permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
                    speed: None,
                    codex_config: None,
                },
                thinking_mode: None,
                endpoint: None,
                client_message_id: None,
                admission: None,
                command: "synthetic input".into(),
                images: Vec::new(),
                env_overrides: None,
                operation: codex_operation("chat", "run", Rc::new(publish)),
            },
            on_session_activated: None,
        }
    }
}

async fn assert_disconnected(mut stream: UnixStream) {
    let mut byte = [0];
    assert_eq!(
        stream.read(&mut byte).await.unwrap(),
        0,
        "member must release its socket"
    );
}

async fn assert_responsive(stream: &mut UnixStream) {
    stream.write_u8(b'!').await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), b'!');
}

async fn shutdown_group(mode: &str, code: i32) {
    let fixture = Fixture::new();
    let client = fixture.client(mode);
    let process = fixture.spawn(&client).await;
    let member = fixture.peer(b'G').await;
    let detached = if mode == "eof" {
        Some(fixture.peer(b'D').await)
    } else {
        None
    };

    client.shutdown().await.unwrap();
    assert_eq!(*process.exited.borrow(), Some(code));
    assert_disconnected(member).await;
    if let Some(mut detached) = detached {
        assert_responsive(&mut detached).await;
        detached.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn eof_exit_sweeps_the_group_but_not_a_detached_helper() {
    LocalSet::new()
        .run_until(timeout(LIMIT, shutdown_group("eof", 7)))
        .await
        .unwrap();
}

#[tokio::test]
async fn term_exit_sweeps_the_group_without_killing_the_leader_early() {
    LocalSet::new()
        .run_until(timeout(LIMIT, shutdown_group("term", 8)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_reap_is_lost_exit_observation_while_a_real_exit_keeps_its_code() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            for injected in [false, true] {
                let fixture = Fixture::new();
                let client = fixture.client(if injected { "term" } else { "" });
                let exits = Rc::new(RefCell::new(Vec::new()));
                let _exits = client.on_event(Rc::new({
                    let exits = exits.clone();
                    move |event| {
                        if let CodexAppServerEvent::Exit(exit) = event {
                            exits.borrow_mut().push(*exit);
                        }
                        Ok(())
                    }
                }));
                let reap =
                    injected.then(|| test_fault::hold(REAP_SITE, fixture.binary.as_os_str()));
                let process = fixture.spawn(&client).await;
                let mut member = fixture.peer(b'G').await;
                if let Some(mut reap) = reap {
                    reap.entered().await;
                    assert_responsive(&mut member).await;
                    reap.release_failing();
                }
                let shutdown = client.shutdown().await;
                assert_disconnected(member).await;
                if injected {
                    assert_eq!(shutdown.unwrap_err().to_string(), EXIT_OBSERVATION_LOST);
                    assert_eq!(*process.exited.borrow(), None);
                    assert_eq!(*exits.borrow(), [CodexAppServerExit::ObservationLost]);
                    assert_eq!(
                        process
                            .signal(TerminationSignal::Sigkill)
                            .unwrap_err()
                            .to_string(),
                        EXIT_OBSERVATION_LOST
                    );
                    assert_eq!(
                        client.shutdown().await.unwrap_err().to_string(),
                        EXIT_OBSERVATION_LOST
                    );
                } else {
                    shutdown.unwrap();
                    assert_eq!(*process.exited.borrow(), Some(7));
                    assert_eq!(*exits.borrow(), [CodexAppServerExit::Exited(7)]);
                }
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_reap_failure_after_initialize_reply_refuses_start_and_all_writes() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let client = fixture.client("term");
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            let mut starting = std::pin::pin!(client.start());
            assert!(futures::poll!(&mut starting).is_pending());
            reap.entered().await;
            let mut member = fixture.peer(b'G').await;
            assert_responsive(&mut member).await;
            let process = client.0.state.borrow().process.clone().unwrap();
            client
                .handle_line(r#"{"id":1,"result":{"userAgent":"codex/0.179.0"}}"#)
                .unwrap();
            let (prepared, preparing) = oneshot::channel();
            let mut steering = std::pin::pin!(client.send_strict_request(
                "turn/steer",
                &Value::Null,
                CodexSteerRequestOptions {
                    prepare_delivery: async move { Ok(preparing.await?) }.boxed_local(),
                    acknowledgement_timeout: None,
                },
            ));
            assert!(futures::poll!(&mut steering).is_pending());
            reap.release_failing();
            assert_disconnected(member).await;
            assert_eq!(
                starting.await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
            prepared.send(()).unwrap();
            let error = steering.await.unwrap_err();
            let steer = error.downcast_ref::<CodexAppServerDeliveryError>().unwrap();
            assert_eq!(steer.outcome, CodexDeliveryOutcome::NotSent);
            assert_eq!(steer.source().unwrap().to_string(), EXIT_OBSERVATION_LOST);
            {
                let state = client.0.state.borrow();
                assert!(state.process.is_some());
                assert!(!state.initialized);
                assert!(state.ready.is_none());
            }
            process.stdin.closed().await;
            for rejected in [
                client.notify("initialized", None::<&Value>),
                client.respond(&JsonRpcId::String("request".into()), &Value::Null),
            ] {
                assert_eq!(rejected.unwrap_err().to_string(), EXIT_OBSERVATION_LOST);
            }
            assert_eq!(
                client.connect().await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
            assert_eq!(
                client.shutdown().await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn managed_reap_loss_fails_the_run_and_remains_owned_for_shutdown() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            tokio::fs::write(fixture.dir.path().join("native.jsonl"), b"{}\n")
                .await
                .unwrap();
            let clients = RefCell::new(std::collections::VecDeque::from([
                fixture.client("active"),
                fixture.client("active"),
                fixture.client("other"),
            ]));
            let created = Rc::new(Cell::new(0));
            let logger = Rc::new(RecordingLogger::default());
            let mut options = CodexAppServerRuntimeOptions::new(
                Rc::new({
                    let created = created.clone();
                    move |_: Option<IndexMap<String, String>>,
                          _: Option<&CodexProviderConfig>,
                          _| {
                        created.set(created.get() + 1);
                        clients
                            .borrow_mut()
                            .pop_front()
                            .ok_or_else(|| message("unexpected app-server creation"))
                    }
                }),
                Rc::new(String::new),
            );
            options.logger = logger.clone();
            let runtime = CodexAppServerRuntime::new(options);
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            let (activated, activation) = oneshot::channel();
            let activated = Cell::new(Some(activated));
            let failed = Rc::new(RefCell::new(Vec::new()));
            let (reentered, reentry) = oneshot::channel();
            let reentered = Cell::new(Some(reentered));
            let mut request = fixture.request({
                let failed = failed.clone();
                let runtime = runtime.clone();
                let created = created.clone();
                let project_path = fixture.dir.path().to_str().unwrap().to_owned();
                move |event| {
                    if let AgentRuntimeEvent::RunEnded { outcome, .. } = event {
                        failed.borrow_mut().push(outcome);
                        let Some(reentered) = reentered.take() else {
                            return;
                        };
                        let runtime = runtime.clone();
                        let source = ThreadForkSource {
                            permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
                            agent_session_id: "synthetic-thread".into(),
                            native_path: None,
                            model: None,
                            speed: None,
                            project_path: project_path.clone(),
                            codex_config: None,
                            last_turn_id: None,
                            model_provider: None,
                        };
                        let attempt = spawn_started(async move {
                            runtime
                                .fork_session(source, None, None, Default::default())
                                .await
                        });
                        let _ = reentered.send((created.get(), attempt));
                    }
                }
            });
            request.on_session_activated = Some(Rc::new(move |session| {
                let _ = activated.take().unwrap().send(session);
                Ok(())
            }));
            let start = tokio::task::spawn_local({
                let runtime = runtime.clone();
                async move { runtime.start_session(request).await }
            });
            reap.entered().await;
            let mut member = fixture.peer(b'G').await;
            let session = activation.await.unwrap();
            assert!(runtime.is_running(&session.agent_session_id));
            assert_responsive(&mut member).await;
            reap.release_failing();
            assert_disconnected(member).await;
            assert!(start.await.unwrap().is_err());
            assert!(!runtime.is_running(&session.agent_session_id));
            assert!(matches!(
                failed.borrow().as_slice(),
                [ProviderRunOutcome::Failed { .. }]
            ));
            let (created_during_publish, reentered_fork) = reentry.await.unwrap();
            assert_eq!(created_during_publish, 1);
            assert!(
                reentered_fork
                    .await
                    .unwrap()
                    .unwrap_err()
                    .is::<PreviousProcessNotExited>()
            );
            assert!(
                runtime
                    .run_turn(CodexResumeRequest {
                        execution: fixture.request(|_| {}).execution,
                        agent_session_id: session.agent_session_id.clone(),
                        native_path: None,
                    })
                    .await
                    .unwrap_err()
                    .is::<PreviousProcessNotExited>()
            );
            assert_eq!(created.get(), 1);
            let collision_activated = Rc::new(Cell::new(false));
            let mut collision = fixture.request(|_| {});
            collision.on_session_activated = Some(Rc::new({
                let collision_activated = collision_activated.clone();
                move |_| {
                    collision_activated.set(true);
                    Ok(())
                }
            }));
            assert!(
                runtime
                    .start_session(collision)
                    .await
                    .unwrap_err()
                    .is::<PreviousProcessNotExited>()
            );
            assert!(!collision_activated.get());
            assert_eq!(created.get(), 2);
            let unrelated = runtime
                .start_session(fixture.request(|_| {}))
                .await
                .unwrap();
            assert_eq!(unrelated.agent_session_id, "unrelated-thread");
            assert_eq!(created.get(), 3);
            for expected in 1..=2 {
                assert_eq!(
                    runtime.shutdown().await.unwrap_err().keys(),
                    [session.agent_session_id.as_str()]
                );
                assert_eq!(shutdown_loss_count(&logger), expected);
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn utility_reap_loss_refuses_next_demand_and_remains_owned_for_shutdown() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let created = Rc::new(Cell::new(0));
            let logger = Rc::new(RecordingLogger::default());
            let utility = CodexAppServerUtility::new(
                Rc::new({
                    let client = fixture.client("active");
                    let created = created.clone();
                    move || {
                        created.set(created.get() + 1);
                        Ok(client.clone())
                    }
                }),
                logger.clone(),
                NativePathDiscoveryRefreshLimiter::default(),
            );
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            utility.get_thread_list_cache(false).await.unwrap();
            reap.entered().await;
            let mut member = fixture.peer(b'G').await;
            assert_responsive(&mut member).await;
            reap.release_failing();
            assert_disconnected(member).await;
            for cached in [false, true] {
                assert_eq!(
                    utility
                        .get_thread_list_cache(cached)
                        .await
                        .unwrap_err()
                        .to_string(),
                    EXIT_OBSERVATION_LOST
                );
            }
            assert_eq!(created.get(), 1);
            for expected in 1..=2 {
                assert_eq!(
                    utility.shutdown().await.unwrap_err().keys(),
                    ["app-server utility"]
                );
                assert_eq!(shutdown_loss_count(&logger), expected);
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn closing_thread_waits_for_confirmation_and_cancels_waiting_resume() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            tokio::fs::write(fixture.dir.path().join("native.jsonl"), b"{}\n")
                .await
                .unwrap();
            let mut options = fixture.options("other");
            options.shutdown_grace = Duration::from_secs(30);
            let client = CodexAppServerClient::new(options);
            let created = Rc::new(Cell::new(0));
            let factory = {
                let client = client.clone();
                let created = created.clone();
                move |_: Option<IndexMap<String, String>>, _: Option<&CodexProviderConfig>, _| {
                    created.set(created.get() + 1);
                    if created.get() == 1 {
                        Ok(client.clone())
                    } else {
                        Err(message("new app-server allowed"))
                    }
                }
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                Rc::new(factory),
                Rc::new(String::new),
            ));
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            let started = runtime
                .start_session(fixture.request(|_| {}))
                .await
                .unwrap();
            reap.entered().await;
            let mut member = fixture.peer(b'G').await;
            let mut releasing =
                std::pin::pin!(runtime.release_session("chat", Some(&started.agent_session_id)));
            assert!(futures::poll!(&mut releasing).is_pending());
            assert!(client.has_unconfirmed_exit());
            assert_responsive(&mut member).await;
            let source = || ThreadForkSource {
                permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
                agent_session_id: started.agent_session_id.clone(),
                native_path: started.native_path.clone(),
                model: None,
                speed: None,
                project_path: fixture.dir.path().to_str().unwrap().into(),
                codex_config: None,
                last_turn_id: None,
                model_provider: None,
            };
            let mut fork =
                std::pin::pin!(runtime.fork_session(source(), None, None, Default::default()));
            assert!(futures::poll!(&mut fork).is_pending());
            assert_eq!(created.get(), 1);

            let admission = Rc::new(WaitingAdmission::default());
            let published = Rc::new(Cell::new(false));
            let mut execution = fixture
                .request({
                    let published = published.clone();
                    move |_| published.set(true)
                })
                .execution;
            execution.admission = Some(admission.clone());
            let mut resume = std::pin::pin!(runtime.run_turn(CodexResumeRequest {
                execution,
                agent_session_id: started.agent_session_id.clone(),
                native_path: started.native_path.clone(),
            }));
            assert!(futures::poll!(&mut resume).is_pending());
            admission.cancel.cancel();
            assert_eq!(
                resume.await.unwrap_err().to_string(),
                "cancelled while waiting for Codex close"
            );
            assert!(!admission.started.get());
            assert!(!published.get());
            assert_eq!(created.get(), 1);
            assert!(client.has_unconfirmed_exit());
            assert!(futures::poll!(&mut releasing).is_pending());

            reap.release();
            releasing.await;
            assert_disconnected(member).await;
            assert_eq!(
                fork.await.unwrap_err().to_string(),
                "new app-server allowed"
            );
            assert_eq!(created.get(), 2);
            runtime.shutdown().await.unwrap();
        }))
        .await
        .unwrap();
}

#[derive(Default)]
struct WaitingAdmission {
    cancel: CancellationToken,
    started: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for WaitingAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.cancel
    }

    fn abort_reason(&self) -> Option<String> {
        self.cancel
            .is_cancelled()
            .then(|| "cancelled while waiting for Codex close".into())
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.started.set(true);
        Ok(())
    }
}

#[tokio::test]
async fn shutdown_gives_up_but_a_later_confirmed_exit_releases_custody() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let first = Fixture::new();
            let second = Fixture::new();
            let suspend_reap = async |fixture: &Fixture| {
                let mut options = fixture.options("term");
                options.shutdown_terminate = Duration::ZERO;
                options.shutdown_kill = Duration::ZERO;
                let client = CodexAppServerClient::new(options);
                let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
                let process = fixture.spawn(&client).await;
                reap.entered().await;
                let member = fixture.peer(b'G').await;
                (client, process, reap, member)
            };
            let (a, process_a, reap_a, member_a) = suspend_reap(&first).await;
            let (b, process_b, reap_b, member_b) = suspend_reap(&second).await;
            let failure = "Codex app-server did not exit after SIGKILL";
            for client in [&a, &b] {
                assert_eq!(client.shutdown().await.unwrap_err().to_string(), failure);
                assert!(client.closing_process().is_err());
            }
            {
                let _no_new_shutdown = test_fault::arm_once(SHUTDOWN_SITE);
                assert_eq!(a.shutdown().await.unwrap_err().to_string(), failure);
                assert_eq!(b.shutdown().await.unwrap_err().to_string(), failure);
            }
            reap_a.release();
            assert!(
                process_a
                    .exited
                    .clone()
                    .wait_for(Option::is_some)
                    .await
                    .unwrap()
                    .is_some()
            );
            assert!(!a.has_unconfirmed_exit());
            a.shutdown().await.unwrap();
            assert_disconnected(member_a).await;
            assert!(b.has_unconfirmed_exit());
            {
                let _no_new_shutdown = test_fault::arm_once(SHUTDOWN_SITE);
                assert_eq!(b.shutdown().await.unwrap_err().to_string(), failure);
            }
            reap_b.release();
            assert!(
                process_b
                    .exited
                    .clone()
                    .wait_for(Option::is_some)
                    .await
                    .unwrap()
                    .is_some()
            );
            b.shutdown().await.unwrap();
            assert_disconnected(member_b).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn incompatible_startup_and_explicit_shutdown_join_the_same_reap() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let mut options = fixture.options("incompatible");
            options.shutdown_grace = Duration::from_secs(30);
            let client = CodexAppServerClient::new(options);
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            let mut connecting = std::pin::pin!(client.connect());
            assert!(futures::poll!(&mut connecting).is_pending());
            reap.entered().await;
            let member = fixture.peer(b'G').await;
            while !client.has_unconfirmed_exit() {
                tokio::task::yield_now().await;
            }
            assert!(futures::poll!(&mut connecting).is_pending());
            let mut stopping = std::pin::pin!(client.shutdown());
            assert!(futures::poll!(&mut stopping).is_pending());
            reap.release_failing();
            assert_eq!(
                stopping.await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
            assert_eq!(
                connecting.await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
            assert_disconnected(member).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn closing_skill_discovery_joins_a_probe_already_shutting_down() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let mut options = fixture.options("active");
            options.shutdown_grace = Duration::from_secs(30);
            let client = CodexAppServerClient::new(options);
            let discovery = CodexSkillDiscovery::new(
                Rc::new({
                    let client = client.clone();
                    move || Ok(client.clone())
                }),
                Rc::new(RecordingLogger::default()),
            );
            let mut reap = test_fault::hold(REAP_SITE, fixture.binary.as_os_str());
            let mut commands = std::pin::pin!(discovery.commands("/synthetic"));
            assert!(futures::poll!(&mut commands).is_pending());
            reap.entered().await;
            let member = fixture.peer(b'G').await;
            while !client.has_unconfirmed_exit() {
                tokio::task::yield_now().await;
            }
            let mut stopping = std::pin::pin!(discovery.shutdown());
            assert!(futures::poll!(&mut stopping).is_pending());
            assert!(discovery.commands("/other").await.is_err());
            reap.release_failing();
            assert_eq!(
                stopping.await.unwrap_err().keys(),
                ["app-server skills probe"]
            );
            assert_eq!(
                commands.await.unwrap_err().to_string(),
                EXIT_OBSERVATION_LOST
            );
            assert_disconnected(member).await;
        }))
        .await
        .unwrap();
}

fn shutdown_loss_count(logger: &RecordingLogger) -> usize {
    logger
        .warnings()
        .into_iter()
        .filter(|(message, fields)| {
            message == "Codex app-server shutdown failed"
                && fields["error"] == EXIT_OBSERVATION_LOST
        })
        .count()
}

#[tokio::test]
async fn spontaneous_startup_failure_sweeps_the_group() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let client = fixture.client("failed");
            let (error, member) = tokio::join!(client.connect(), fixture.peer(b'G'));
            assert_eq!(
                error.unwrap_err().to_string(),
                "Codex app-server exited with code 9"
            );
            assert_disconnected(member).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn rejected_native_start_publishes_failure_before_waiting_for_shutdown() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let client = fixture.client("rejected");
            let factory = {
                let client = client.clone();
                Rc::new(move |_, _: Option<&CodexProviderConfig>, _| Ok(client.clone()))
            };
            let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
                factory,
                Rc::new(String::new),
            ));
            let process_at_failure = Rc::new(RefCell::new(None));
            let operation = codex_operation(
                "chat",
                "run",
                Rc::new({
                    let client = client.clone();
                    let process_at_failure = process_at_failure.clone();
                    move |event| {
                        if matches!(
                            event,
                            AgentRuntimeEvent::RunEnded {
                                outcome: ProviderRunOutcome::Failed { .. },
                                ..
                            }
                        ) {
                            process_at_failure.replace(client.0.state.borrow().process.clone());
                        }
                    }
                }),
            );
            let mut request = fixture.request(|_| {});
            request.execution.operation = operation;
            let (error, member) = tokio::join!(runtime.start_session(request), fixture.peer(b'G'));
            assert!(
                error
                    .unwrap_err()
                    .to_string()
                    .contains("invalid synthetic configuration")
            );
            let process = process_at_failure
                .take()
                .expect("failure must be published before shutting down the provider");
            assert_eq!(*process.exited.borrow(), Some(7));
            assert_disconnected(member).await;
            runtime.shutdown().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn unwinding_the_child_owner_signals_its_group() {
    timeout(LIMIT, async {
        let fixture = Fixture::new();
        let mut command = Command::new(&fixture.binary);
        command.envs(fixture.env("term")).stdin(Stdio::piped());
        let child = AppServerChild::spawn(command).await.unwrap();
        let member = fixture.peer(b'G').await;
        let panic = std::panic::catch_unwind(AssertUnwindSafe(move || {
            let _child = child;
            panic!("synthetic child-owner unwind");
        }));
        assert!(panic.is_err());
        assert_disconnected(member).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
#[expect(
    clippy::await_holding_refcell_ref,
    reason = "The held borrow plants an unwind in watch_exit."
)]
async fn a_panicking_exit_watch_still_publishes_the_exit() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new();
            let client = fixture.client("eof");
            let process = fixture.spawn(&client).await;
            let member = fixture.peer(b'G').await;
            let _detached = fixture.peer(b'D').await;
            let mut exited = process.exited.clone();
            let held = client.0.state.borrow();
            process.stdin.send(WriterMessage::Close).unwrap();
            assert_eq!(*exited.wait_for(Option::is_some).await.unwrap(), Some(7));
            drop(held);
            assert!(
                client.0.state.borrow().process.is_some(),
                "the planted panic must prevent clearing the process"
            );
            assert_disconnected(member).await;
            client.shutdown().await.unwrap();

            let replacement = Fixture::new();
            let replacement_client = replacement.client("term");
            let new_process = replacement.spawn(&replacement_client).await;
            let mut probe = replacement.peer(b'G').await;
            let stale = CodexAppServerProcess {
                pid: new_process.pid,
                stdin: process.stdin.clone(),
                exited: process.exited.clone(),
            };
            stale.signal(TerminationSignal::Sigkill).unwrap();
            assert_responsive(&mut probe).await;
            replacement_client.shutdown().await.unwrap();
            assert_disconnected(probe).await;
        }))
        .await
        .unwrap();
}
