use std::{ffi::OsString, path::PathBuf};

use garcon_cases::fixtures::write_executable;
use garcon_js::Number;
use tokio::{fs, process::Command};

use super::*;

#[path = "git_input_titles.rs"]
mod git_input_titles;

const GIT_PROBE: &str = r#"#!/bin/sh
last=
for arg do last=$arg; done
if [ -f "$TEST_GIT_HOLD" ]; then
    case "$TEST_GIT_PROBE:$1:$last" in
        repository:rev-parse:--is-inside-work-tree|upstream:for-each-ref:refs/heads/main)
            : > "$TEST_GIT_REACHED"
            exec sleep 10
            ;;
    esac
fi
exec "$TEST_REAL_GIT" "$@"
"#;

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    reached: PathBuf,
    hold: PathBuf,
    server: Controller,
    _executor: Executor,
}

impl Fixture {
    async fn start(probe: &str, track_upstream: bool) -> Self {
        Self::start_with_idle(probe, track_upstream, 3.0).await
    }

    async fn start_with_idle(probe: &str, track_upstream: bool, idle_timeout: f64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let git = std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|bin| bin.is_file())
            .expect("Git is installed")
            .canonicalize()
            .unwrap();
        let (project, bin, reached, hold) = (
            root.path().join("repository"),
            root.path().join("bin"),
            root.path().join("git-reached"),
            root.path().join("git-hold"),
        );
        fs::create_dir(&project).await.unwrap();
        fs::create_dir(&bin).await.unwrap();

        let run = async |args: &[&str]| {
            let output = Command::new(&git)
                .current_dir(&project)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .kill_on_drop(true)
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-b", "main"]).await;
        if track_upstream {
            run(&[
                "-c",
                "user.name=Synthetic Author",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ])
            .await;
            run(&["remote", "add", "origin", "/synthetic-no-network"]).await;
            run(&["update-ref", "refs/remotes/origin/main", "HEAD"]).await;
            run(&["branch", "--set-upstream-to=origin/main"]).await;
        }

        write_executable(&bin.join("git"), GIT_PROBE, 0o700).unwrap();
        let child_path =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
        let environment: [(OsString, OsString); 8] = [
            ("PATH".into(), child_path),
            ("HOME".into(), root.path().as_os_str().into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("TEST_GIT_PROBE".into(), probe.into()),
            ("TEST_GIT_REACHED".into(), reached.as_os_str().into()),
            ("TEST_GIT_HOLD".into(), hold.as_os_str().into()),
            ("TEST_REAL_GIT".into(), git.into_os_string()),
        ];
        let mut config = config(root.path());
        config.auth_disabled = true;
        config.http_idle_timeout_seconds = Number(idle_timeout);
        let executor = Executor::start(ExecutorOptions {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            project_base_path: config.project_base_path.clone(),
            terminal_runtime_id: None,
            user_shell: None,
            child_environment: Some(Rc::from(environment)),
            integrations: None,
        })
        .await
        .unwrap();
        let server = Controller::start(config, executor.api()).await.unwrap();
        Self {
            _root: root,
            project,
            reached,
            hold,
            server,
            _executor: executor,
        }
    }

    async fn get(&self, operation: &str) -> (u16, Value) {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("project", self.project.to_str().unwrap())
            .finish();
        get_json(
            ([127, 0, 0, 1], self.server.address.port()).into(),
            &format!("/api/v1/git/{operation}?{query}"),
            Duration::from_secs(6),
        )
        .await
    }

    async fn assert_times_out(&self, operation: &str) {
        fs::write(&self.hold, "").await.unwrap();
        let (status, body) = self.get(operation).await;
        assert!(
            self.reached.exists(),
            "expected Git to enter the held probe: {body}"
        );
        assert_eq!(status, 504, "{body}");
        assert_eq!(body["errorCode"], "GIT_TIMEOUT");
    }
}

#[tokio::test]
async fn deadline_during_repository_validation_remains_a_timeout_at_the_http_boundary() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("repository", false).await;
            let (status, body) = f.get("remotes").await;
            assert_eq!(status, 200, "{body}");
            f.assert_times_out("remotes").await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deadline_during_upstream_discovery_does_not_publish_a_false_missing_remote_result() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start("upstream", true).await;
            let (status, body) = f.get("remote-status").await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["hasRemote"], true);
            assert_eq!(body["hasUpstream"], true);
            f.assert_times_out("remote-status").await;
            f.server.shutdown().await.unwrap();
        })
        .await;
}
