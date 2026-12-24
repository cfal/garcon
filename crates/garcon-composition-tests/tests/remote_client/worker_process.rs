use std::{
    cell::RefCell,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::Path,
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use garcon_base::log::create_logger;
use garcon_cli::client::discovery::{RuntimeDiscoveryOptions, discover_runtime};
use garcon_contract::{
    cli_runtime_paths::RuntimeSelection, executor_connection_url::parse_connection_url,
};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability};
use garcon_js::json::{Opaque, parse};
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::{
    link_handshake::LinkRole,
    rpc::{ExecutorRpc, RpcCallOptions},
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::{Notify, oneshot},
    task::LocalSet,
    time::timeout,
};
use url::Url;

mod provider_conformance;

const FIRST: &str = "22222222-2222-4222-8222-222222222222";
const SECOND: &str = "33333333-3333-4333-8333-333333333333";
const LIMIT: Duration = Duration::from_secs(30);

fn worker_command(root: &Path) -> Command {
    worker_command_at(
        root,
        Path::new(env!("CARGO_BIN_EXE_garcon-composition-executor")),
    )
}

fn worker_command_at(root: &Path, executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

struct Worker {
    child: Child,
    stdout: BufReader<ChildStdout>,
    text: String,
    url: String,
    secret: String,
}

impl Worker {
    async fn start(root: &Path) -> Self {
        Self::start_with(root, worker_command(root)).await
    }

    async fn start_with(root: &Path, mut command: Command) -> Self {
        let config = root.join("config");
        let mut child = command
            .args(["--listen", "0", "--bind-address", "127.0.0.1", "--no-tls"])
            .arg("--config-dir")
            .arg(&config)
            .arg("--project-base-dir")
            .arg(root)
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut text = String::new();
        let frame = read_frame(&mut stdout, &mut text, "executor-listening").await;
        let mut url = Url::parse(frame["url"].as_str().unwrap()).unwrap();
        url.set_host(Some("127.0.0.1")).unwrap();
        let reveal = worker_command(root)
            .arg("connection-url")
            .arg("--config-dir")
            .arg(&config)
            .args(["--advertise-url", url.as_str(), "--no-tls"])
            .output()
            .await
            .unwrap();
        assert!(
            reveal.status.success(),
            "{}",
            String::from_utf8_lossy(&reveal.stderr)
        );
        let connection =
            parse_connection_url(std::str::from_utf8(&reveal.stdout).unwrap().trim()).unwrap();
        Self {
            child,
            stdout,
            text,
            url: connection.socket_url,
            secret: connection.secret,
        }
    }

    fn controller(&self, executor_id: &str) -> Rc<WebSocketLink> {
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, self.secret.clone());
        options.executor_id = Some(executor_id.into());
        options.no_tls = true;
        WebSocketLink::new(options).unwrap()
    }

    async fn connected(&mut self) -> Value {
        read_frame(&mut self.stdout, &mut self.text, "executor-connected").await
    }
}

async fn read_frame(stdout: &mut BufReader<ChildStdout>, text: &mut String, kind: &str) -> Value {
    loop {
        let start = text.len();
        assert_ne!(
            stdout.read_line(text).await.unwrap(),
            0,
            "worker exited before {kind}: {text}"
        );
        if let Ok(frame) = parse(&text[start..])
            && frame["type"] == kind
        {
            return frame;
        }
    }
}

#[tokio::test]
async fn a_connected_worker_shuts_down_cleanly_and_a_forced_exit_is_not_a_shutdown() {
    LocalSet::new()
        .run_until(async {
            for graceful in [true, false] {
                timeout(LIMIT, async {
                    let root = tempfile::tempdir().unwrap();
                    let mut worker = Worker::start(root.path()).await;
                    let controller = worker.controller(FIRST);
                    controller.dial(&worker.url).unwrap();
                    assert_eq!(worker.connected().await["executorId"], FIRST);
                    if graceful {
                        let pid = worker.child.id().unwrap().to_string();
                        assert!(
                            Command::new("kill")
                                .args(["-TERM", &pid])
                                .status()
                                .await
                                .unwrap()
                                .success()
                        );
                    } else {
                        worker.child.start_kill().unwrap();
                    }
                    let (exit, stdout) = tokio::join!(
                        worker.child.wait_with_output(),
                        worker.stdout.read_to_string(&mut worker.text),
                    );
                    stdout.unwrap();
                    let exit = exit.unwrap();
                    if graceful {
                        assert!(
                            exit.status.success(),
                            "{}",
                            String::from_utf8_lossy(&exit.stderr)
                        );
                    } else {
                        assert_eq!(exit.status.signal(), Some(libc::SIGKILL));
                    }
                    assert!(!worker.text.contains("executor-ready"));
                    assert!(
                        !worker.text.contains(&worker.secret),
                        "worker exposed its secret on stdout"
                    );
                    assert!(
                        !String::from_utf8_lossy(&exit.stderr).contains(&worker.secret),
                        "worker exposed its secret on stderr"
                    );
                    controller.dispose().await;
                })
                .await
                .expect("worker lifecycle case timed out");
            }
        })
        .await;
}

async fn stage_worker(source: &Path, executable: &Path) {
    let staging = executable.with_extension("staging");
    let status = Command::new("cp")
        .arg(source)
        .arg(&staging)
        .kill_on_drop(true)
        .status()
        .await
        .unwrap();
    assert!(status.success(), "worker copy failed: {status}");
    tokio::fs::rename(staging, executable).await.unwrap();
}

#[tokio::test]
async fn concurrent_workers_start_while_a_child_holds_the_previous_inode_for_writing() {
    timeout(LIMIT, async {
        let source = Path::new(env!("CARGO_BIN_EXE_garcon-composition-executor"));
        let binaries = tempfile::tempdir_in(source.parent().unwrap()).unwrap();
        let executable = binaries.path().join("garcon-executor");
        let mut writer = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(std::fs::File::create(&executable).unwrap())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        stage_worker(source, &executable).await;
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let (mut left, mut right) = tokio::join!(
            Worker::start_with(first.path(), worker_command_at(first.path(), &executable)),
            Worker::start_with(second.path(), worker_command_at(second.path(), &executable)),
        );
        assert_ne!(left.url, right.url);
        assert!(writer.try_wait().unwrap().is_none());
        assert!(writer.wait().await.unwrap().success());
        left.child.kill().await.unwrap();
        right.child.kill().await.unwrap();
    })
    .await
    .expect("concurrent worker launches timed out");
}

#[tokio::test]
async fn evaluator_self_spawn_failure_and_recovery_are_visible_without_restarting_the_executor() {
    LocalSet::new()
        .run_until(async {
            timeout(LIMIT, async {
                let root = tempfile::tempdir().unwrap();
                let source = Path::new(env!("CARGO_BIN_EXE_garcon-composition-executor"));
                let binaries = tempfile::tempdir_in(source.parent().unwrap()).unwrap();
                let executable = binaries.path().join("garcon-executor");
                let original = tokio::fs::metadata(source).await.unwrap();
                stage_worker(source, &executable).await;
                let launcher = binaries.path().join("current");
                tokio::fs::symlink(&executable, &launcher).await.unwrap();
                let staged = tokio::fs::metadata(&executable).await.unwrap();
                assert_ne!(
                    (original.dev(), original.ino()),
                    (staged.dev(), staged.ino())
                );
                let permissions = staged.permissions();
                let mut worker =
                    Worker::start_with(root.path(), worker_command_at(root.path(), &launcher))
                        .await;
                let link = worker.controller(FIRST);
                let client = remote_client(link.clone(), FIRST, Rc::new(|error| panic!("{error}")));
                let ready = Rc::new(Notify::new());
                let _bulk = client.on_bulk_changed(Rc::new({
                    let ready = ready.clone();
                    move |status| {
                        if status.availability
                            == garcon_contract::executors::ExecutorBulkAvailability::Ready
                        {
                            ready.notify_one();
                        }
                    }
                }));
                link.dial(&worker.url).unwrap();
                worker.connected().await;
                ready.notified().await;
                let initial = client.get_info(None).await.unwrap();
                assert!(initial.services.script_evaluation);
                tokio::fs::remove_file(launcher).await.unwrap();
                assert_eq!(client.refresh_script_evaluation().await, Some(true));
                let mut disabled = permissions.clone();
                disabled.set_mode(permissions.mode() & !0o111);
                tokio::fs::set_permissions(&executable, disabled)
                    .await
                    .unwrap();
                assert_eq!(
                    tokio::fs::metadata(source).await.unwrap().mode(),
                    original.mode()
                );
                assert_eq!(client.refresh_script_evaluation().await, Some(false));
                assert!(
                    !client
                        .get_info(None)
                        .await
                        .unwrap()
                        .services
                        .script_evaluation
                );
                tokio::fs::set_permissions(&executable, permissions)
                    .await
                    .unwrap();
                assert_eq!(client.refresh_script_evaluation().await, Some(true));
                assert_eq!(client.get_info(None).await.unwrap(), initial);
                client.dispose().await.unwrap();
                link.dispose().await;
            })
            .await
            .expect("evaluator refresh timed out");
        })
        .await;
}

#[tokio::test]
async fn readding_a_running_worker_under_a_new_executor_identity_requires_a_restart() {
    LocalSet::new()
        .run_until(async {
            timeout(LIMIT, async {
                let root = tempfile::tempdir().unwrap();
                let mut worker = Worker::start(root.path()).await;
                let first = worker.controller(FIRST);
                let original =
                    remote_client(first.clone(), FIRST, Rc::new(|error| panic!("{error}")));
                let ready = Rc::new(Notify::new());
                let _ready = original.on_availability_changed(Rc::new({
                    let ready = ready.clone();
                    move |availability| {
                        if availability == ExecutorAvailability::Ready {
                            ready.notify_one();
                        }
                    }
                }));
                first.dial(&worker.url).unwrap();
                assert_eq!(worker.connected().await["executorId"], FIRST);
                ready.notified().await;
                assert_eq!(original.get_info(None).await.unwrap().executor_id, FIRST);
                original.dispose().await.unwrap();
                first.dispose().await;

                let second = worker.controller(SECOND);
                let (send, receive) = oneshot::channel();
                let send = RefCell::new(Some(send));
                let _session = second
                    .on_session(Rc::new(move |session| {
                        if let Some(send) = send.borrow_mut().take() {
                            let _ = send.send(ExecutorRpc::new(session, Default::default()));
                        }
                        Ok(())
                    }))
                    .unwrap();
                second.dial(&worker.url).unwrap();
                let rpc = receive.await.unwrap();
                rpc.transport.ready().await.unwrap();
                let reverse = Rc::new(RefCell::new(Vec::new()));
                rpc.handle(Rc::new({
                    let reverse = reverse.clone();
                    move |call, _, _, _| {
                        reverse.borrow_mut().push(call.method);
                        Box::pin(async {
                            Ok(Some(Opaque::from_value(json!({
                                "serverInstanceId": "synthetic-controller",
                                "defaultExecutorId": SECOND,
                                "workspaceName": null
                            }))))
                        })
                    }
                }));
                let config = root.path().join("config");
                let discovery = discover_runtime(RuntimeDiscoveryOptions {
                    config_dir: config.to_str().unwrap(),
                    runtime: RuntimeSelection::Executor,
                    signal: None,
                })
                .await;
                let error = discovery.err().unwrap();
                assert!(error.to_string().contains("HTTP 503"), "{error}");
                assert!(reverse.borrow().is_empty());
                let info = rpc
                    .call(
                        "",
                        RpcMethod::ExecutorDescribe,
                        Opaque::from_value(Value::Null),
                        RpcCallOptions::default(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(info["info"]["executorId"], FIRST);
                let error = rpc
                    .call(
                        "",
                        RpcMethod::ProjectsInspect,
                        Opaque::from_value(json!({ "projectPath": root.path() })),
                        RpcCallOptions::default(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched
                );
                rpc.retire_unknown();
                drop(_session);

                let (send, receive) = oneshot::channel();
                let send = RefCell::new(Some(send));
                let wrong = remote_client(
                    second.clone(),
                    SECOND,
                    Rc::new(move |error| {
                        if let Some(send) = send.borrow_mut().take() {
                            let _ = send.send(error.to_owned());
                        }
                    }),
                );
                assert!(
                    receive
                        .await
                        .unwrap()
                        .contains("restart the worker to serve")
                );
                assert_eq!(wrong.availability(), ExecutorAvailability::Offline);
                wrong.dispose().await.unwrap();
                second.dispose().await;
                worker.child.kill().await.unwrap();
            })
            .await
            .expect("worker identity case timed out");
        })
        .await;
}

fn remote_client(
    link: Rc<WebSocketLink>,
    id: &str,
    report_setup_error: Rc<dyn Fn(&str)>,
) -> Rc<dyn garcon_remote_client::executor_manager_ports::ManagedRemoteExecutor> {
    RemoteExecutorClientFactory
        .create(CreateRemoteExecutor {
            executor_id: id.into(),
            link,
            previous_inventory: None,
            report_setup_error,
            bind_reverse_requests: Rc::new(|_| {}),
            logger: Rc::new(create_logger("worker-process-test")),
        })
        .unwrap()
}
