use std::time::Duration;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::Command,
    time::timeout,
};

use super::*;

async fn with_controller(check: impl AsyncFnOnce(&Controller, &Path)) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let base = root.path().join("base");
            std::fs::create_dir(&base).unwrap();
            let mut config = config(root.path());
            config.project_base_path = base.to_str().unwrap().to_owned();
            config.auth_disabled = true;
            let local = Executor::start(ExecutorOptions {
                executor_id: LOCAL_EXECUTOR_ID.into(),
                project_base_path: config.project_base_path.clone(),
                terminal_runtime_id: None,
                user_shell: None,
                child_environment: None,
                integrations: None,
            })
            .await
            .unwrap();
            let controller = Controller::start(config, local.api()).await.unwrap();
            check(&controller, &base).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn validate(controller: &Controller, path: &Path) -> (u16, Value) {
    use url::form_urlencoded::Serializer;

    let query = Serializer::new(String::new())
        .append_pair("path", path.to_str().unwrap())
        .finish();
    let addr = ([127, 0, 0, 1], controller.address.port());
    let request = format!(
        "GET /api/v1/chats/validate-start?{query} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    );
    let reply = timeout(Duration::from_secs(10), async {
        let mut socket = TcpStream::connect(std::net::SocketAddr::from(addr))
            .await
            .unwrap();
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        reply
    })
    .await
    .unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, garcon_js::json::from_str(body).unwrap())
}

async fn init_repo(path: &Path) {
    std::fs::create_dir(path).unwrap();
    let output = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(path)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn inspects_exact_spaced_paths_rather_than_a_missing_or_non_git_sibling() {
    with_controller(async |controller, base| {
        let spaced = base.join("repository ");
        let plain = base.join("repository");
        init_repo(&spaced).await;
        assert_eq!(
            validate(controller, &spaced).await,
            (200, json!({"valid":true,"isGitRepo":true}))
        );
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(
            validate(controller, &spaced).await,
            (200, json!({"valid":true,"isGitRepo":true}))
        );
        assert_eq!(
            validate(controller, &plain).await,
            (200, json!({"valid":true,"isGitRepo":false}))
        );
        let (status, body) = validate(controller, Path::new("   ")).await;
        assert_eq!(status, 400);
        assert_eq!(body["valid"], false);
        assert_eq!(body["errorCode"], "path_required");
    })
    .await;
}

#[tokio::test]
async fn returns_outside_base_dir_before_existence_checks() {
    with_controller(async |controller, base| {
        let missing = base.parent().unwrap().join("outside-missing");
        assert_eq!(validate(controller,&missing).await,(200,json!({
            "success":false,"valid":false,"error":"Path is outside the allowed base directory",
            "errorCode":"outside_base_dir","retryable":false,
        })));
    }).await;
}

#[tokio::test]
async fn returns_valid_true_and_is_git_repo_false_for_plain_directories() {
    with_controller(async |controller, base| {
        let plain = base.join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(
            validate(controller, &plain).await,
            (200, json!({"valid":true,"isGitRepo":false}))
        );
    })
    .await;
}
