use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::{fs, process::Command};

use super::*;

struct Fixture {
    server: Controller,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with_saved_model(None, None).await
    }

    async fn start_with_saved_model(agent: Option<&str>, executor_binary: Option<String>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut config = config(root.path());
        config.auth_disabled = true;
        if executor_binary.is_some() {
            config.executor_binary = executor_binary.map(Into::into);
        }
        if let Some(agent) = agent {
            let workspace = Path::new(&config.workspace_dir);
            fs::create_dir_all(workspace).await.unwrap();
            garcon_controller::workspace_version::open_workspace(workspace)
                .await
                .unwrap();
            let settings = garcon_stores::settings::SettingsStore::open(
                &config.workspace_dir.to_string_lossy(),
                Default::default(),
            )
            .await
            .unwrap();
            settings
                .set_ui_settings(
                    json!({"commitMessage":{"agentId":agent,"model":"unused-model"}})
                        .as_object()
                        .unwrap(),
                )
                .await
                .unwrap();
        }
        let server = start_controller(config).await;
        Self { server, root }
    }

    async fn post(&self, path: &str, input: Value) -> (u16, HeaderMap, Value) {
        timeout(Duration::from_secs(10), async {
            let conn = TcpStream::connect(SocketAddr::from((
                [127, 0, 0, 1],
                self.server.address.port(),
            )))
            .await
            .unwrap();
            let (mut send, connection) = http1::handshake(TokioIo::new(conn)).await.unwrap();
            let connection = tokio::task::spawn_local(connection);
            let response = send
                .send_request(
                    Request::post(format!("/api/v1/git/{path}"))
                        .header("Host", "localhost")
                        .header("Content-Type", "application/json")
                        .header("Connection", "close")
                        .body(Full::new(Bytes::from(input.to_string())))
                        .unwrap(),
                )
                .await
                .unwrap();
            let (head, body) = response.into_parts();
            let body = body.collect().await.unwrap().to_bytes();
            connection.await.unwrap().unwrap();
            (
                head.status.as_u16(),
                head.headers,
                garcon_js::json::from_slice(&body).unwrap(),
            )
        })
        .await
        .expect("Git HTTP response")
    }

    async fn repository(&self) -> String {
        let project = self.root.path().join("repo");
        fs::create_dir(&project).await.unwrap();
        git(&project, &["init", "-b", "main"]).await;
        fs::canonicalize(&project)
            .await
            .unwrap()
            .to_str()
            .unwrap()
            .into()
    }

    async fn committed_pair(&self) -> String {
        let project = self.repository().await;
        let path = Path::new(&project);
        fs::write(path.join("a.txt"), "one\n").await.unwrap();
        git(path, &["add", "a.txt"]).await;
        git(path, &["commit", "-m", "initial"]).await;
        fs::write(path.join("a.txt"), "one\ntwo\n").await.unwrap();
        git(path, &["commit", "-am", "change"]).await;
        project
    }

    async fn load_a_txt(&self, project: &str, snapshot: &Value) -> (u16, HeaderMap, Value) {
        self.post("review-documents/files", json!({
            "project": project,
            "document": {"executorId": snapshot["executorId"], "instanceId": snapshot["instanceId"], "documentId": snapshot["documentId"]},
            "files": ["a.txt"], "purpose": "visible",
        })).await
    }
}

async fn git(project: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(project)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Synthetic Author",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_timed_phases(headers: HeaderMap, phases: &[&str]) {
    let timing = headers["server-timing"].to_str().unwrap();
    for phase in phases {
        assert!(timing.contains(&format!("{phase};dur=")), "{timing}");
    }
}

#[tokio::test]
async fn returns_403_when_project_is_outside_the_configured_base() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let other = tempfile::tempdir().unwrap();
            let (status, _, body) = f
                .post(
                    "workbench/snapshot",
                    json!({
                        "project": other.path(), "mode": "working", "context": 5,
                    }),
                )
                .await;
            assert_eq!(status, 403);
            assert_eq!(body["errorCode"], "GIT_OUTSIDE_BASE");
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn successful_snapshot_and_fingerprint_keep_their_timed_http_responses() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let project = f.repository().await;
            let (status, headers, snapshot) = f
                .post("workbench/snapshot", json!({
                    "project": project, "mode": "working", "context": 5, "bodyCandidateCount": 8,
                }))
                .await;
            assert_eq!(status, 200, "{snapshot}");
            assert_eq!(snapshot["status"], "ready");
            assert_eq!(snapshot["tree"]["statsState"], "loaded");
            assert!(snapshot.to_string().len() < 128 * 1024);
            assert_timed_phases(headers, &["summary-git", "serialize"]);
            let (status, headers, fingerprint) = f
                .post("working-tree/fingerprint", json!({"project": project}))
                .await;
            assert_eq!(status, 200, "{fingerprint}");
            assert_eq!(fingerprint["status"], "ready");
            assert!(
                fingerprint["fingerprint"]
                    .as_str()
                    .unwrap()
                    .starts_with("v1:")
            );
            assert_timed_phases(headers, &["git", "serialize"]);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_typed_non_repository_responses() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let project = fs::canonicalize(f.root.path()).await.unwrap();
            let (status, _, body) = f
                .post("working-tree/fingerprint", json!({"project": project}))
                .await;
            assert_eq!(status, 200);
            assert_eq!(body["status"], "not-git-repository");
            assert_eq!(body["project"], project.to_str().unwrap());
            assert_eq!(body.get("fingerprint"), Some(&Value::Null));
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_structured_snapshot_and_file_bodies_for_a_commit() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let project = f.committed_pair().await;
            let (status, headers, snapshot) = f
                .post(
                    "history/commit/snapshot",
                    json!({
                        "project": project, "commit": "HEAD", "context": 5, "bodyCandidateCount": 8,
                    }),
                )
                .await;
            assert_eq!(status, 200, "{snapshot}");
            assert_eq!(snapshot["status"], "ready");
            assert_eq!(snapshot["files"][0]["path"], "a.txt");
            assert_eq!(snapshot["files"][0]["bodyState"], "unloaded");
            assert_timed_phases(headers, &["summary-git", "document-register"]);
            let (status, headers, body) = f.load_a_txt(&project, &snapshot).await;
            assert_eq!(status, 200);
            assert_eq!(body["status"], "ready");
            let file = &body["files"]["a.txt"];
            assert_eq!(
                file["bodyFingerprint"],
                snapshot["files"][0]["bodyFingerprint"]
            );
            assert!(file["patch"].as_str().unwrap().contains("+two"));
            assert!(file.get("rows").is_none());
            assert_timed_phases(headers, &["body-git", "body-split", "patch-scan"]);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_a_typed_snapshot_and_lazy_body_response() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let project = f.committed_pair().await;
            let (status, _, snapshot) = f
                .post(
                    "comparisons/snapshot",
                    json!({
                        "project": project, "from": {"kind":"revision","revision":"HEAD~1"},
                        "to": {"kind":"revision","revision":"HEAD"}, "mode":"direct",
                    }),
                )
                .await;
            assert_eq!(status, 200, "{snapshot}");
            assert_eq!(snapshot["status"], "ready");
            assert_eq!(snapshot["mode"], "direct");
            let (status, _, bodies) = f.load_a_txt(&project, &snapshot).await;
            assert_eq!(status, 200, "{bodies}");
            assert_eq!(bodies["status"], "ready");
            let file = &bodies["files"]["a.txt"];
            assert_eq!(file["bodyState"], "loaded");
            assert!(file["renderedRowCount"].as_u64().unwrap() > 0);
            assert!(file["patchBytes"].as_u64().unwrap() > 0);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn returns_403_when_worktree_path_is_outside_the_configured_base() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let outside = tempfile::tempdir().unwrap();
            let (status, _, body) = f
                .post(
                    "worktrees/create",
                    json!({
                        "project": f.root.path(), "worktreePath": outside.path(),
                    }),
                )
                .await;
            assert_eq!(status, 403);
            assert_eq!(body["errorCode"], "GIT_OUTSIDE_BASE");
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn returns_typed_error_code_when_no_staged_changes_are_found() {
    LocalSet::new()
        .run_until(async {
            // Credentials are released only to a starting agent, so an empty
            // selection must fail before the managed worker launches Claude.
            let worker = tempfile::tempdir().unwrap();
            let launched = worker.path().join("claude-launched");
            let claude = worker.path().join("claude");
            garcon_cases::fixtures::write_executable(
                &claude,
                format!(
                    "#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n",
                    launched.display()
                ),
                0o700,
            )
            .unwrap();
            let executor = crate::managed_local::executor_with_environment(
                worker.path(),
                &[
                    ("HOME".into(), worker.path().into()),
                    ("PATH".into(), std::env::var_os("PATH").unwrap()),
                    ("CLAUDE_BINARY".into(), claude.into_os_string()),
                    (
                        "CLAUDE_CONFIG_DIR".into(),
                        worker.path().join("claude-config").into_os_string(),
                    ),
                ],
            );
            let f = Fixture::start_with_saved_model(
                Some("claude"),
                Some(executor.to_str().unwrap().into()),
            )
            .await;
            let (status, _, body) = f
                .post(
                    "generate-commit-message",
                    json!({
                        "project": f.root.path(), "files": ["a.ts"], "agentId":"claude",
                    }),
                )
                .await;
            assert_eq!(status, 400, "{body}");
            assert_eq!(body["errorCode"], "commit_message_no_staged_files");
            f.server.shutdown().await.unwrap();
            assert!(
                !launched.exists(),
                "Claude launched: {}",
                fs::read_to_string(&launched).await.unwrap_or_default()
            );
        })
        .await;
}
