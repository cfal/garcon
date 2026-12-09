//! `garcon-controller` with its managed Local worker (ADR-037) as real
//! processes: the controller finds `garcon-executor` beside itself, which the
//! workspace test run builds into the same profile directory.

#![cfg(target_os = "linux")]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    net::TcpStream,
    process::{Child, ChildStdout, Command},
    task::JoinHandle,
    time::{sleep, timeout},
};

const DEADLINE: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(5);

fn controller_binary() -> &'static str {
    let controller = env!("CARGO_BIN_EXE_garcon-controller");
    let worker = Path::new(controller).with_file_name("garcon-executor");
    assert!(
        worker.is_file(),
        "{} is missing: build garcon-executor in this profile (the workspace test run does)",
        worker.display()
    );
    controller
}

struct Paths {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
}

impl Paths {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(root.join("home/tmp")).unwrap();
        std::fs::create_dir(&project).unwrap();
        Self {
            _temp: temp,
            root,
            project,
        }
    }

    fn command(&self, path: &str) -> Command {
        let mut command = Command::new(controller_binary());
        command
            .env_clear()
            .env("PATH", path)
            .env("HOME", self.root.join("home"))
            .env("TMPDIR", self.root.join("home/tmp"))
            .env("SHELL", "/bin/sh")
            .arg("--config-dir")
            .arg(self.root.join("config"))
            .arg("--workspace-dir")
            .arg(self.root.join("workspace"))
            .arg("--project-base-dir")
            .arg(&self.project)
            .args([
                "--bind-address",
                "127.0.0.1",
                "--port",
                "0",
                "--disable-auth",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }
}

struct Running {
    child: Child,
    pid: u32,
    address: String,
    stdout: Lines<BufReader<ChildStdout>>,
    logs: Vec<String>,
    stderr: JoinHandle<String>,
}

impl Running {
    async fn start(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut stderr = child.stderr.take().unwrap();
        let stderr = tokio::spawn(async move {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text).await;
            text
        });
        let mut logs = Vec::new();
        let address = timeout(DEADLINE, async {
            loop {
                let line = stdout.next_line().await.unwrap()?;
                let address = line
                    .split_once("Started at http://")
                    .map(|(_, rest)| rest.split(['/', ' ']).next().unwrap().to_owned());
                logs.push(line);
                if address.is_some() {
                    return address;
                }
            }
        })
        .await
        .expect("the controller did not start");
        let Some(address) = address else {
            let status = child.wait().await.unwrap();
            panic!(
                "the controller exited before it started ({status}): {logs:?} {}",
                stderr.await.unwrap()
            );
        };
        Self {
            child,
            pid,
            address,
            stdout,
            logs,
            stderr,
        }
    }

    fn worker(&self) -> u32 {
        let workers = children(self.pid);
        assert_eq!(workers.len(), 1, "{workers:?}");
        let worker = *workers.first().unwrap();
        assert_eq!(command_name(worker).as_deref(), Some("garcon-executor"));
        worker
    }

    fn signal(&self, signal: libc::c_int) {
        send_signal(self.pid as libc::pid_t, signal);
    }

    /// Waits for exit and returns the status with every log line.
    async fn exit(mut self) -> (ExitStatus, String) {
        let status = timeout(DEADLINE, self.child.wait())
            .await
            .expect("the controller did not exit")
            .unwrap();
        while let Ok(Some(line)) = self.stdout.next_line().await {
            self.logs.push(line);
        }
        let logs = format!("{}\n{}", self.logs.join("\n"), self.stderr.await.unwrap());
        (status, logs)
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let mut socket = TcpStream::connect(&self.address).await.unwrap();
        socket
            .write_all(
                format!(
                    "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    self.address,
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut reply = String::new();
        timeout(DEADLINE, socket.read_to_string(&mut reply))
            .await
            .expect("no HTTP reply")
            .unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (
            status,
            garcon_js::json::from_str(body).unwrap_or(Value::Null),
        )
    }

    async fn local(&self) -> Value {
        let (status, body) = self.request("GET", "/api/v1/executors", None).await;
        assert_eq!(status, 200, "{body}");
        let local = body["executors"][0].clone();
        assert_eq!(local["id"], "local");
        local
    }

    async fn start_shell(&self, project: &Path, command: &str) -> (String, String) {
        let chat = chat_id();
        let (status, body) = self
            .request(
                "POST",
                "/api/v1/chats/start",
                Some(json!({
                    "chatId": chat, "agentId": "shell", "model": "sh",
                    "projectPath": project, "permissionMode": "default", "thinkingMode": "none",
                    "agentSettings": {"ownerId": "shell", "schemaVersion": 1, "values": {}},
                    "origin": "interactive", "clientRequestId": uuid::Uuid::new_v4().to_string(),
                    "clientMessageId": uuid::Uuid::new_v4().to_string(), "command": command,
                })),
            )
            .await;
        assert!((200..300).contains(&status), "{status}: {body}");
        (chat, body["turnId"].as_str().unwrap().to_owned())
    }

    async fn receipt(&self, chat: &str, turn: &str) -> String {
        let (status, body) = self
            .request(
                "GET",
                &format!("/api/v1/chats/turn-receipt?chatId={chat}&turnId={turn}"),
                None,
            )
            .await;
        assert_eq!(status, 200, "{body}");
        body["state"].as_str().unwrap().to_owned()
    }

    async fn settled_receipt(&self, chat: &str, turn: &str, within: Duration) -> String {
        let started = Instant::now();
        loop {
            let state = self.receipt(chat, turn).await;
            if state != "pending" {
                return state;
            }
            assert!(started.elapsed() < within, "turn {turn} is still pending");
            sleep(Duration::from_millis(50)).await;
        }
    }
}

fn send_signal(pid: libc::pid_t, signal: libc::c_int) {
    // SAFETY: `kill` has no memory preconditions; the tests signal only processes they started.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
}

fn chat_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    (now.as_millis() * 1000 + u128::from(now.subsec_micros() % 1000)).to_string()
}

/// Every child of every thread of the process.
fn children(pid: u32) -> BTreeSet<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return BTreeSet::new();
    };
    tasks
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("children")).ok())
        .flat_map(|children| {
            children
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn command_name(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|name| name.trim_end().to_owned())
}

fn process_group(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields = stat.rsplit_once(") ").unwrap().1;
    fields.split(' ').nth(2).unwrap().parse().unwrap()
}

/// Whether the process exists and is not a zombie.
fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, fields)| !fields.starts_with('Z'))
    })
}

async fn gone_within(pid: u32, budget: Duration) {
    let started = Instant::now();
    while running(pid) {
        assert!(
            started.elapsed() < budget,
            "process {pid} survived for {budget:?}"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

async fn read_when_present(path: &Path) -> String {
    timeout(DEADLINE, async {
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.ends_with('\n')
            {
                return text;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the file was not written")
}

const SYSTEM_PATH: &str = "/usr/bin:/bin";

#[tokio::test]
async fn announces_the_listener_only_after_local_is_ready_without_searching_path() {
    let paths = Paths::new();
    let controller = Running::start(paths.command("/nonexistent")).await;
    let local = controller.local().await;
    assert_eq!(local["availability"], "ready", "{local}");
    assert_eq!(local["kind"], "local");
    assert_eq!(local["direction"], Value::Null);
    assert_eq!(local["bulk"], Value::Null);
    assert_eq!(local["lastError"], Value::Null);
    assert_eq!(local["projectBasePath"], paths.project.to_str().unwrap());
    assert!(local["instanceId"].is_string());
    let worker = controller.worker();
    assert_eq!(process_group(worker), worker);
    assert!(!paths.root.join("config/executor").exists());
    controller.signal(libc::SIGTERM);
    let (status, logs) = controller.exit().await;
    assert!(status.success(), "{logs}");
    assert!(
        logs.contains("Local executor stopped (exit status: 0)"),
        "{logs}"
    );
    assert!(!running(worker));
}

#[tokio::test]
async fn requires_its_executor_binary_unless_local_is_disabled() {
    let paths = Paths::new();
    let missing = paths.root.join("missing-executor");
    let mut command = paths.command(SYSTEM_PATH);
    command.arg("--executor-binary").arg(&missing);
    let output = timeout(DEADLINE, command.output()).await.unwrap().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        logs.contains(&format!(
            "The Local executor binary {} is unavailable",
            missing.display()
        )),
        "{logs}"
    );
    assert!(!logs.contains("Started at"), "{logs}");

    for by_flag in [true, false] {
        let mut command = paths.command(SYSTEM_PATH);
        command.arg("--executor-binary").arg(&missing);
        if by_flag {
            command.arg("--without-local-executor");
        } else {
            command.env("GARCON_LOCAL_EXECUTOR", "false");
        }
        let controller = Running::start(command).await;
        let local = controller.local().await;
        assert_eq!(local["availability"], "offline", "{local}");
        assert_eq!(
            local["lastError"],
            json!({"code": "UNAVAILABLE", "message": "Local executor is unavailable"})
        );
        assert!(children(controller.pid).is_empty());
        controller.signal(libc::SIGTERM);
        let (status, logs) = controller.exit().await;
        assert!(status.success(), "{logs}");
    }
}

#[tokio::test]
async fn the_with_flag_overrides_a_disabled_environment_and_conflicts_fail_startup() {
    let paths = Paths::new();
    let mut command = paths.command(SYSTEM_PATH);
    command
        .env("GARCON_LOCAL_EXECUTOR", "false")
        .arg("--with-local-executor");
    let controller = Running::start(command).await;
    assert_eq!(controller.local().await["availability"], "ready");
    controller.worker();
    controller.signal(libc::SIGTERM);
    let (status, logs) = controller.exit().await;
    assert!(status.success(), "{logs}");

    for (configure, message) in [
        (
            (|command: &mut Command| {
                command.args(["--with-local-executor", "--without-local-executor"]);
            }) as fn(&mut Command),
            "Choose only one of --with-local-executor or --without-local-executor.",
        ),
        (
            |command: &mut Command| {
                command.env("GARCON_LOCAL_EXECUTOR", "sometimes");
            },
            "Invalid GARCON_LOCAL_EXECUTOR value: sometimes. Must be a boolean-like value.",
        ),
    ] {
        let mut command = paths.command(SYSTEM_PATH);
        configure(&mut command);
        let output = timeout(DEADLINE, command.output()).await.unwrap().unwrap();
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(1), "{logs}");
        assert!(logs.contains(message), "{logs}");
    }
}

#[tokio::test]
async fn warns_about_the_retired_executor_config_and_refuses_unknown_options() {
    let paths = Paths::new();
    let mut command = paths.command(SYSTEM_PATH);
    command.env("GARCON_AGENT_EXECUTOR_CONFIG", "retired-config");
    let controller = Running::start(command).await;
    assert_eq!(controller.local().await["availability"], "ready");
    controller.signal(libc::SIGTERM);
    let (status, logs) = controller.exit().await;
    assert!(status.success(), "{logs}");
    assert!(
        logs.contains("GARCON_AGENT_EXECUTOR_CONFIG is ignored; configure executors in the app."),
        "{logs}"
    );

    let mut command = paths.command(SYSTEM_PATH);
    command.arg("--rollback-carryover-migration");
    let output = timeout(DEADLINE, command.output()).await.unwrap().unwrap();
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(1), "{logs}");
    assert!(
        logs.contains("Unknown option: --rollback-carryover-migration. Use --help for usage."),
        "{logs}"
    );
    assert!(!logs.contains("Started at"), "{logs}");
}

#[tokio::test]
async fn settles_a_running_turn_and_respawns_when_the_worker_is_killed() {
    let paths = Paths::new();
    let controller = Running::start(paths.command(SYSTEM_PATH)).await;
    let worker = controller.worker();
    let instance = controller.local().await["instanceId"].clone();
    let (chat, turn) = controller
        .start_shell(&paths.project, "echo started > held; sleep 30")
        .await;
    read_when_present(&paths.project.join("held")).await;
    assert_eq!(controller.receipt(&chat, &turn).await, "pending");
    send_signal(worker as libc::pid_t, libc::SIGKILL);
    let settled = Instant::now();
    let state = controller.settled_receipt(&chat, &turn, SETTLE).await;
    assert!(
        matches!(state.as_str(), "failed" | "interrupted"),
        "{state}"
    );
    assert!(settled.elapsed() < SETTLE);
    let respawned = timeout(DEADLINE, async {
        loop {
            let local = controller.local().await;
            if local["availability"] == "ready" && local["instanceId"] != instance {
                return local;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Local did not return");
    assert_eq!(respawned["bulk"], Value::Null);
    assert_ne!(controller.worker(), worker);
    let (chat, next) = controller
        .start_shell(&paths.project, "echo respawned")
        .await;
    assert_eq!(
        controller.settled_receipt(&chat, &next, DEADLINE).await,
        "completed"
    );
    controller.signal(libc::SIGTERM);
    let (status, logs) = controller.exit().await;
    assert!(status.success(), "{logs}");
    assert!(
        logs.contains("The Local executor exited unexpectedly (signal: 9 (SIGKILL))"),
        "{logs}"
    );
}

#[tokio::test]
async fn ctrl_c_reaches_only_the_controller_which_stops_the_worker_in_order() {
    let paths = Paths::new();
    let mut command = paths.command(SYSTEM_PATH);
    // A terminal delivers Ctrl-C to the controller's whole process group.
    command.process_group(0);
    let controller = Running::start(command).await;
    let worker = controller.worker();
    assert_ne!(process_group(worker), process_group(controller.pid));
    let (_chat, _turn) = controller
        .start_shell(&paths.project, "echo started > held; sleep 30")
        .await;
    read_when_present(&paths.project.join("held")).await;
    // The controller leads a process group of its own.
    send_signal(-(controller.pid as libc::pid_t), libc::SIGINT);
    let (status, logs) = controller.exit().await;
    assert!(status.success(), "{logs}");
    assert!(
        logs.contains("Local executor stopped (exit status: 0)"),
        "{logs}"
    );
    assert!(!logs.contains("exited unexpectedly"), "{logs}");
    assert!(!running(worker));
}

#[tokio::test]
async fn killing_the_controller_stops_the_worker_and_its_shell_process_groups() {
    let paths = Paths::new();
    let controller = Running::start(paths.command(SYSTEM_PATH)).await;
    let worker = controller.worker();
    controller
        .start_shell(&paths.project, "sleep 30 & echo $! > sleeper.pid; wait")
        .await;
    let sleeper: u32 = read_when_present(&paths.project.join("sleeper.pid"))
        .await
        .trim()
        .parse()
        .unwrap();
    assert!(running(sleeper));
    controller.signal(libc::SIGKILL);
    let (status, _) = controller.exit().await;
    assert!(!status.success());
    gone_within(worker, SETTLE).await;
    gone_within(sleeper, SETTLE).await;
}

#[tokio::test]
async fn hangup_and_quit_stop_the_managed_worker_and_reap_its_provider_children() {
    garcon_cases::shutdown_process::assert_signal_shutdown(
        controller_binary(),
        "controller-with-local",
    )
    .await;
}
