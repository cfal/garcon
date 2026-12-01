//! A planted route panic through the real binary answers the original's 500
//! and leaves both the connection and the listener serving.
#![cfg(unix)]

use std::{process::Stdio, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{
    Request,
    client::conn::http1::{SendRequest, handshake},
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpStream,
    process::Command,
};

async fn connect(port: u16) -> SendRequest<Empty<Bytes>> {
    let socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (sender, connection) = handshake(TokioIo::new(socket)).await.unwrap();
    tokio::spawn(connection);
    sender
}

async fn auth_status(connection: &mut SendRequest<Empty<Bytes>>) -> (u16, Value) {
    connection.ready().await.unwrap();
    let request = Request::get("/api/v1/auth/status")
        .header("host", "localhost")
        .body(Empty::new())
        .unwrap();
    let response = connection.send_request(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, garcon_js::json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn a_route_panic_answers_500_on_the_same_connection_and_keeps_serving() {
    let root = tempfile::tempdir().unwrap();
    for directory in ["config", "workspace", "project", "home"] {
        std::fs::create_dir_all(root.path().join(directory)).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_garcon-server"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root.path().join("home"))
        .env(
            "GARCON_WEB_BUILD_DIR",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../parity/fixtures/web-build"),
        )
        .env("GARCON_RS_TEST_PANIC_SITE", "http.route.auth_status:1")
        .args(["--port", "0", "--bind-address", "0.0.0.0", "--disable-auth"])
        .arg("--config-dir")
        .arg(root.path().join("config"))
        .arg("--workspace-dir")
        .arg(root.path().join("workspace"))
        .arg("--project-base-dir")
        .arg(root.path().join("project"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut errors = child.stderr.take().unwrap();
    let errors = tokio::spawn(async move {
        let mut text = String::new();
        errors.read_to_string(&mut text).await.unwrap();
        text
    });
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut output = String::new();
    let port = loop {
        let start = output.len();
        assert_ne!(
            stdout.read_line(&mut output).await.unwrap(),
            0,
            "controller exited: {output}"
        );
        if let Some((_, address)) = output[start..].split_once("Started at ") {
            break url::Url::parse(address.trim()).unwrap().port().unwrap();
        }
    };
    tokio::spawn(async move { tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await });

    let mut connection = connect(port).await;
    assert_eq!(
        auth_status(&mut connection).await,
        (
            500,
            json!({
                "success": false,
                "error": "Internal server error",
                "errorCode": "INTERNAL_ERROR",
                "retryable": true,
            })
        ),
    );
    let (status, reply) = auth_status(&mut connection).await;
    assert_eq!(
        (status, &reply["authDisabled"]),
        (200, &json!(true)),
        "{reply}"
    );
    let (status, reply) = auth_status(&mut connect(port).await).await;
    assert_eq!(status, 200, "{reply}");
    drop(connection);

    let pid = i32::try_from(child.id().unwrap()).unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let exit = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("SIGTERM shuts the server down")
        .unwrap();
    let errors = errors.await.unwrap();
    assert!(exit.success(), "{exit:?}: {errors}");
    assert_eq!(
        errors.matches("Unhandled route error").count(),
        1,
        "{errors}"
    );
    assert_eq!(
        errors
            .matches(
                "[lib:http-route] Unhandled route error: http.request panicked: test fault at http.route.auth_status"
            )
            .count(),
        1,
        "{errors}"
    );
}
