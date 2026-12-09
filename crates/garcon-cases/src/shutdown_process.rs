use std::{fs, os::unix::fs::FileTypeExt, path::Path, process::Stdio, time::Duration};

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::Command,
    time::timeout,
};

const SIGN_IN_URL: &str = "https://example.test/authorize/synthetic-login";
const LOCK: &str = ".garcon-workspace.lock";

struct LoginProcess(std::path::PathBuf);

impl LoginProcess {
    fn pid(&self) -> Option<String> {
        let pid = fs::read_to_string(&self.0)
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()?;
        (pid > 1).then(|| pid.to_string())
    }

    fn is_running(&self) -> bool {
        self.pid().is_some_and(|pid| {
            std::process::Command::new("kill")
                .args(["-0", &pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        })
    }
}

impl Drop for LoginProcess {
    fn drop(&mut self) {
        if let Some(pid) = self.pid().filter(|_| self.is_running()) {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid])
                .status();
        }
    }
}

async fn launch_login(address: &str) {
    let mut connection = TcpStream::connect(address).await.unwrap();
    let body = r#"{"agentId":"claude","executorId":"local"}"#;
    connection
        .write_all(
            format!(
                "POST /api/v1/agents/auth/login HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut reply = String::new();
    connection.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
    assert!(reply.contains(SIGN_IN_URL), "{reply}");
}

#[expect(
    clippy::disallowed_methods,
    reason = "Native process readiness emits JSON without JavaScript-specific values"
)]
async fn shutdown(
    binary: &str,
    role: &str,
    signal: &str,
    activate_worker: Option<&impl AsyncFn(&Path, &str)>,
) {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config");
    let workspace = home.path().join("workspace");
    let worker = role == "executor";
    let data = if worker {
        config.join("executor")
    } else {
        config.clone()
    };
    let endpoint = data.join(".ipc/cli.sock");
    let predecessor = data.join("runtime.json");
    let mut leases = vec![data.join(LOCK)];
    if !worker {
        leases.push(workspace.join(LOCK));
    }

    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", std::env::var_os("PATH").unwrap())
        .arg("--config-dir")
        .arg(&config)
        .arg("--project-base-dir")
        .arg(home.path())
        .args(["--bind-address", "0.0.0.0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if worker {
        command.args(["--listen", "0", "--no-tls"]);
    } else {
        command
            .arg("--workspace-dir")
            .arg(&workspace)
            .args(["--port", "0", "--disable-auth"]);
    }
    if role == "controller" {
        command.arg("--without-local-executor");
    }
    let pid_file = home.path().join("login.pid");
    let login = (role == "controller-with-local" || activate_worker.is_some())
        .then(|| LoginProcess(pid_file.clone()));
    if login.is_some() {
        let login = home.path().join("claude");
        crate::fixtures::write_executable(
            &login,
            format!(
                "#!/bin/sh\n[ \"$*\" = 'auth login' ] || exit 2\nprintf '%s\\n' \"$$\" > \"$GARCON_FIXTURE_LOGIN_PID\"\nprintf '%s\\n' '{SIGN_IN_URL}'\nexec sleep 120\n"
            ),
            0o700,
        )
        .unwrap();
        command
            .env("CLAUDE_BINARY", login)
            .env("GARCON_FIXTURE_LOGIN_PID", &pid_file);
    }

    let mut child = command.spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stderr = child.stderr.take().unwrap();
    let stderr = tokio::spawn(async move {
        let mut logs = String::new();
        stderr.read_to_string(&mut logs).await.unwrap();
        logs
    });
    let mut logs = Vec::new();
    let address = loop {
        let line = stdout.next_line().await.unwrap();
        let Some(line) = line else {
            panic!(
                "{role} exited before readiness: {logs:?} {}",
                stderr.await.unwrap()
            );
        };
        let address = if worker {
            let event: Value = serde_json::from_str(&line).unwrap();
            (event["type"] == "executor-listening")
                .then(|| event["url"].as_str().unwrap().to_owned())
        } else {
            line.strip_prefix("[server] Started at ")
                .and_then(|address| address.split_whitespace().next())
                .map(str::to_owned)
        };
        logs.push(line);
        if let Some(address) = address {
            let expected = if worker {
                "ws://0.0.0.0:"
            } else {
                "http://0.0.0.0:"
            };
            let port = address
                .strip_prefix(expected)
                .unwrap()
                .split('/')
                .next()
                .unwrap();
            break format!("127.0.0.1:{port}");
        }
    };
    assert!(fs::metadata(&endpoint).unwrap().file_type().is_socket());
    assert!(!predecessor.exists());
    for lease in &leases {
        assert!(lease.is_dir(), "{lease:?}");
    }
    let mut connection = TcpStream::connect(&address).await.unwrap();
    if let Some(activate) = activate_worker {
        activate(&data, &address).await;
    } else if role == "controller-with-local" {
        launch_login(&address).await;
    }
    if let Some(login) = &login {
        assert!(
            login.is_running(),
            "{role} did not start the provider fixture"
        );
    }

    assert!(
        Command::new("kill")
            .args([signal, &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    let status = child.wait().await.unwrap();
    while let Some(line) = stdout.next_line().await.unwrap() {
        logs.push(line);
    }
    assert!(
        status.success(),
        "{role} {signal}: {logs:?} {}",
        stderr.await.unwrap()
    );
    if worker {
        for line in logs {
            assert!(serde_json::from_str::<Value>(&line).is_ok(), "{line}");
        }
    } else {
        assert_eq!(
            logs.iter()
                .filter(|line| line.as_str() == "[server] server: shutting down...")
                .count(),
            1
        );
    }
    for path in leases.into_iter().chain([endpoint, predecessor]) {
        assert_eq!(
            fs::metadata(&path).unwrap_err().kind(),
            std::io::ErrorKind::NotFound,
            "{path:?}"
        );
    }
    let mut byte = [0; 1];
    let eof = connection.read(&mut byte).await;
    assert!(
        matches!(eof, Ok(0))
            || eof.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset)
    );
    if let Some(login) = login {
        assert!(
            !login.is_running(),
            "{role} did not reap the provider fixture"
        );
    }
}

/// `controller` runs without Local (ADR-030); `controller-with-local` runs its
/// managed Local worker, which must reap a provider child it started.
pub async fn assert_signal_shutdown(binary: &str, role: &str) {
    assert!(matches!(
        role,
        "controller" | "controller-with-local" | "executor"
    ));
    signal_shutdown(
        binary,
        role,
        None::<&fn(&Path, &str) -> std::future::Ready<()>>,
    )
    .await;
}

/// A standalone worker that `activate` drives to start a provider child.
pub async fn assert_worker_signal_shutdown(binary: &str, activate: impl AsyncFn(&Path, &str)) {
    signal_shutdown(binary, "executor", Some(&activate)).await;
}

async fn signal_shutdown(binary: &str, role: &str, activate: Option<&impl AsyncFn(&Path, &str)>) {
    for signal in ["-HUP", "-QUIT"] {
        timeout(
            Duration::from_secs(15),
            shutdown(binary, role, signal, activate),
        )
        .await
        .unwrap_or_else(|_| panic!("{role} did not complete orderly shutdown on {signal}"));
    }
}
