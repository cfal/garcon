use std::{ffi::OsString, time::Duration};

use garcon_cases::fixtures::write_executable;
use garcon_contract::git::{GitMutationResult, PushOptions};
use garcon_interface::resources::ExecutorResult;
use tokio::{task::LocalSet, time::Instant};

use crate::{
    ChildEnvironment,
    git::{
        git_domain_error::GitDomainError,
        git_fixture::GitFixture,
        operation_context::with_git_operation_with_environment,
        status::{fetch, pull, push},
        types::GitProcessError,
    },
};

struct NetworkFixture {
    tools: tempfile::TempDir,
    repo: GitFixture,
    real_git: OsString,
}

impl NetworkFixture {
    async fn new() -> Self {
        let repo = GitFixture::with_commit().await;
        let tools = tempfile::tempdir().unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let real_git = std::env::split_paths(&path)
            .map(|p| p.join("git"))
            .find(|p| p.is_file())
            .unwrap()
            .canonicalize()
            .unwrap()
            .into_os_string();
        write_executable(
            &tools.path().join("git"),
            br#"#!/bin/sh
case "$1" in
  fetch|pull|push)
    printf '%s\n' "${GIT_TERMINAL_PROMPT-unset}" "$@" > "$FAKE_GIT_RECORD"
    if [ "$FAKE_GIT_HANG" = 1 ]; then
      echo 'Waiting for remote acknowledgment' >&2
      exec /bin/sleep 60
    fi
    if [ "$1" = push ]; then
      printf 'To /repos/origin\n=\trefs/heads/main:refs/heads/main\t[up to date]\nDone\n'
    else
      printf 'network ok\n'
    fi
    ;;
  *) exec "$REAL_GIT" "$@" ;;
esac
"#,
            0o755,
        )
        .unwrap();
        Self {
            tools,
            repo,
            real_git,
        }
    }

    async fn run(
        &self,
        command: &str,
        hang: bool,
    ) -> (ExecutorResult<GitMutationResult>, Vec<String>) {
        let record = self.tools.path().join(command);
        let env: ChildEnvironment = vec![
            ("PATH".into(), self.tools.path().as_os_str().into()),
            ("REAL_GIT".into(), self.real_git.clone()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("FAKE_GIT_RECORD".into(), record.as_os_str().into()),
            ("FAKE_GIT_HANG".into(), if hang { "1" } else { "0" }.into()),
        ]
        .into();
        let project = self.repo.path().to_str().unwrap();
        let result = with_git_operation_with_environment(
            project,
            None,
            hang.then_some(Duration::from_secs(2)),
            command == "push",
            Some(env),
            |_| async {
                match command {
                    "fetch" => fetch(project).await,
                    "pull" => pull(project).await,
                    "push" => {
                        push(&PushOptions {
                            project_path: project.into(),
                            remote: None,
                            remote_branch: None,
                        })
                        .await
                    }
                    _ => panic!("unexpected network operation"),
                }
            },
        )
        .await;
        let args = tokio::fs::read_to_string(record)
            .await
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        (result, args)
    }
}

#[tokio::test]
async fn runs_fetch_pull_and_push_with_terminal_prompts_disabled() {
    LocalSet::new()
        .run_until(async {
            let fixture = NetworkFixture::new().await;
            let (fetch, pull, push) = tokio::join!(
                fixture.run("fetch", false),
                fixture.run("pull", false),
                fixture.run("push", false)
            );
            assert!(fetch.0.unwrap().success);
            assert_eq!(fetch.1, ["0", "fetch", "origin"]);
            assert!(pull.0.unwrap().success);
            assert_eq!(pull.1, ["0", "pull", "origin", "main"]);
            assert!(push.0.unwrap().success);
            assert_eq!(
                push.1,
                [
                    "0",
                    "push",
                    "--porcelain",
                    "origin",
                    "refs/heads/main:refs/heads/main",
                    "^refs/refs/heads/main*",
                    "^refs/heads/refs/heads/main*",
                    "^refs/remotes/refs/heads/main*",
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn bounds_a_hung_fetch_pull_and_push_by_the_caller_operation_deadline() {
    LocalSet::new().run_until(async {
        let fixture = NetworkFixture::new().await;
        let run = async |command| {
            let started = Instant::now();
            let (result, args) = fixture.run(command, true).await;
            assert_eq!(args[0], "0");
            assert_eq!(args[1], command);
            assert!(started.elapsed() > Duration::from_millis(1_500));
            assert!(started.elapsed() < Duration::from_secs(6));
            let error = result.unwrap_err();
            if command == "push" {
                let error = error.downcast_ref::<GitDomainError>().unwrap();
                assert_eq!(error.code, "MUTATION_OUTCOME_UNKNOWN");
                assert_eq!(error.message, "Git did not confirm the push. Inspect the remote before pushing again.\nGit push was cancelled or timed out.");
            } else {
                let error = error.downcast_ref::<GitProcessError>().unwrap();
                assert_eq!(error.aborted, Some(true));
            }
        };
        tokio::join!(run("fetch"), run("pull"), run("push"));
    }).await;
}
