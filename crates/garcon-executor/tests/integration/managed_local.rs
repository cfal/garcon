use std::{
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

#[cfg(unix)]
use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_base::{executor_secret::create_executor_secret, subscription::Subscription};
#[cfg(unix)]
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_contract::script::{
    SCRIPT_VERSION, ScriptCall, ScriptProfile, ScriptStepReply, ScriptStepRequest,
};
#[cfg(unix)]
use garcon_interface::execution::{
    AgentExecutionContext, AgentExecutionStartRequest, AgentExecutionSubmission, WorkflowInputJson,
};
#[cfg(unix)]
use garcon_interface::producer::AgentProducerBindRequest;
#[cfg(unix)]
use garcon_interface::resources::{AgentProducerBindingKind, AgentResourceRef};
use garcon_js::json::Opaque;
use garcon_link::{
    link_handshake::LinkRole,
    rpc::{ExecutorRpc, RpcResult},
    rpc_connection::ExecutorRpcConnection,
    rpc_protocol::{ExecutorDescription, RpcMethod},
    script_protocol::{ScriptReplyShape, encode_request, evaluator_unavailable},
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use serde_json::{Value, json};
#[cfg(unix)]
use tokio::time::sleep;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    sync::mpsc,
    task::LocalSet,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(20);
const PARENT_EXIT_BUDGET: Duration = Duration::from_secs(5);

struct Paths {
    _temp: tempfile::TempDir,
    root: PathBuf,
    config: PathBuf,
    workspace: PathBuf,
    projects: PathBuf,
}

impl Paths {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = if cfg!(windows) {
            temp.path().to_owned()
        } else {
            temp.path().canonicalize().unwrap()
        };
        let [config, workspace, projects] =
            ["config", "workspace", "projects"].map(|name| root.join(name));
        for directory in [&config, &workspace, &projects] {
            std::fs::create_dir(directory).unwrap();
        }
        Self {
            _temp: temp,
            root,
            config,
            workspace,
            projects,
        }
    }
}

struct Controller {
    link: Rc<WebSocketLink>,
    sessions: mpsc::UnboundedReceiver<Rc<ExecutorRpcConnection>>,
    _session: Subscription,
    url: String,
    secret: String,
}

impl Controller {
    async fn listen() -> Self {
        let secret = create_executor_secret().unwrap();
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
        options.no_tls = true;
        options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
        let link = WebSocketLink::new(options).unwrap();
        let (send, sessions) = mpsc::unbounded_channel();
        let session = link
            .on_session(Rc::new({
                let link = Rc::downgrade(&link);
                move |transport| {
                    let connection = ExecutorRpcConnection::new(
                        link.upgrade().unwrap(),
                        transport,
                        Default::default(),
                    )?;
                    assert!(send.send(connection).is_ok());
                    Ok(())
                }
            }))
            .unwrap();
        let url = link.listen(0, "127.0.0.1", None).await.unwrap();
        Self {
            link,
            sessions,
            _session: session,
            url,
            secret,
        }
    }

    fn bootstrap_line(&self) -> String {
        format!("{}\n", json!({ "url": self.url, "secret": self.secret }))
    }

    async fn connected(&mut self) -> Rc<ExecutorRpcConnection> {
        let connection = timeout(DEADLINE, self.sessions.recv())
            .await
            .unwrap()
            .unwrap();
        timeout(DEADLINE, connection.primary.transport.ready())
            .await
            .unwrap()
            .unwrap();
        connection.activate().unwrap();
        connection
    }
}

fn managed_worker(paths: &Paths) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_garcon-executor"));
    #[cfg(unix)]
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap());
    command
        .env("HOME", &paths.root)
        .env("USERPROFILE", &paths.root)
        .arg("--managed-local")
        .arg("--config-dir")
        .arg(&paths.config)
        .arg("--workspace-dir")
        .arg(&paths.workspace)
        .arg("--project-base-dir")
        .arg(&paths.projects)
        .arg("--user-shell")
        .arg(if cfg!(windows) {
            "powershell.exe"
        } else {
            "/bin/sh"
        })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn spawn_attached(paths: &Paths, controller: &Controller) -> (Child, ChildStdin) {
    let mut child = managed_worker(paths).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(controller.bootstrap_line().as_bytes())
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    (child, stdin)
}

struct Exited {
    status: ExitStatus,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

async fn exited(mut child: Child, budget: Duration) -> Exited {
    let started = Instant::now();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (mut out, mut err) = (String::new(), String::new());
    let (status, read_out, read_err) = timeout(budget, async {
        tokio::join!(
            child.wait(),
            stdout.read_to_string(&mut out),
            stderr.read_to_string(&mut err),
        )
    })
    .await
    .expect("the managed worker exits within its budget");
    read_out.unwrap();
    read_err.unwrap();
    Exited {
        status: status.unwrap(),
        stdout: out,
        stderr: err,
        elapsed: started.elapsed(),
    }
}

async fn call(rpc: &Rc<ExecutorRpc>, id: &str, method: RpcMethod, request: Value) -> RpcResult {
    rpc.call(id, method, Opaque::from_value(request), Default::default())
        .await
}

async fn describe(rpc: &Rc<ExecutorRpc>) -> (Value, ExecutorDescription) {
    let raw = call(rpc, "", RpcMethod::ExecutorDescribe, json!({}))
        .await
        .unwrap()
        .unwrap();
    let bytes = garcon_js::json::to_vec(&raw).unwrap();
    (
        garcon_js::json::from_slice(&bytes).unwrap(),
        garcon_js::json::from_slice(&bytes).unwrap(),
    )
}

#[cfg(unix)]
async fn start_shell_turn(
    connection: &ExecutorRpcConnection,
    description: &ExecutorDescription,
    projects: &Path,
    command: &str,
) -> mpsc::UnboundedReceiver<String> {
    let (events, started) = launch_shell_turn(
        connection,
        description,
        projects,
        ShellTurn {
            name: "managed-local",
            model: "sh",
            command,
            workflow_input: None,
        },
    )
    .await;
    started.unwrap();
    events
}

#[cfg(unix)]
struct ShellTurn<'a> {
    name: &'a str,
    model: &'a str,
    command: &'a str,
    workflow_input: Option<WorkflowInputJson>,
}

#[cfg(unix)]
async fn launch_shell_turn(
    connection: &ExecutorRpcConnection,
    description: &ExecutorDescription,
    projects: &Path,
    turn: ShellTurn<'_>,
) -> (mpsc::UnboundedReceiver<String>, RpcResult) {
    let rpc = &connection.primary;
    let (send, events) = mpsc::unbounded_channel();
    rpc.set_producer_handler(Rc::new(move |frame| {
        if let Some(event) = frame.event {
            let event: Value = garcon_js::json::from_str(event).unwrap();
            let _ = send.send(event["type"].as_str().unwrap_or_default().to_owned());
        }
        Ok(())
    }));
    call(rpc, "shell", RpcMethod::LifecycleStart, Value::Null)
        .await
        .unwrap();
    let manifest = description
        .integrations
        .iter()
        .find(|manifest| manifest.descriptor.id == "shell")
        .unwrap();
    let binding = AgentResourceRef {
        scope: manifest.scope.clone(),
        kind: AgentProducerBindingKind::Producer,
        id: format!("{}-producer", turn.name),
    };
    let chat_id = format!("{}-chat", turn.name);
    let bind = AgentProducerBindRequest {
        binding: binding.clone(),
        chat_id: chat_id.clone(),
    };
    call(
        rpc,
        "shell",
        RpcMethod::ProducersBind,
        serde_json::to_value(bind).unwrap(),
    )
    .await
    .unwrap();
    let start = AgentExecutionStartRequest {
        context: AgentExecutionContext {
            chat_id,
            project_path: projects.to_str().unwrap().into(),
            model: turn.model.into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: manifest.settings.defaults.clone(),
            endpoint: None,
            run_id: format!("{}-run", turn.name),
            producer_binding: binding,
            submission: turn
                .workflow_input
                .map(|workflow_input| AgentExecutionSubmission {
                    client_message_id: Some("managed-local-input".into()),
                    timestamp: "2026-01-01T00:00:00.000Z".into(),
                    presentation: None,
                    question_reply: None,
                    workflow_input_json: Some(workflow_input),
                }),
        },
        prompt: turn.command.into(),
        attachments: Vec::new(),
        carried_context: None,
        native_fork: None,
    };
    let started = call(
        rpc,
        "shell",
        RpcMethod::ExecutionStart,
        serde_json::to_value(start).unwrap(),
    )
    .await;
    (events, started)
}

#[cfg(unix)]
async fn read_when_present(path: &Path) -> String {
    timeout(DEADLINE, async {
        loop {
            if let Ok(text) = tokio::fs::read_to_string(path).await
                && text.ends_with('\n')
            {
                return text;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{path:?} was not written"))
}

#[cfg(unix)]
async fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .await
        .unwrap()
        .success()
}

#[cfg(unix)]
fn assert_missing(path: &Path) {
    assert_eq!(
        path.symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::NotFound,
        "{path:?}"
    );
}

fn assert_quiet_stdout(stdout: &str) {
    for line in stdout.lines() {
        let frame = garcon_js::json::from_str::<Value>(line).ok();
        let kind = frame.as_ref().and_then(|frame| frame["type"].as_str());
        assert!(
            !kind.is_some_and(|kind| kind.starts_with("executor-")),
            "lifecycle frame on stdout: {line}"
        );
    }
}

#[tokio::test]
async fn managed_local_runs_the_same_bulk_script_step_without_a_provider() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let connection = controller.connected().await;
            let bulk = connection.bulk.wait(None, Some(5_000)).await.unwrap();
            let request = ScriptStepRequest {
                libraries: vec![],
                version: SCRIPT_VERSION,
                source: "return chat_id()".into(),
                profile: ScriptProfile::Interactive {
                    chat_data: None,
                    args: None,
                },
                answers: Vec::new(),
            };
            let payload = encode_request(&request).unwrap();
            let refusal = bulk
                .call(
                    "",
                    RpcMethod::ScriptStep,
                    payload.clone(),
                    Default::default(),
                )
                .await
                .unwrap_err();
            assert!(evaluator_unavailable(refusal.as_ref()));
            let (_, description) = describe(&connection.primary).await;
            assert!(description.info.services.script_evaluation);
            assert!(
                connection
                    .primary
                    .call(
                        "",
                        RpcMethod::ScriptStep,
                        payload.clone(),
                        Default::default()
                    )
                    .await
                    .is_err()
            );
            assert!(
                bulk.call(
                    "shell",
                    RpcMethod::ScriptStep,
                    payload.clone(),
                    Default::default()
                )
                .await
                .is_err()
            );
            let received = timeout(
                DEADLINE,
                bulk.call("", RpcMethod::ScriptStep, payload, Default::default()),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(
                ScriptReplyShape::for_request(&request)
                    .decode(&received)
                    .unwrap(),
                ScriptStepReply::Need {
                    chat_data: None,
                    index: 0,
                    call: ScriptCall::ChatId
                },
            );
            drop(stdin);
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            controller.link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn closing_stdin_stops_a_connected_worker_on_every_platform() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let connection = controller.connected().await;
            let (_, description) = describe(&connection.primary).await;
            assert_eq!(description.info.executor_id, LOCAL_EXECUTOR_ID);
            assert_eq!(
                Path::new(&description.info.project_base_path),
                paths.projects
            );
            drop(stdin);
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            assert!(exited.elapsed < PARENT_EXIT_BUDGET);
            for output in [&exited.stdout, &exited.stderr] {
                assert!(!output.contains(&controller.secret));
            }
            assert_quiet_stdout(&exited.stdout);
            controller.link.dispose().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn serves_local_storage_and_controller_cli_authority_under_the_controllers_lease() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let lease = acquire_workspace_lease(
                &paths.workspace,
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let connection = controller.connected().await;
            timeout(DEADLINE, connection.bulk.wait(None, None))
                .await
                .unwrap()
                .unwrap();
            let (raw, description) = describe(&connection.primary).await;
            assert_eq!(raw["info"]["executorId"], LOCAL_EXECUTOR_ID);
            assert_eq!(
                raw["info"]["projectBasePath"],
                paths.projects.to_str().unwrap()
            );

            let mut events = start_shell_turn(
                &connection,
                &description,
                &paths.projects,
                r#"printf '%s\n%s\n' "$GARCON_RUNTIME" "$GARCON_CONFIG_DIR" > environment.txt"#,
            )
            .await;
            timeout(DEADLINE, async {
                while events.recv().await.unwrap() != "run-ended" {}
            })
            .await
            .unwrap();
            assert_eq!(
                read_when_present(&paths.projects.join("environment.txt")).await,
                format!("controller\n{}\n", paths.config.to_str().unwrap())
            );
            let sessions = paths.workspace.join("agent-data/shell/sessions-v1");
            let stored: Vec<_> = std::fs::read_dir(&sessions)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.ends_with(".sqlite"))
                .collect();
            assert_eq!(stored.len(), 1, "{stored:?}");
            for path in [
                paths.config.join("executor"),
                paths.config.join(".ipc"),
                paths.workspace.join(".ipc"),
                paths.workspace.join("executor"),
            ] {
                assert_missing(&path);
            }

            drop(stdin);
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            assert_quiet_stdout(&exited.stdout);
            assert!(
                !exited.stdout.contains(&controller.secret)
                    && !exited.stderr.contains(&controller.secret),
                "the worker disclosed the link secret"
            );
            assert!(matches!(
                acquire_workspace_lease(
                    &paths.workspace,
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        ..Default::default()
                    },
                )
                .await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
            lease.release().await.unwrap();
            controller.link.dispose().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn delivers_workflow_input_over_the_link_only_to_a_literal_shell_command() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let connection = controller.connected().await;
            let (_, description) = describe(&connection.primary).await;
            let record = r#"{"topic":"$(touch substituted)","quote":"'\""}"#;
            let workflow_input = || Some(WorkflowInputJson::parse(record).unwrap());

            let (_, refused) = launch_shell_turn(
                &connection,
                &description,
                &paths.projects,
                ShellTurn {
                    name: "refused-notes",
                    model: "notes",
                    command: "touch noted",
                    workflow_input: workflow_input(),
                },
            )
            .await;
            let refused = refused.unwrap_err().to_string();
            assert!(
                refused.contains("Notes do not accept workflow input data"),
                "{refused}"
            );

            let (mut events, started) = launch_shell_turn(
                &connection,
                &description,
                &paths.projects,
                ShellTurn {
                    name: "workflow-command",
                    model: "sh",
                    command: r#"printf '%s\n' "$GARCON_WORKFLOW_INPUT_JSON" > workflow-input.txt"#,
                    workflow_input: workflow_input(),
                },
            )
            .await;
            started.unwrap();
            timeout(DEADLINE, async {
                while events.recv().await.unwrap() != "run-ended" {}
            })
            .await
            .unwrap();
            assert_eq!(
                read_when_present(&paths.projects.join("workflow-input.txt")).await,
                format!("{record}\n")
            );
            assert_missing(&paths.projects.join("substituted"));
            assert_missing(&paths.projects.join("noted"));

            drop(stdin);
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            controller.link.dispose().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn closing_the_parent_pipe_stops_the_worker_and_reaps_shell_process_groups() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let connection = controller.connected().await;
            let (_, description) = describe(&connection.primary).await;
            let _events = start_shell_turn(
                &connection,
                &description,
                &paths.projects,
                "sleep 30 & echo $! > sleeper.pid; wait",
            )
            .await;
            let sleeper = read_when_present(&paths.projects.join("sleeper.pid")).await;
            let sleeper = sleeper.trim();
            assert!(alive(sleeper).await);

            drop(stdin);
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            assert!(exited.elapsed < PARENT_EXIT_BUDGET);
            assert_quiet_stdout(&exited.stdout);
            let reaped = timeout(Duration::from_secs(2), async {
                while alive(sleeper).await {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            assert!(reaped.is_ok(), "the Shell sleeper {sleeper} survived");
            controller.link.dispose().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_shutdown_signal_exits_while_the_parent_pipe_is_still_open() {
    LocalSet::new()
        .run_until(async {
            let paths = Paths::new();
            let mut controller = Controller::listen().await;
            let (child, stdin) = spawn_attached(&paths, &controller).await;
            let _connection = controller.connected().await;
            let pid = child.id().unwrap().to_string();
            assert!(
                Command::new("kill")
                    .args(["-TERM", &pid])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let exited = exited(child, PARENT_EXIT_BUDGET).await;
            assert!(exited.status.success(), "{}", exited.stderr);
            drop(stdin);
            controller.link.dispose().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_a_missing_oversized_or_invalid_bootstrap_line_before_startup() {
    let paths = Paths::new();
    let secret = create_executor_secret().unwrap();
    let valid = |url: &str| format!("{}\n", json!({ "url": url, "secret": secret }));
    for (input, message) in [
        (
            String::new(),
            "stdin closed before the managed-local bootstrap line",
        ),
        (
            " ".repeat(5000),
            "The managed-local bootstrap line exceeds 4096 bytes",
        ),
        (
            "not json\n".to_owned(),
            "Invalid managed-local bootstrap line",
        ),
        (
            valid("ws://192.0.2.1:9/executor/local"),
            "The managed-local bootstrap URL must be a ws: loopback address",
        ),
        (
            format!(
                "{}\n",
                json!({ "url": "ws://127.0.0.1:9/", "secret": "short" })
            ),
            "The managed-local bootstrap secret is invalid",
        ),
    ] {
        let mut child = managed_worker(&paths).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input.as_bytes()).await;
        drop(stdin);
        let exited = exited(child, DEADLINE).await;
        assert!(!exited.status.success());
        assert!(exited.stdout.is_empty(), "{}", exited.stdout);
        assert_eq!(exited.stderr.trim_end(), message);
        assert!(!exited.stderr.contains(&secret));
    }
    for path in [
        paths.config.join("executor"),
        paths.workspace.join("agent-data"),
    ] {
        assert_missing(&path);
    }
}
