use std::{panic::AssertUnwindSafe, path::PathBuf};

use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};
use tokio::{
    net::{UnixListener, UnixStream},
    task::LocalSet,
    time::timeout,
};

use super::{ProcessGroupChild as AppServerChild, *};
use crate::{
    app_server::{
        operation_routes::codex_operation,
        request_builders::ThreadActivationSettings,
        runtime::managed::{CodexAppServerRuntime, CodexAppServerRuntimeOptions},
    },
    runtime_types::{CodexExecutionRequest, CodexStartRequest},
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
        ]
        .into_iter()
        .collect()
    }

    fn client(&self, mode: &str) -> CodexAppServerClient {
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
        CodexAppServerClient::new(options)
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
                Rc::new(
                    move |_, _: Option<&crate::runtime_types::CodexProviderConfig>| {
                        Ok(client.clone())
                    },
                )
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
            let request = CodexStartRequest {
                execution: CodexExecutionRequest {
                    activation: ThreadActivationSettings {
                        model: "synthetic-model".into(),
                        project_path: fixture.dir.path().to_str().unwrap().into(),
                        permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
                        speed: None,
                        codex_config: None,
                    },
                    thinking_mode: None,
                    model_endpoint_id: None,
                    client_message_id: None,
                    admission: None,
                    command: "synthetic input".into(),
                    images: Vec::new(),
                    env_overrides: None,
                    operation,
                },
                on_session_activated: None,
            };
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
            runtime.shutdown().await;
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
        let child = AppServerChild::spawn(&mut command).unwrap();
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

            // Simulates reuse with a second fixture-owned group, never a live system PID.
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
