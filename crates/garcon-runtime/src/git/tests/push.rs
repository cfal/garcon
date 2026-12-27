mod reports;
mod transport;

use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use garcon_cases::fixtures::write_executable;
use garcon_contract::{
    git::{GitMutationResult, GitRefsOptions, GitRemoteStatus, ProjectOptions, PushOptions},
    git_error::{GitServiceError, GitServiceErrorCode as Code},
    git_execution::GitExecutorScope,
};
use garcon_interface::{
    git::ExecutionGitService,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::Number;
use tokio::{fs, process::Command, task::LocalSet};

use crate::{
    ChildEnvironment,
    git::{
        push_branch::push_branch_ref,
        runtime::{GitRuntime, GitRuntimeOptions},
        service_errors::git_service_error,
        tests::with_git_operation,
        types::GitCommandOptions,
    },
};

struct Fixture {
    git: GitRuntime,
    root: tempfile::TempDir,
    project: PathBuf,
    origin: PathBuf,
    environment: ChildEnvironment,
}

impl Fixture {
    async fn new(remote: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let origin = root.path().join(remote);
        fs::create_dir(&project).await.unwrap();
        let environment: ChildEnvironment = vec![
            ("HOME".into(), root.path().as_os_str().into()),
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                root.path().join("fixture.gitconfig").into_os_string(),
            ),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_TEMPLATE_DIR".into(), "".into()),
            ("GIT_ALLOW_PROTOCOL".into(), "file:http".into()),
            ("GIT_AUTHOR_DATE".into(), "2026-01-02T03:04:05Z".into()),
            ("GIT_COMMITTER_DATE".into(), "2026-01-02T03:04:05Z".into()),
            ("LC_ALL".into(), "C".into()),
        ]
        .into();
        let git = GitRuntime::new(GitRuntimeOptions {
            protected_roots: Default::default(),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "push-fixture".into(),
            },
            project_base_path: root.path().to_str().unwrap().into(),
            child_environment: Some(environment.clone()),
            review_registry: None,
            assert_available: None,
        });
        let fixture = Self {
            git,
            root,
            project,
            origin,
            environment,
        };
        fixture.run(&["init", "-b", "main"]).await;
        fixture
            .run(&["config", "user.email", "test@example.invalid"])
            .await;
        fixture.run(&["config", "user.name", "Test User"]).await;
        fs::write(fixture.project.join("a.txt"), "one\n")
            .await
            .unwrap();
        fixture.run(&["add", "a.txt"]).await;
        fixture.run(&["commit", "-m", "initial"]).await;
        fixture.bare(remote).await;
        fixture
            .run(&["remote", "add", "origin", fixture.origin.to_str().unwrap()])
            .await;
        fixture
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(cwd)
            .env_clear()
            .envs(self.environment.iter().cloned())
            .kill_on_drop(true);
        command
    }

    async fn at(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self.command(cwd).args(args).output().await.unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    async fn run(&self, args: &[&str]) -> String {
        self.at(&self.project, args).await
    }

    async fn bare(&self, directory: &str) -> PathBuf {
        let path = self.root.path().join(directory);
        self.run(&["init", "--bare", "-b", "main", path.to_str().unwrap()])
            .await;
        path
    }

    async fn tip(&self) -> String {
        self.oid(&self.project, "HEAD").await
    }

    async fn oid(&self, project: &Path, reference: &str) -> String {
        self.at(project, &["show-ref", "--verify", "--hash", reference])
            .await
            .trim()
            .into()
    }

    async fn list_refs(&self, remote: &Path) -> String {
        self.at(
            remote,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname) %(objectname)",
            ],
        )
        .await
    }

    async fn publish(
        &self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> ExecutorResult<GitMutationResult> {
        self.publish_at(&self.project, remote, branch, None).await
    }

    async fn publish_at(
        &self,
        project: &Path,
        remote: Option<&str>,
        branch: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<GitMutationResult> {
        self.git
            .push(
                PushOptions {
                    project_path: project.to_str().unwrap().into(),
                    remote: remote.map(str::to_owned),
                    remote_branch: branch.map(str::to_owned),
                },
                options,
            )
            .await
            .map(|response| response.result)
    }

    fn project_options(&self) -> ProjectOptions {
        ProjectOptions {
            project_path: self.project.to_str().unwrap().into(),
        }
    }

    async fn status(&self) -> ExecutorResult<GitRemoteStatus> {
        self.git
            .get_remote_status(self.project_options(), None)
            .await
            .map(|response| response.result)
    }

    async fn push_urls(&self, urls: &[&str]) {
        for url in urls {
            self.run(&["config", "--add", "remote.origin.pushurl", url])
                .await;
        }
    }

    async fn hook(&self, project: &Path, name: &str, content: &str) {
        let hooks = self.root.path().join(format!(
            "{}-hooks",
            project.file_name().unwrap().to_str().unwrap()
        ));
        fs::create_dir_all(&hooks).await.unwrap();
        self.at(
            project,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        )
        .await;
        write_executable(&hooks.join(name), format!("#!/bin/sh\n{content}\n"), 0o755).unwrap();
    }

    async fn binary_named_branch(&self, orphan: bool) {
        let output = self
            .command(&self.project)
            .args([
                OsStr::new("switch"),
                OsStr::new(if orphan { "--orphan" } else { "-c" }),
                OsStr::from_bytes(b"release\xff"),
            ])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn require_error<T>(result: ExecutorResult<T>, code: Code) -> String {
    let error = result.err().expect("expected service error");
    assert_eq!(
        error.downcast_ref::<GitServiceError>().unwrap().code,
        code,
        "{error}"
    );
    error.to_string()
}

fn unconfirmed(result: ExecutorResult<GitMutationResult>, reasons: &[&str]) {
    let message = require_error(result, Code::GIT_MUTATION_OUTCOME_UNKNOWN);
    let lines =
        std::iter::once("Git did not confirm the push. Inspect the remote before pushing again.")
            .chain(reasons.iter().copied())
            .collect::<Vec<_>>();
    assert_eq!(message, lines.join("\n"));
}

#[tokio::test]
async fn preserves_errors_that_prevent_the_push_process_from_starting() {
    use tokio_util::sync::CancellationToken;

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            for cancelled in [false, true] {
                let signal = CancellationToken::new();
                if cancelled {
                    signal.cancel();
                }
                let project = fixture.project.to_str().unwrap();
                let result = with_git_operation(
                    fixture.root.path().to_str().unwrap(),
                    None,
                    None,
                    true,
                    |_| async {
                        push_branch_ref(
                            project,
                            "origin",
                            "refs/heads/main",
                            GitCommandOptions {
                                env: Some([("PATH".into(), Some(project.into()))].into()),
                                signal: Some(signal),
                                ..Default::default()
                            },
                        )
                        .await
                    },
                )
                .await
                .map_err(git_service_error);
                require_error(
                    result,
                    if cancelled {
                        Code::GIT_TIMEOUT
                    } else {
                        Code::GIT_MISSING
                    },
                );
            }
        })
        .await;
}

#[tokio::test]
async fn keeps_a_non_fast_forward_diagnostic_without_claiming_the_whole_push_was_rejected() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            fixture.run(&["branch", "release"]).await;
            fixture
                .run(&["commit", "--allow-empty", "-m", "Remote tip"])
                .await;
            fixture
                .run(&["push", "origin", "HEAD:refs/heads/release"])
                .await;
            let before = fixture.list_refs(&fixture.origin).await;
            fixture.run(&["switch", "release"]).await;
            let reason = &["[rejected] (non-fast-forward)"];
            unconfirmed(fixture.publish(None, Some("release")).await, reason);
            assert_eq!(fixture.list_refs(&fixture.origin).await, before);
            fixture
                .push_urls(&[
                    fixture.origin.to_str().unwrap(),
                    fixture.root.path().join("missing.git").to_str().unwrap(),
                ])
                .await;
            unconfirmed(fixture.publish(None, Some("release")).await, reason);
            assert_eq!(fixture.list_refs(&fixture.origin).await, before);
        })
        .await;
}

#[tokio::test]
async fn creates_a_branch_beside_an_existing_tag_using_the_exact_local_branch_tip() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            fixture.run(&["branch", "-m", "release"]).await;
            fixture.run(&["tag", "release"]).await;
            fixture.run(&["push", "origin", "refs/tags/release"]).await;
            let tag = fixture.tip().await;
            fixture
                .run(&["commit", "--allow-empty", "-m", "Advance branch only"])
                .await;
            let tip = fixture.tip().await;
            assert!(
                fixture
                    .publish(None, Some("release"))
                    .await
                    .unwrap()
                    .success
            );
            let published = format!("refs/heads/release {tip}\nrefs/tags/release {tag}\n");
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
            let current = fixture.publish(None, Some("release")).await.unwrap();
            assert!(current.success);
            assert_eq!(current.remote_branch.as_deref(), Some("release"));
            fixture.run(&["branch", "-m", "conflict-resolution"]).await;
            fixture
                .run(&["tag", "refs/heads/conflict-resolution", &tag])
                .await;
            unconfirmed(fixture.publish(None, None).await, &[]);
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
            fixture.run(&["tag", "detached-label", &tag]).await;
            fixture.run(&["checkout", "--detach", &tag]).await;
            assert_eq!(
                fixture
                    .git
                    .get_status(fixture.project_options(), None)
                    .await
                    .unwrap()
                    .result
                    .branch,
                "detached-label"
            );
            require_error(fixture.publish(None, None).await, Code::GIT_INVALID_INPUT);
            assert_eq!(fixture.list_refs(&fixture.origin).await, published);
        })
        .await;
}

#[tokio::test]
async fn an_unborn_checkout_is_not_an_alias_named_head_or_a_similar_source_ref() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            fixture.run(&["branch", "-m", "decoy"]).await;
            fixture.run(&["tag", "refs/heads/unborn"]).await;
            fixture.run(&["switch", "--orphan", "unborn"]).await;
            fixture
                .run(&["symbolic-ref", "refs/HEAD", "refs/heads/decoy"])
                .await;
            let status = fixture
                .git
                .get_status(fixture.project_options(), None)
                .await
                .unwrap()
                .result;
            assert_eq!(status.branch, "unborn");
            assert!(!status.has_commits);
            require_error(fixture.status().await, Code::GIT_INVALID_INPUT);
            for branch in [Some("decoy"), Some("unborn"), None] {
                require_error(fixture.publish(None, branch).await, Code::GIT_INVALID_INPUT);
                assert_eq!(fixture.list_refs(&fixture.origin).await, "");
            }
        })
        .await;
}

#[tokio::test]
async fn confirms_the_exact_attached_name_even_with_unicode_whitespace_and_a_head_tag() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let branch = "release\u{a0}";
            fixture.run(&["branch", "-m", branch]).await;
            let tip = fixture.tip().await;
            fixture.run(&["update-ref", "refs/tags/HEAD", &tip]).await;
            let status = fixture
                .git
                .get_status(fixture.project_options(), None)
                .await
                .unwrap()
                .result;
            assert_eq!(status.branch, branch);
            assert!(status.has_commits);
            assert_eq!(fixture.status().await.unwrap().branch, branch);
            require_error(
                fixture.publish(None, Some("release")).await,
                Code::GIT_INVALID_INPUT,
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, "");
            assert!(fixture.publish(None, Some(branch)).await.unwrap().success);
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!("refs/heads/{branch} {tip}\n")
            );
            fixture
                .run(&[
                    "branch",
                    &format!("--set-upstream-to=origin/{branch}"),
                    branch,
                ])
                .await;
            fixture
                .run(&[
                    "commit",
                    "--allow-empty",
                    "-m",
                    "Ahead of the configured upstream",
                ])
                .await;
            fixture
                .run(&[
                    "update-ref",
                    "refs/remotes/origin/release",
                    &fixture.tip().await,
                ])
                .await;
            fixture
                .run(&["tag", &format!("origin/{branch}"), &tip])
                .await;
            let upstream = fixture.status().await.unwrap();
            assert_eq!(upstream.branch, branch);
            assert_eq!(upstream.remote_name.as_deref(), Some("origin"));
            assert_eq!(
                upstream.remote_branch.as_deref(),
                Some(format!("remotes/origin/{branch}").as_str())
            );
            assert!(upstream.has_upstream);
            assert_eq!(
                (upstream.ahead, upstream.behind),
                (Some(Number(1.0)), Some(Number(0.0)))
            );
            fixture
                .run(&["update-ref", "-d", &format!("refs/remotes/origin/{branch}")])
                .await;
            let no_upstream = fixture.status().await.unwrap();
            assert!(no_upstream.has_remote);
            assert!(!no_upstream.has_upstream);
            assert_eq!(no_upstream.remote_name.as_deref(), Some("origin"));
        })
        .await;
}

#[tokio::test]
async fn does_not_push_a_different_branch_with_the_same_utf_8_display_name() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let branch = "release\u{fffd}";
            let tip = fixture.tip().await;
            fixture.run(&["branch", branch]).await;
            fixture.binary_named_branch(false).await;
            fixture
                .run(&["commit", "--allow-empty", "-m", "Advance byte-named branch"])
                .await;
            require_error(
                fixture.publish(None, Some(branch)).await,
                Code::GIT_INVALID_INPUT,
            );
            assert_eq!(fixture.list_refs(&fixture.origin).await, "");
            fixture.run(&["switch", branch]).await;
            assert!(fixture.publish(None, Some(branch)).await.unwrap().success);
            assert_eq!(
                fixture.list_refs(&fixture.origin).await,
                format!("refs/heads/{branch} {tip}\n")
            );
        })
        .await;
}

#[tokio::test]
async fn does_not_mark_a_byte_distinct_branch_current_for_an_unborn_head() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            let branch = "release\u{fffd}";
            fixture.run(&["branch", branch]).await;
            fixture.binary_named_branch(true).await;
            let refs = fixture
                .git
                .get_refs(
                    GitRefsOptions {
                        project_path: fixture.project.to_str().unwrap().into(),
                        query: None,
                        limit: None,
                        sort: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .result
                .refs;
            assert!(refs.iter().any(|entry| entry.name == branch));
            assert!(refs.iter().all(|entry| entry.is_current.is_none()));
        })
        .await;
}

#[tokio::test]
async fn distinguishes_up_to_date_behind_and_diverged_upstreams() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("remote.git").await;
            fixture
                .run(&["push", "--set-upstream", "origin", "refs/heads/main"])
                .await;
            let up_to_date = fixture.status().await.unwrap();
            assert_eq!(
                (
                    up_to_date.is_up_to_date,
                    up_to_date.ahead,
                    up_to_date.behind
                ),
                (Some(true), Some(Number(0.0)), Some(Number(0.0)))
            );
            fixture.run(&["switch", "-c", "other"]).await;
            fixture
                .run(&["commit", "--allow-empty", "-m", "Remote commit"])
                .await;
            fixture
                .run(&["push", "origin", "HEAD:refs/heads/main"])
                .await;
            fixture.run(&["switch", "main"]).await;
            let behind = fixture.status().await.unwrap();
            assert_eq!(
                (behind.is_up_to_date, behind.ahead, behind.behind),
                (Some(false), Some(Number(0.0)), Some(Number(1.0)))
            );
            fixture
                .run(&["commit", "--allow-empty", "-m", "Local commit"])
                .await;
            let diverged = fixture.status().await.unwrap();
            assert_eq!(
                (diverged.is_up_to_date, diverged.ahead, diverged.behind),
                (Some(false), Some(Number(1.0)), Some(Number(1.0)))
            );
        })
        .await;
}
