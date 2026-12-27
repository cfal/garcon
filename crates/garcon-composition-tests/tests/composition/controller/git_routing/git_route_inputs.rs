use std::os::unix::fs::symlink;

use garcon_contract::{
    git::{GitMethod, ProjectOptions},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionStageHunkOptions, ExecutionStageSelectionOptions, GIT_MAX_REQUEST_BYTES,
        GIT_MAX_REQUEST_PATHS, GitExecutorScope,
    },
    git_request_validation::validate_git_request,
};
use garcon_interface::git::ExecutionGitService;
use garcon_runtime::git::runtime::{GitRuntime, GitRuntimeOptions};
use serde_json::json;

use super::*;

impl Fixture {
    async fn post(&self, operation: &str, fields: Value) -> (u16, Value) {
        let mut input = json!({"project":self.project});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let encoded = input.to_string();
        let address = SocketAddr::from(([127, 0, 0, 1], self.server.address.port()));
        let wire = timeout(Duration::from_secs(30), async {
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket.write_all(format!(
                "POST /api/v1/git/{operation} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                encoded.len()
            ).as_bytes()).await.unwrap();
            socket.write_all(encoded.as_bytes()).await.unwrap();
            let mut wire = String::new();
            socket.read_to_string(&mut wire).await.unwrap();
            wire
        }).await.unwrap();
        let (header, body) = wire.split_once("\r\n\r\n").unwrap();
        (
            header
                .split_ascii_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .unwrap(),
            garcon_js::json::from_str(body).unwrap(),
        )
    }

    async fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.project)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    async fn author(&self) {
        self.git(&["config", "user.name", "Synthetic Author"]).await;
        self.git(&["config", "user.email", "test@example.invalid"])
            .await;
    }
}

#[tokio::test]
async fn accepts_a_6000_path_s_without_dropping_any_paths() {
    LocalSet::new()
        .run_until(async {
            let f =
                Fixture::start_with_idle("none", true, std::time::Duration::from_secs(35)).await;
            f.author().await;
            let tail = "x".repeat(29);
            let files: Vec<_> = (0..6000)
                .map(|i| format!("file-{i:06}-{tail}.txt"))
                .collect();
            assert!(files.iter().all(|file| file.len() == 45));
            for group in files.chunks(32) {
                futures::future::join_all(
                    group
                        .iter()
                        .map(|file| fs::write(f.project.join(file), "synthetic\n")),
                )
                .await
                .into_iter()
                .for_each(|write| write.unwrap());
            }
            let (status, body) = f
                .post("stage-paths", json!({"paths":files,"mode":"stage"}))
                .await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["success"], true);
            let listing = f.git(&["ls-files", "-z"]).await;
            assert_eq!(listing.split_terminator('\0').collect::<Vec<_>>(), files);
            f.git(&["reset", "HEAD", "--"]).await;
            let (status, body) = f
                .post(
                    "commit",
                    json!({"files":files,"message":"Selected synthetic files"}),
                )
                .await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["success"], true);
            let listing = f.git(&["ls-tree", "-r", "--name-only", "-z", "HEAD"]).await;
            assert_eq!(listing.split_terminator('\0').collect::<Vec<_>>(), files);
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn large_valid_selections_use_the_status_path_ceiling_and_return_typed_size_errors() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            let files: Vec<_> = (0..12_000).map(|i| format!("file-{i}.txt")).collect();
            validate_git_request(
                GitMethod::Commit,
                &json!({"projectPath":f.project,"files":files,"message":"Synthetic"}),
            )
            .unwrap();
            for paths in [
                vec!["x".to_owned(); GIT_MAX_REQUEST_PATHS + 1],
                vec!["x".repeat(3000); 2000],
            ] {
                let (status, body) = f
                    .post("stage-paths", json!({"paths":paths,"mode":"stage"}))
                    .await;
                assert_eq!(status, 413, "{body}");
                assert_eq!(body["errorCode"], "GIT_REQUEST_TOO_LARGE");
            }
            const {
                assert!(GIT_MAX_REQUEST_BYTES < 16 * 1024 * 1024);
            }
            assert!(f.git(&["ls-files"]).await.is_empty());
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn missing_project_reads_preserve_not_repository_results_s() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            let root = f._root.path();
            fs::write(root.join("file"), "synthetic").await.unwrap();
            symlink("missing-target", root.join("dangling")).unwrap();
            for project in [
                root.join("missing"),
                root.join("file/nested"),
                root.join("dangling"),
            ] {
                for operation in [
                    "quick-summary",
                    "working-tree/fingerprint",
                    "workbench/snapshot",
                ] {
                    let mut input = json!({"project":project});
                    if operation == "workbench/snapshot" {
                        input["mode"] = json!("working");
                        input["context"] = json!(2);
                    }
                    let (status, body) = f.post(operation, input).await;
                    assert_eq!(status, 200, "{operation} {body}");
                    assert_eq!(body["status"], "not-git-repository", "{operation}");
                }
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn missing_status_is_a_typed_client_error_without_filesystem_diagnostics() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            let root = f._root.path();
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("project", root.join("missing").to_str().unwrap())
                .finish();
            let (status, body) = get_json(
                ([127, 0, 0, 1], f.server.address.port()).into(),
                &format!("/api/v1/git/status?{query}"),
                Duration::from_secs(5),
            )
            .await;
            assert_eq!(status, 400, "{body}");
            assert_eq!(body["errorCode"], "GIT_NOT_REPO");
            assert!(
                !body["error"]
                    .as_str()
                    .unwrap()
                    .contains(root.to_str().unwrap())
            );
            f.server.shutdown().await.unwrap();
        })
        .await;
}

fn runtime(base: &Path) -> GitRuntime {
    GitRuntime::new(GitRuntimeOptions {
        protected_roots: Default::default(),
        scope: GitExecutorScope {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            instance_id: "synthetic-runtime".into(),
        },
        project_base_path: base.to_str().unwrap().into(),
        child_environment: None,
        review_registry: None,
        assert_available: None,
    })
}

#[tokio::test]
async fn a_missing_child_of_an_escaping_symlink_never_bypasses_the_executor_boundary() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            let root = f._root.path();
            fs::write(root.join("outside-file"), "synthetic")
                .await
                .unwrap();
            let restricted = runtime(&f.project);
            for (name, destination) in [
                ("directory-link", root.to_path_buf()),
                ("file-link", root.join("outside-file")),
            ] {
                symlink(destination, f.project.join(name)).unwrap();
                let error = restricted
                    .get_quick_summary(
                        ProjectOptions {
                            project_path: f
                                .project
                                .join(name)
                                .join("missing-child")
                                .to_str()
                                .unwrap()
                                .into(),
                        },
                        None,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.downcast_ref::<GitServiceError>().unwrap().code,
                    GitServiceErrorCode::GIT_OUTSIDE_BASE
                );
            }
            restricted.dispose();
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_invalid_base_beneath_a_regular_file_fails_instead_of_exhausting_admission() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("file");
            fs::write(&file, "synthetic").await.unwrap();
            let base = file.join("base");
            let git = runtime(&base);
            let project = base.join("project").to_str().unwrap().to_owned();
            timeout(Duration::from_secs(5), async {
                for _ in 0..9 {
                    let error = git
                        .get_status(
                            ProjectOptions {
                                project_path: project.clone(),
                            },
                            None,
                        )
                        .await
                        .unwrap_err();
                    let error = error.downcast_ref::<GitServiceError>().unwrap();
                    assert_eq!(error.code, GitServiceErrorCode::GIT_INVALID_INPUT);
                    assert_eq!(error.status, 400);
                    assert_eq!(error.message, "Git path is unavailable");
                }
            })
            .await
            .unwrap();
            git.dispose();
        })
        .await;
}

#[tokio::test]
async fn discard_restores_a_tracked_symlink_without_following_its_s_target() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            f.author().await;
            let link = f.project.join("link");
            let outside = f._root.path().join("outside");
            fs::write(&outside, "untouched").await.unwrap();
            fs::write(f.project.join("inside"), "synthetic")
                .await
                .unwrap();
            symlink("inside", &link).unwrap();
            f.git(&["add", "inside", "link"]).await;
            f.git(&["commit", "-m", "Tracked symlink"]).await;
            for target in ["../outside", "absent"] {
                fs::remove_file(&link).await.unwrap();
                symlink(target, &link).unwrap();
                let (status, body) = f.post("discard", json!({"file":"link"})).await;
                assert_eq!(status, 200, "{body}");
                assert_eq!(body["success"], true);
                assert_eq!(fs::read_link(&link).await.unwrap(), Path::new("inside"));
                assert_eq!(fs::read_to_string(&outside).await.unwrap(), "untouched");
                assert!(!f.project.join("absent").exists());
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn raw_s_refuses_missing_displayed_patch_provenance() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            f.author().await;
            let tracked = f.project.join("tracked");
            fs::write(&tracked, "old\n").await.unwrap();
            f.git(&["add", "tracked"]).await;
            f.git(&["commit", "-m", "Tracked file"]).await;
            fs::write(&tracked, "new\n").await.unwrap();
            for (route, field, value) in [
                ("stage-hunk", "hunkIndex", json!(0)),
                ("stage-selection", "selection", json!({"lineIndices":[0,1]})),
            ] {
                let mut input = json!({"file":"tracked","mode":"stage","contextLines":2});
                input[field] = value;
                let mut executor_request = input.clone();
                executor_request["projectPath"] = json!(f.project);
                let error = if field == "hunkIndex" {
                    serde_json::from_value::<ExecutionStageHunkOptions>(executor_request)
                        .unwrap_err()
                } else {
                    serde_json::from_value::<ExecutionStageSelectionOptions>(executor_request)
                        .unwrap_err()
                };
                assert!(
                    error.to_string().contains("missing field `document`"),
                    "{error}"
                );
                let (status, body) = f.post(route, input).await;
                assert_eq!(status, 400, "{route}: {body}");
                assert_eq!(
                    body["error"],
                    "A current review document and patch identity are required."
                );
                assert!(f.git(&["diff", "--cached"]).await.is_empty());
            }
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stash_routes_require_the_listed_commit_and_reject_a_stale_selection_as_a_typed_conflict() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("none", true).await;
            f.author().await;
            fs::write(f.project.join("example.txt"), "stashed\n")
                .await
                .unwrap();
            f.git(&["add", "example.txt"]).await;
            f.git(&["stash", "push", "-m", "listed"]).await;
            let expected = f.git(&["rev-parse", "refs/stash@{0}"]).await;
            for operation in ["stash/apply", "stash/pop", "stash/drop"] {
                assert_eq!(
                    f.post(operation, json!({"stashRef":"stash@{0}"})).await.0,
                    400
                );
                let (status, body) = f
                    .post(
                        operation,
                        json!({"stashRef":"stash@{0}","expectedHash":"HEAD"}),
                    )
                    .await;
                assert_eq!(status, 400, "{body}");
                assert_eq!(body["errorCode"], "GIT_INVALID_INPUT");
                let (status, body) = f
                    .post(
                        operation,
                        json!({"stashRef":"stash@{0}","expectedHash":"f".repeat(40)}),
                    )
                    .await;
                assert_eq!(status, 409, "{body}");
                assert_eq!(body["errorCode"], "GIT_STALE_STASH");
            }
            assert_eq!(
                f.post(
                    "stash/drop",
                    json!({"stashRef":"stash@{0}","expectedHash":expected.trim()})
                )
                .await
                .0,
                200
            );
            assert!(f.git(&["stash", "list"]).await.is_empty());
            f.server.shutdown().await.unwrap();
        })
        .await;
}
