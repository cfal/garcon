//! Process counterparts to integration-tests/tests/server/execution-worker-process.test.ts.

use std::{
    cell::RefCell, os::unix::process::ExitStatusExt, path::Path, process::Stdio, rc::Rc,
    time::Duration,
};

use garcon_base::{
    executor_connection_url::parse_connection_url, executor_disconnect::as_agent_call_error,
    log::create_logger,
};
use garcon_cli::discovery::{RuntimeDiscoveryOptions, discover_runtime};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use garcon_execution::{
    executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_interface::{errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability};
use garcon_js::json::{Opaque, parse};
use garcon_link::{
    link_handshake::LinkRole,
    rpc::{ExecutorRpc, RpcCallOptions},
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_garcon-server"));
    command
        .arg("executor")
        .env_clear()
        .env("GARCON_RS_CONTROLLER", "native")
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
        let config = root.join("config");
        let mut child = worker_command(root)
            .args(["--listen", "0", "--bind-address", "0.0.0.0", "--no-tls"])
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
                        reverse.borrow_mut().push(call.method.clone());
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
                let discovery = discover_runtime(
                    RuntimeDiscoveryOptions {
                        config_dir: config.to_str().unwrap(),
                        runtime: RuntimeSelection::Executor,
                        server_url: None,
                        signal: None,
                    },
                    |_| {},
                )
                .await;
                let error = discovery.err().unwrap();
                assert!(error.to_string().contains("HTTP 503"), "{error}");
                assert!(reverse.borrow().is_empty());
                let info = rpc
                    .call(
                        "",
                        "executor.describe",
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
                        "projects.inspect",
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
) -> Rc<dyn garcon_execution::executor_manager_ports::ManagedRemoteExecutor> {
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
