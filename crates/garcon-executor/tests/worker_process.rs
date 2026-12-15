#![cfg(unix)]

use std::{
    net::UdpSocket, os::unix::fs::FileTypeExt, path::Path, process::Stdio, rc::Rc, time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_base::workspace_lease::{WorkspaceLeaseOptions, acquire_workspace_lease};
use garcon_base::{executor_secret::create_executor_secret, subscription::Subscription};
use garcon_cases::fixtures::write_executable;
use garcon_contract::{
    chat_modes::ThinkingMode, executor_connection_url::parse_connection_url, gh::GhMethod,
    git_execution::gh_operation_timeout_ms,
};
use garcon_interface::services::AgentSingleQueryRequest;
use garcon_js::json::Opaque;
use garcon_link::{
    link_handshake::LinkRole,
    noise_ws::{NoiseClientOptions, connect_noise_web_socket},
    rpc::{ExecutorRpc, RpcResult},
    rpc_connection::ExecutorRpcConnection,
    rpc_protocol::{ExecutorDescription, RpcMethod},
    websocket_link::{EXECUTOR_NOISE_CONTEXT, WebSocketLink, WebSocketLinkOptions},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdout, Command},
    time::timeout,
};
use url::Url;

const DEADLINE: Duration = Duration::from_secs(15);

const EXECUTOR_ID: &str = "22222222-2222-4222-8222-222222222222";

fn controller(
    secret: String,
) -> (
    Rc<WebSocketLink>,
    tokio::sync::mpsc::UnboundedReceiver<Rc<ExecutorRpcConnection>>,
    Subscription,
) {
    let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret);
    options.no_tls = true;
    options.executor_id = Some(EXECUTOR_ID.into());
    let link = WebSocketLink::new(options).unwrap();
    let (send, receive) = tokio::sync::mpsc::unbounded_channel();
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
    (link, receive, session)
}

async fn connected(
    receive: &mut tokio::sync::mpsc::UnboundedReceiver<Rc<ExecutorRpcConnection>>,
) -> Rc<ExecutorRpcConnection> {
    let connection = receive.recv().await.unwrap();
    connection.primary.transport.ready().await.unwrap();
    connection.activate().unwrap();
    connection
}

async fn call(rpc: &Rc<ExecutorRpc>, id: &str, method: RpcMethod, request: Value) -> RpcResult {
    rpc.call(id, method, Opaque::from_value(request), Default::default())
        .await
}

async fn start_integration(rpc: &Rc<ExecutorRpc>, id: &str) {
    call(rpc, id, RpcMethod::LifecycleStart, Value::Null)
        .await
        .unwrap();
}

fn assert_missing(path: &Path) {
    assert_eq!(
        path.symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::NotFound,
        "{path:?}"
    );
}

async fn send_signal(signal: &str, pid: u32) -> bool {
    Command::new("kill")
        .args([signal, &pid.to_string()])
        .output()
        .await
        .unwrap()
        .status
        .success()
}

#[tokio::test]
async fn hangup_and_quit_shut_down_the_executor_and_reap_its_provider() {
    const SIGN_IN_URL: &str = "https://example.test/authorize/synthetic-login";
    timeout(
        DEADLINE,
        tokio::task::LocalSet::new().run_until(async {
            for signal in ["-HUP", "-QUIT"] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                let data = root.join("executor");
                let endpoint = data.join(".ipc/cli.sock");
                let predecessor = data.join("runtime.json");
                let lease = data.join(".garcon-workspace.lock");
                let login = root.join("claude");
                let pid_file = root.join("login.pid");
                let guard = TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
                let port = guard.local_addr().unwrap().port();
                let bun = garcon_agents_common::which::which("bun".as_ref()).unwrap();
                write_executable(
                    &login,
                    format!(
                        r#"#!{bun}
import {{ connect }} from 'node:net';
import {{ writeFileSync }} from 'node:fs';
if (Bun.argv.slice(2).join(' ') !== 'auth login') process.exit(2);
const socket = connect({port}, '127.0.0.1', () => {{
  writeFileSync({pid_file}, String(process.pid));
  console.log('{SIGN_IN_URL}');
}});
socket.on('close', () => process.exit());
"#,
                        bun = bun.display(),
                        pid_file = serde_json::to_string(&pid_file).unwrap()
                    ),
                    0o700,
                )
                .unwrap();
                let mut child = command(&root)
                    .env("CLAUDE_BINARY", login)
                    .args([
                        "--listen",
                        "0",
                        "--no-tls",
                        "--bind-address",
                        "0.0.0.0",
                        "--config-dir",
                        root.to_str().unwrap(),
                    ])
                    .spawn()
                    .unwrap();
                let (frame, text, stdout) = first_frame(&mut child).await;
                assert_eq!(frame["type"], "executor-listening");
                assert!(endpoint.metadata().unwrap().file_type().is_socket());
                assert_missing(&predecessor);
                assert!(lease.is_dir());
                let mut url = Url::parse(frame["url"].as_str().unwrap()).unwrap();
                url.set_host(Some("127.0.0.1")).unwrap();
                let (link, mut receive, _session) = controller(secret(&root).await);
                link.dial(url.as_str()).unwrap();
                let rpc = connected(&mut receive).await;
                start_integration(&rpc.primary, "claude").await;
                let (login, guard_connection) = tokio::join!(
                    call(
                        &rpc.primary,
                        "claude",
                        RpcMethod::AuthLaunchLogin,
                        json!({})
                    ),
                    guard.accept(),
                );
                let (_socket, _) = guard_connection.unwrap();
                let login = login.unwrap().unwrap();
                assert_eq!(login["deviceAuth"]["url"], SIGN_IN_URL);
                let pid: u32 = tokio::fs::read_to_string(pid_file)
                    .await
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(send_signal("-0", pid).await);
                let output = signal_child(signal, child, stdout, text).await;
                for line in output.lines() {
                    assert!(garcon_js::json::parse(line).is_ok(), "{line}");
                }
                for path in [endpoint, predecessor, lease] {
                    assert_missing(&path);
                }
                if send_signal("-0", pid).await {
                    let state = Command::new("ps")
                        .args(["-o", "pid,ppid,pgid,stat,command", "-p", &pid.to_string()])
                        .output()
                        .await
                        .unwrap();
                    panic!(
                        "Claude survived {signal}:\n{}\nWorker output:\n{output}",
                        String::from_utf8_lossy(&state.stdout)
                    );
                }
                link.dispose().await;
            }
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn provider_and_service_children_find_the_bundled_cli_without_the_controller_credential() {
    timeout(
        DEADLINE,
        tokio::task::LocalSet::new().run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let capture = root.join("children.jsonl");
            let source = Path::new(env!("CARGO_BIN_EXE_garcon-executor"));
            let staging = tempfile::tempdir_in(source.parent().unwrap()).unwrap();
            let bundle = staging.path();
            let executor = bundle.join("garcon-executor");
            std::fs::hard_link(source, &executor).unwrap();
            let scratch = root.join("scratch");
            std::fs::create_dir(&scratch).unwrap();
            let isolated = bundle.join("garcon-cli-only");
            std::fs::create_dir(&isolated).unwrap();
            let cli = bundle.join("garcon-cli");
            write_executable(&cli, "#!/bin/sh\nexit 0\n", 0o700).unwrap();
            std::fs::hard_link(&cli, isolated.join("garcon-cli")).unwrap();
            write_executable(&root.join("garcon-cli"), "#!/bin/sh\nexit 1\n", 0o700).unwrap();
            write_executable(&root.join("git"), "#!/bin/sh\nexit 42\n", 0o700).unwrap();
            write_executable(&bundle.join("git"), "#!/bin/sh\nexit 43\n", 0o700).unwrap();
            let bun = garcon_agents_common::which::which("bun".as_ref()).unwrap();
            let source = include_str!("fixtures/worker-child-environment.ts");
            let path = std::env::join_paths(
                std::iter::once(root.clone())
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )
            .unwrap();
            for name in ["amp", "claude", "cursor-agent", "codex", "gh"] {
                write_executable(
                    &root.join(name),
                    format!("#!{}\n{source}", bun.display()),
                    0o700,
                )
                .unwrap();
            }

            let secret = URL_SAFE_NO_PAD.encode([7; 32]);
            let (link, mut receive, _session) = controller(secret.clone());
            let mut url = Url::parse(&link.listen(0, "0.0.0.0", None).await.unwrap()).unwrap();
            url.set_host(Some("127.0.0.1")).unwrap();
            url.set_fragment(Some(&format!("secret={secret}")));
            let mut worker = worker_command(&root, &executor)
                .env("GARCON_CONTROLLER_URL", url.as_str())
                .env("GARCON_CODEX_CLI", root.join("codex"))
                .env("TMPDIR", &scratch)
                .env("ENV_CAPTURE", &capture)
                .env("ENV_SENTINEL", "preserved")
                .env("PATH", path)
                .args(["--config-dir", root.to_str().unwrap(), "--no-tls"])
                .spawn()
                .unwrap();
            let (_, text, stdout) = first_frame(&mut worker).await;
            std::fs::remove_dir_all(&scratch).unwrap();
            std::fs::create_dir(&scratch).unwrap();
            let rpc = connected(&mut receive).await;
            rpc.primary.handle(Rc::new(|call, _, _, _| {
                Box::pin(async move {
                    assert_eq!(call.method, RpcMethod::AgentProxyResolve);
                    assert_eq!(call.request.as_value(), &json!({}));
                    Ok(Some(Opaque::from_value(json!({"mode":"inherit"}))))
                })
            }));
            let description = call(&rpc.primary, "", RpcMethod::ExecutorDescribe, json!({}))
                .await
                .unwrap()
                .unwrap();
            let description: ExecutorDescription =
                garcon_js::json::from_slice(&garcon_js::json::to_vec(&description).unwrap())
                    .unwrap();
            for id in ["amp", "claude", "cursor", "codex"] {
                start_integration(&rpc.primary, id).await;
            }
            let query = |id, model: &str| {
                let settings = description
                    .integrations
                    .iter()
                    .find(|item| item.descriptor.id == id)
                    .unwrap()
                    .settings
                    .defaults
                    .clone();
                call(
                    &rpc.primary,
                    id,
                    RpcMethod::SingleQueryRun,
                    serde_json::to_value(AgentSingleQueryRequest {
                        prompt: "synthetic".into(),
                        model: model.into(),
                        thinking_mode: ThinkingMode::Medium,
                        timeout_ms: None,
                        settings,
                        endpoint: None,
                        signal: Default::default(),
                    })
                    .unwrap(),
                )
            };
            for id in ["amp", "claude", "cursor"] {
                let status = call(&rpc.primary, id, RpcMethod::AuthStatus, json!({}))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(status["authenticated"], true, "{id}");
            }
            assert_eq!(
                query("amp", "smart").await.unwrap().unwrap().as_str(),
                Some("synthetic")
            );
            assert!(
                query("claude", "sonnet")
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("Claude Code 2.1.237 is unsupported")
            );
            assert_eq!(
                query("codex", "gpt-5.4").await.unwrap().unwrap().as_str(),
                Some("synthetic")
            );
            let bulk = rpc.bulk.wait(None, None).await.unwrap();
            let method = GhMethod::GetStatus;
            let status = call(
                &bulk,
                "",
                RpcMethod::Gh(method),
                json!({"input": {}, "budgetMs": gh_operation_timeout_ms(method)}),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(status["login"], "synthetic");
            let login = call(&rpc.primary, "codex", RpcMethod::AuthLaunchLogin, json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(login["deviceAuth"]["code"], "AAAA-BBBB");

            let captured = tokio::fs::read_to_string(capture).await.unwrap();
            let mut evidence = captured
                .lines()
                .map(|line| {
                    let record = garcon_js::json::parse(line).unwrap();
                    let command = record["command"].as_str().unwrap();
                    let key = format!("{}:{command}", record["tool"].as_str().unwrap());
                    assert_eq!(record["sentinel"], "preserved", "{key}");
                    assert_eq!(record["cli"], 0.0, "{key}");
                    assert_eq!(record["git"], 42.0, "{key}");
                    assert_eq!(record["runtime"], "executor", "{key}");
                    assert_eq!(record["configDir"], json!(root), "{key}");
                    assert_eq!(
                        record["credential"],
                        if command == "login --device-auth" {
                            json!("")
                        } else {
                            Value::Null
                        },
                        "{key}"
                    );
                    key
                })
                .collect::<Vec<_>>();
            evidence.sort_unstable();
            assert_eq!(
                evidence,
                [
                    "amp:query",
                    "amp:usage",
                    "claude:--version",
                    "claude:auth status",
                    "codex:login --device-auth",
                    "codex:login status",
                    "codex:query",
                    "cursor-agent:status --format json",
                    "gh:auth status --json hosts",
                ]
            );
            stop_child(worker, stdout, text).await;
            link.dispose().await;
        }),
    )
    .await
    .unwrap();
}

fn command(root: &Path) -> Command {
    worker_command(root, Path::new(env!("CARGO_BIN_EXE_garcon-executor")))
}

fn worker_command(root: &Path, executor: &Path) -> Command {
    let mut child = Command::new(executor);
    child
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    child
}

#[tokio::test]
async fn files_tree_uses_the_worker_home_with_an_explicit_project_base() {
    assert_files_tree_home(Some("projects")).await;
}

#[tokio::test]
async fn files_tree_ignores_the_controller_project_base_and_uses_the_worker_home() {
    assert_files_tree_home(None).await;
}

async fn assert_files_tree_home(project_base: Option<&str>) {
    timeout(
        DEADLINE,
        tokio::task::LocalSet::new().run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let home = root.join("projects/home");
            tokio::fs::create_dir_all(&home).await.unwrap();
            let secret = create_executor_secret().unwrap();
            let (link, mut receive, _session) = controller(secret.clone());
            let mut url = Url::parse(&link.listen(0, "0.0.0.0", None).await.unwrap()).unwrap();
            url.set_host(Some("127.0.0.1")).unwrap();
            url.set_fragment(Some(&format!("secret={secret}")));
            let mut command = command(&root);
            command
                .current_dir(&root)
                .env("HOME", "projects/home")
                .env("USERPROFILE", "profile-is-not-home-on-unix")
                .env("GARCON_PROJECT_BASE_DIR", "controller-projects")
                .env("GARCON_CONTROLLER_URL", url.as_str())
                .args(["--config-dir", root.to_str().unwrap(), "--no-tls"]);
            if let Some(project_base) = project_base {
                command.args(["--project-base-dir", project_base]);
            }
            let mut worker = command.spawn().unwrap();
            let (_, text, stdout) = first_frame(&mut worker).await;
            let rpc = connected(&mut receive).await;
            let bulk = rpc.bulk.wait(None, None).await.unwrap();
            let tree = call(&bulk, "", RpcMethod::FilesTree, json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                tree["fileRootPath"],
                root.join(project_base.unwrap_or("projects/home"))
                    .to_str()
                    .unwrap()
            );
            assert_eq!(tree["homeDirectory"]["path"], home.to_str().unwrap());
            stop_child(worker, stdout, text).await;
            link.dispose().await;
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn refuses_blank_project_base_before_startup() {
    let temp = tempfile::tempdir().unwrap();
    for blank in ["", " \t"] {
        let mut child = command(temp.path());
        child.args(["--listen", "0", "--no-tls", "--project-base-dir", blank]);
        let output = timeout(DEADLINE, child.output()).await.unwrap().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("Invalid --project-base-dir value: must be a non-empty directory path.")
        );
    }
}

async fn first_frame(child: &mut Child) -> (Value, String, BufReader<ChildStdout>) {
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    assert!(
        timeout(DEADLINE, stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap()
            > 0
    );
    let frame = garcon_js::json::parse(&line).unwrap();
    (frame, line, stdout)
}

async fn stop_child(child: Child, stdout: BufReader<ChildStdout>, text: String) -> String {
    signal_child("-TERM", child, stdout, text).await
}

async fn signal_child(
    signal: &str,
    child: Child,
    mut stdout: BufReader<ChildStdout>,
    mut text: String,
) -> String {
    let child_id = child.id().expect("the test worker is still running");
    assert!(send_signal(signal, child_id).await);
    let (status, stdout) = timeout(DEADLINE, async {
        tokio::join!(child.wait_with_output(), stdout.read_to_string(&mut text))
    })
    .await
    .unwrap();
    stdout.unwrap();
    let status = status.unwrap();
    assert!(status.status.success(), "test worker failed to shut down");
    text.push_str(&String::from_utf8_lossy(&status.stderr));
    text
}

async fn secret(root: &Path) -> String {
    let raw = tokio::fs::read_to_string(root.join("executor/executor-secret.json"))
        .await
        .unwrap();
    garcon_js::json::parse(&raw).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned()
}

const REQUEST: &[u8] = b"GET /executor HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

async fn public_status(host: &str, port: u16) -> std::io::Result<u16> {
    let mut socket = TcpStream::connect((host, port)).await?;
    socket.write_all(REQUEST).await?;
    let mut response = String::new();
    BufReader::new(socket).read_line(&mut response).await?;
    Ok(response.split_whitespace().nth(1).unwrap().parse().unwrap())
}

#[tokio::test]
async fn public_worker_bind_affects_reachability_and_only_explicit_reveal_prints_the_secret() {
    for bind in [None, Some("127.0.0.1"), Some("0")] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = root.to_str().unwrap();
        let mut worker = command(root);
        worker.args(["--listen", "0", "--no-tls", "--config-dir", config]);
        let public = "ws://worker.example.com:19781/executor";
        if let Some(bind) = bind {
            worker.args(["--bind-address", bind]);
        }
        if bind == Some("127.0.0.1") {
            worker.args(["--advertise-url", public]);
        }
        let mut child = worker.spawn().unwrap();
        let (frame, output, stdout) = first_frame(&mut child).await;
        assert_eq!(frame["type"], "executor-listening");
        let url = Url::parse(frame["url"].as_str().unwrap()).unwrap();
        assert_eq!(
            url.host_str().unwrap(),
            if bind == Some("127.0.0.1") {
                "127.0.0.1"
            } else {
                "0.0.0.0"
            }
        );
        assert!(frame.get("connectionUrl").is_none());
        let local = url.port().unwrap();
        let announced = if bind == Some("127.0.0.1") {
            public.to_owned()
        } else {
            format!("ws://127.0.0.1:{local}/executor")
        };
        let reveal = timeout(
            DEADLINE,
            command(root)
                .args([
                    "connection-url",
                    "--config-dir",
                    config,
                    "--advertise-url",
                    &announced,
                    "--no-tls",
                ])
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(reveal.status.success());
        let actual = secret(root).await;
        let reveal =
            parse_connection_url(std::str::from_utf8(&reveal.stdout).unwrap().trim()).unwrap();
        assert!(
            reveal.secret == actual,
            "explicit reveal did not return the persisted credential"
        );
        assert_eq!(reveal.socket_url, announced);
        assert_eq!(
            timeout(DEADLINE, public_status("127.0.0.1", local))
                .await
                .unwrap()
                .unwrap(),
            400
        );
        let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
        if probe.connect("192.0.2.1:9").is_ok() {
            let external = probe.local_addr().unwrap().ip();
            if !external.is_loopback() {
                let status = timeout(
                    Duration::from_secs(1),
                    public_status(&external.to_string(), local),
                )
                .await;
                if bind == Some("127.0.0.1") {
                    assert!(!matches!(status, Ok(Ok(_))));
                } else {
                    assert_eq!(status.unwrap().unwrap(), 400);
                }
            }
        }
        let output = stop_child(child, stdout, output).await;
        assert!(
            !output.contains(&actual),
            "normal worker logs disclosed the credential"
        );
    }
}

#[tokio::test]
async fn an_offline_dialing_worker_starts_and_stops_without_logging_its_connection_credential() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let secret = create_executor_secret().unwrap();
    let address =
        format!("ws://127.0.0.1:1/executor/22222222-2222-4222-8222-222222222222#secret={secret}");
    let mut child = command(root)
        .env("GARCON_CONTROLLER_URL", address)
        .args(["--config-dir", root.to_str().unwrap(), "--no-tls"])
        .spawn()
        .unwrap();
    let (frame, text, stdout) = first_frame(&mut child).await;
    assert_eq!(frame["type"], "executor-started");
    assert!(frame.get("connectionUrl").is_none());
    let logs = stop_child(child, stdout, text).await;
    assert!(
        !logs.contains(&secret),
        "normal worker logs disclosed the dial credential"
    );
}

async fn https_probe(url: &Url, ca: Option<&Path>) -> std::process::Output {
    let mut command = Command::new("openssl");
    command
        .args([
            "s_client",
            "-quiet",
            "-verify_return_error",
            "-verify_ip",
            "127.0.0.1",
            "-connect",
        ])
        .arg(format!("127.0.0.1:{}", url.port().unwrap()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(ca) = ca {
        command.arg("-CAfile").arg(ca);
    }
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(REQUEST).await.unwrap();
    stdin.shutdown().await.unwrap();
    timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn public_worker_loads_tls_files_and_serves_https_without_printing_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.to_str().unwrap();
    let cert = root.join("cert.pem");
    let key = root.join("key.pem");
    let generated = timeout(
        DEADLINE,
        Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:P-256",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
                "-addext",
                "subjectAltName=IP:127.0.0.1,DNS:localhost",
                "-out",
            ])
            .arg(&cert)
            .arg("-keyout")
            .arg(&key)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        generated.status.success(),
        "test certificate generation failed"
    );
    let flags = [
        "--listen",
        "0",
        "--tls-cert",
        cert.to_str().unwrap(),
        "--tls-private-key",
    ];
    let bad = timeout(DEADLINE, command(root).args(flags).arg(&cert).output())
        .await
        .unwrap()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("valid TLS"));
    assert!(!root.join("executor/executor-secret.json").exists());
    let mut child = command(root)
        .args(flags)
        .arg(&key)
        .args(["--config-dir", config])
        .spawn()
        .unwrap();
    let (frame, text, stdout) = first_frame(&mut child).await;
    let url = Url::parse(frame["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.scheme(), "wss");
    assert!(frame.get("connectionUrl").is_none());
    let trusted = https_probe(&url, Some(&cert)).await;
    assert!(String::from_utf8_lossy(&trusted.stdout).starts_with("HTTP/1.1 400 "));
    assert!(!https_probe(&url, None).await.status.success());
    let logs = stop_child(child, stdout, text).await;
    let private_key = tokio::fs::read_to_string(key).await.unwrap();
    assert!(
        !logs.contains(private_key.trim()),
        "worker logged its private key"
    );
    assert!(
        !logs.contains(&secret(root).await),
        "worker logged its Noise key"
    );
}

#[tokio::test]
async fn worker_listener_starts_without_touching_the_stale_descriptor() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = root.join("executor");
    let blocker = data.join("runtime.json/blocker");
    tokio::fs::create_dir_all(blocker.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&blocker, "synthetic blocker")
        .await
        .unwrap();
    let mut child = command(root)
        .args([
            "--listen",
            "0",
            "--bind-address",
            "127.0.0.1",
            "--no-tls",
            "--config-dir",
            root.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    let (frame, text, stdout) = first_frame(&mut child).await;
    assert_eq!(frame["type"], "executor-listening");
    let url = Url::parse(frame["url"].as_str().unwrap()).unwrap();
    drop(
        TcpStream::connect(("127.0.0.1", url.port().unwrap()))
            .await
            .unwrap(),
    );
    let key = secret(root).await;
    assert!(!stop_child(child, stdout, text).await.contains(&key));
    assert_eq!(
        tokio::fs::read_to_string(blocker).await.unwrap(),
        "synthetic blocker"
    );
    tokio::task::LocalSet::new()
        .run_until(async {
            let lease = acquire_workspace_lease(
                data.to_str().unwrap(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            lease.release().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn logs_unidentified_connections_without_a_lane_at_powers_of_two_per_kind() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let mut child = command(root)
                .args([
                    "--listen",
                    "0",
                    "--no-tls",
                    "--config-dir",
                    root.to_str().unwrap(),
                ])
                .spawn()
                .unwrap();
            let (frame, text, stdout) = first_frame(&mut child).await;
            let mut address = Url::parse(frame["url"].as_str().unwrap()).unwrap();
            address.set_host(Some("127.0.0.1")).unwrap();
            let mut wrong_psk = URL_SAFE_NO_PAD.decode(secret(root).await).unwrap();
            wrong_psk[0] ^= 1;
            for _ in 0..3 {
                let peer = connect_noise_web_socket(
                    address.as_str(),
                    NoiseClientOptions {
                        psk: wrong_psk.clone(),
                        context: EXECUTOR_NOISE_CONTEXT.into(),
                        limits: None,
                        on_message: Rc::new(|_, _| panic!("wrong key accepted")),
                        on_open: Some(Rc::new(|_, ()| panic!("wrong key accepted"))),
                        on_error: None,
                        on_close: None,
                        tls: None,
                        allow_unverified_tls: false,
                        signal: None,
                    },
                )
                .unwrap();
                timeout(DEADLINE, peer.closed()).await.unwrap();
            }
            let logs = stop_child(child, stdout, text).await;
            let failures: Vec<Value> = logs
                .lines()
                .filter_map(|line| garcon_js::json::parse(line).ok())
                .filter(|frame| frame["type"] == "executor-unavailable")
                .collect();
            assert_eq!(
                failures,
                [1.0, 2.0].map(|count| serde_json::json!({
                    "type": "executor-unavailable",
                    "message": "Executor encrypted connection failed (AUTHENTICATION_FAILED)",
                    "count": count,
                }))
            );
        })
        .await;
}
