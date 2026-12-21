#![cfg(unix)]

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn public_worker_loads_tls_files_and_serves_https_without_disclosing_secrets() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path();
    let key = config.join("key.pem");
    let cert = config.join("cert.pem");
    let output = Command::new("openssl")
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
            "subjectAltName=IP:127.0.0.1",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let worker_command = |private_key: &std::path::Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_garcon-executor"));
        command
            .args(["--listen", "0", "--bind-address", "0.0.0.0", "--config-dir"])
            .arg(config)
            .arg("--project-base-dir")
            .arg(config)
            .arg("--tls-cert")
            .arg(&cert)
            .arg("--tls-private-key")
            .arg(private_key)
            .env_remove("GARCON_CONTROLLER_URL")
            .env_remove("GARCON_EXECUTOR_ADVERTISE_URL")
            .kill_on_drop(true);
        command
    };
    let bad_pair = timeout(Duration::from_secs(10), worker_command(&cert).output())
        .await
        .unwrap()
        .unwrap();
    assert!(!bad_pair.status.success());
    assert!(String::from_utf8_lossy(&bad_pair.stderr).contains("valid TLS"));
    let mut worker = worker_command(&key)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(15), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("worker listening frame");
    let frame: serde_json::Value = garcon_js::json::from_str(&line).unwrap();
    assert_eq!(frame["type"], "executor-listening");
    assert!(frame.get("connectionUrl").is_none());
    let address = frame["url"].as_str().unwrap();
    assert!(address.starts_with("wss://0.0.0.0:"), "{address}");
    assert!(!address.contains('#'));
    assert!(!line.contains("PRIVATE KEY"));
    let credentials = tokio::fs::read(config.join("executor/executor-secret.json"))
        .await
        .unwrap();
    let credentials: serde_json::Value = garcon_js::json::from_slice(&credentials).unwrap();
    assert!(!line.contains(credentials["secret"].as_str().unwrap()));

    let https = address.replacen("wss://0.0.0.0:", "https://127.0.0.1:", 1);
    let probe = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/tls-listener.ts"
        ))
        .arg(&https)
        .arg(&cert)
        .kill_on_drop(true)
        .output();
    let output = timeout(Duration::from_secs(10), probe)
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    worker.kill().await.unwrap();
}
