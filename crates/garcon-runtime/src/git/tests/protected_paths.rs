#[cfg(unix)]
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::private_file::host_protected_paths;
use garcon_contract::git::{
    CommitIndexOptions, CommitMessageContextOptions, CommitOptions, ConflictAcceptOptions,
    FileOptions, GitConflictSide, GitReviewMode, GitStageMode, GitWorkbenchSnapshotOptions,
    ProjectOptions, RemoveWorktreeOptions, StagePathsOptions, StashCreateOptions,
};
use garcon_contract::git_execution::GitExecutorScope;
use garcon_interface::git::ExecutionGitService;
use garcon_js::OptionalNullable;
#[cfg(unix)]
use tokio::sync::oneshot;
use tokio::{fs, task::LocalSet};

use crate::git::{
    git_fixture::GitFixture,
    runtime::{GitRuntime, GitRuntimeOptions},
};
#[cfg(unix)]
use crate::git::{
    operation_context::protect_git_operation,
    repository_coordination::with_repository_mutation,
    status::{commit, stage_admitted_paths},
    temporary_index::TemporaryGitIndexEnvironment,
    tests::{repository_lock_probe::probe_next_lock, with_git_operation},
};

const CANARY: &str = "synthetic-git-protected-canary-6e1a";
const GENERATION: &str = "config/credentials/v1/api-providers/abababab.json";
const SECRET_SIBLINGS: [&str; 6] = [
    "config/api-providers.json",
    "config/notifications.json",
    "config/api-providers.json.corrupt-2026-01-01-0f3d",
    "config/workspace-default/executors.json",
    "config/workspace-default/.executors.json.41.0f3d.tmp",
    "config/executor-secret.json.corrupt-2026-01-01-0f3d",
];

struct Fixture {
    repo: GitFixture,
    git: GitRuntime,
}

impl Fixture {
    async fn new() -> Self {
        let repo = GitFixture::empty();
        repo.run(&["init", "-b", "main"]).await;
        repo.run(&["config", "user.email", "test@example.invalid"])
            .await;
        repo.run(&["config", "user.name", "Test User"]).await;
        let root = std::fs::canonicalize(repo.path()).unwrap();
        fs::create_dir_all(root.join("config/credentials/v1/api-providers"))
            .await
            .unwrap();
        fs::write(root.join(GENERATION), CANARY).await.unwrap();
        fs::write(root.join("config/settings.json"), "{}")
            .await
            .unwrap();
        fs::create_dir_all(root.join("config/workspace-default"))
            .await
            .unwrap();
        for secret in SECRET_SIBLINGS {
            fs::write(root.join(secret), CANARY).await.unwrap();
        }
        fs::write(root.join("notes.txt"), "ordinary\n")
            .await
            .unwrap();
        let git = GitRuntime::new(GitRuntimeOptions {
            protected_roots: host_protected_paths(root.join("config").to_str().unwrap(), None),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "git-protected-paths".into(),
            },
            project_base_path: root.to_string_lossy().into_owned(),
            child_environment: None,
            review_registry: None,
            assert_available: None,
        });
        Self { repo, git }
    }

    fn project(&self) -> String {
        std::fs::canonicalize(self.repo.path())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    async fn protected_file_exists(&self) -> bool {
        fs::read_to_string(self.repo.path().join(GENERATION))
            .await
            .is_ok_and(|content| content == CANARY)
    }

    async fn stage(&self, path: &str) -> String {
        self.git
            .stage_paths(
                StagePathsOptions {
                    project_path: self.project(),
                    paths: vec![path.into()],
                    mode: GitStageMode::Stage,
                },
                None,
            )
            .await
            .err()
            .unwrap()
            .to_string()
    }
}

#[tokio::test]
async fn git_never_lists_reviews_stages_commits_stashes_or_deletes_protected_paths() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let project = || ProjectOptions {
                project_path: fixture.project(),
            };
            let status = fixture
                .git
                .get_status(project(), None)
                .await
                .unwrap()
                .result;
            assert!(status.untracked.iter().any(|path| path == "notes.txt"));
            assert!(
                status
                    .untracked
                    .iter()
                    .all(|path| !path.contains("credentials")),
                "{:?}",
                status.untracked
            );
            fixture.git.initial_commit(project(), None).await.unwrap();
            let tracked = fixture.repo.run(&["ls-files"]).await;
            assert!(tracked.contains("notes.txt"));
            assert!(tracked.contains("config/settings.json"));
            assert!(!tracked.contains("credentials"), "{tracked}");
            for secret in SECRET_SIBLINGS {
                let name = secret.rsplit('/').next().unwrap();
                assert!(!tracked.contains(name), "{tracked}");
                assert!(
                    !status.untracked.iter().any(|path| path.ends_with(name)),
                    "{secret}"
                );
                assert_eq!(
                    fixture.stage(secret).await,
                    "The path contains protected Garcon files.",
                    "{secret}"
                );
            }

            fs::write(fixture.repo.path().join("notes.txt"), "changed\n")
                .await
                .unwrap();
            let snapshot = fixture
                .git
                .get_workbench_snapshot(
                    GitWorkbenchSnapshotOptions {
                        project_path: fixture.project(),
                        mode: GitReviewMode::Working,
                        context: 3,
                        selected_file: OptionalNullable::default(),
                        body_candidate_count: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .result;
            let serialized = serde_json::to_string(&snapshot).unwrap();
            assert!(serialized.contains("notes.txt"));
            assert!(!serialized.contains("credentials"), "{serialized}");
            assert!(!serialized.contains(CANARY));

            for path in ["config", "config/credentials", GENERATION, "."] {
                assert_eq!(
                    fixture.stage(path).await,
                    "The path contains protected Garcon files.",
                    "{path}"
                );
            }
            let commit = fixture
                .git
                .commit(
                    CommitOptions {
                        project_path: fixture.project(),
                        message: "Synthetic".into(),
                        files: vec!["config".into()],
                    },
                    None,
                )
                .await;
            assert!(commit.is_err());
            let delete = fixture
                .git
                .delete_untracked(
                    FileOptions {
                        project_path: fixture.project(),
                        file: "config/credentials".into(),
                    },
                    None,
                )
                .await;
            assert!(delete.is_err());
            assert!(fixture.protected_file_exists().await);

            fixture
                .git
                .create_stash(
                    StashCreateOptions {
                        project_path: fixture.project(),
                        message: Some("synthetic".into()),
                        include_untracked: Some(true),
                    },
                    None,
                )
                .await
                .unwrap();
            assert!(fixture.protected_file_exists().await);
            let stashed = fixture
                .repo
                .run(&["log", "-p", "--all", "--format=%H"])
                .await;
            assert!(!stashed.contains(CANARY));

            fixture.repo.run(&["add", "-f", GENERATION]).await;
            let refused = fixture
                .git
                .commit_index(
                    CommitIndexOptions {
                        project_path: fixture.project(),
                        message: "Synthetic".into(),
                    },
                    None,
                )
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "The path contains protected Garcon files."
            );
            assert!(
                !fixture
                    .repo
                    .run(&["log", "-p", "--all"])
                    .await
                    .contains(CANARY)
            );
        })
        .await;
}

fn runtime(base: &std::path::Path, config: &std::path::Path) -> GitRuntime {
    GitRuntime::new(GitRuntimeOptions {
        protected_roots: host_protected_paths(config.to_str().unwrap(), None),
        scope: GitExecutorScope {
            executor_id: "local".into(),
            instance_id: "git-protected-scope".into(),
        },
        project_base_path: base.to_string_lossy().into_owned(),
        child_environment: None,
        review_registry: None,
        assert_available: None,
    })
}

async fn write(path: std::path::PathBuf, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).await.unwrap();
    fs::write(path, content).await.unwrap();
}

async fn commit_index(git: &GitRuntime, project: &std::path::Path) -> Result<(), String> {
    git.commit_index(
        CommitIndexOptions {
            project_path: project.to_string_lossy().into_owned(),
            message: "Synthetic".into(),
        },
        None,
    )
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[tokio::test]
async fn git_protection_is_relative_to_the_repository_top_level() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let project = base.join("project");
            fs::create_dir_all(&project).await.unwrap();
            let config = base.join("config");
            let git = runtime(&base, &config);
            tokio::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&project)
                .status()
                .await
                .unwrap();
            for args in [
                ["config", "user.email", "test@example.invalid"],
                ["config", "user.name", "Test User"],
            ] {
                tokio::process::Command::new("git")
                    .args(args)
                    .current_dir(&project)
                    .status()
                    .await
                    .unwrap();
            }
            write(
                config.join("credentials/v1/api-providers/abab.json"),
                CANARY,
            )
            .await;
            write(project.join("config/credentials/fixture.json"), "fixture\n").await;
            write(project.join("config/executors.json"), "{}\n").await;
            let status = git
                .get_status(
                    ProjectOptions {
                        project_path: project.to_string_lossy().into_owned(),
                    },
                    None,
                )
                .await
                .unwrap()
                .result;
            for expected in ["config/credentials/fixture.json", "config/executors.json"] {
                assert!(
                    status.untracked.iter().any(|path| path == expected),
                    "{:?}",
                    status.untracked
                );
            }
            git.stage_paths(
                StagePathsOptions {
                    project_path: project.to_string_lossy().into_owned(),
                    paths: vec!["config".into()],
                    mode: GitStageMode::Stage,
                },
                None,
            )
            .await
            .unwrap();
            commit_index(&git, &project).await.unwrap();
            let tracked = tokio::process::Command::new("git")
                .args(["ls-files"])
                .current_dir(&project)
                .output()
                .await
                .unwrap();
            let tracked = String::from_utf8(tracked.stdout).unwrap();
            assert!(
                tracked.contains("config/credentials/fixture.json"),
                "{tracked}"
            );
        })
        .await;
}

#[tokio::test]
async fn a_project_below_the_repository_root_still_protects_its_own_config() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let project = base.join("sub");
            let config = project.join("config");
            let git = runtime(&base, &config);
            write(
                config.join("credentials/v1/api-providers/abab.json"),
                CANARY,
            )
            .await;
            write(config.join("workspace-default/executors.json"), CANARY).await;
            write(project.join("notes.txt"), "ordinary\n").await;
            write(base.join("config/credentials/fixture.json"), "fixture\n").await;
            let status = git
                .get_status(
                    ProjectOptions {
                        project_path: project.to_string_lossy().into_owned(),
                    },
                    None,
                )
                .await
                .unwrap()
                .result;
            assert!(
                status
                    .untracked
                    .iter()
                    .any(|path| path.ends_with("notes.txt")),
                "{:?}",
                status.untracked
            );
            assert!(
                status
                    .untracked
                    .iter()
                    .all(|path| !path.contains("sub/config")),
                "{:?}",
                status.untracked
            );
            let refused = git
                .stage_paths(
                    StagePathsOptions {
                        project_path: project.to_string_lossy().into_owned(),
                        paths: vec!["config".into()],
                        mode: GitStageMode::Stage,
                    },
                    None,
                )
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "The path contains protected Garcon files."
            );
            repo.run(&["add", "config/credentials/fixture.json"]).await;
            commit_index(&git, &project).await.unwrap();
            repo.run(&["add", "-f", "sub/config/workspace-default/executors.json"])
                .await;
            assert_eq!(
                commit_index(&git, &project).await.unwrap_err(),
                "The path contains protected Garcon files."
            );
            assert!(!repo.run(&["log", "-p", "--all"]).await.contains(CANARY));
        })
        .await;
}

#[tokio::test]
async fn relative_diff_output_never_hides_a_staged_protected_file() {
    LocalSet::new()
        .run_until(async {
            for config in ["sub/config", "outside/config"] {
                let repo = GitFixture::with_commit().await;
                repo.run(&["config", "diff.relative", "true"]).await;
                let base = std::fs::canonicalize(repo.path()).unwrap();
                let project = base.join("sub");
                let git = runtime(&base, &base.join(config));
                let secret = format!("{config}/workspace-default/executors.json");
                write(base.join(&secret), CANARY).await;
                write(project.join("notes.txt"), "ordinary\n").await;
                repo.run(&["add", "-f", &secret, "sub/notes.txt"]).await;
                assert_eq!(
                    commit_index(&git, &project).await.unwrap_err(),
                    "The path contains protected Garcon files.",
                    "{config}"
                );
                let stash = git
                    .create_stash(
                        StashCreateOptions {
                            project_path: project.to_string_lossy().into_owned(),
                            message: Some("synthetic".into()),
                            include_untracked: Some(false),
                        },
                        None,
                    )
                    .await
                    .err()
                    .unwrap();
                assert_eq!(
                    stash.to_string(),
                    "The path contains protected Garcon files.",
                    "{config}"
                );
                assert!(!repo.run(&["log", "-p", "--all"]).await.contains(CANARY));
                repo.run(&["reset", "-q", "--", &secret]).await;
                commit_index(&git, &project).await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn conflict_resolution_refuses_a_directory_holding_protected_files_before_any_mutation() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let git = runtime(&base, &base.join("config"));
            let mut records =
                String::from("0 0000000000000000000000000000000000000000\tconfig/settings.json\0");
            for (index, bytes) in [b"base\n".as_slice(), b"ours\n", b"theirs\n"]
                .into_iter()
                .enumerate()
            {
                let oid = repo
                    .git(&["hash-object", "-w", "--stdin"], Some(bytes))
                    .await;
                records.push_str(&format!(
                    "100644 {} {}\tconfig/settings.json\0",
                    oid.trim_end(),
                    index + 1
                ));
            }
            repo.git(
                &["update-index", "-z", "--index-info"],
                Some(records.as_bytes()),
            )
            .await;
            write(base.join("config/settings.json"), "<<<<<<< unresolved\n").await;
            write(base.join(GENERATION), CANARY).await;
            let index_before = repo.run(&["ls-files", "-s", "-z"]).await;
            let project = base.to_string_lossy().into_owned();
            for file in ["config", "config/credentials", GENERATION, "."] {
                let accepted = git
                    .accept_conflict_side(
                        ConflictAcceptOptions {
                            project_path: project.clone(),
                            file: file.into(),
                            side: GitConflictSide::Theirs,
                        },
                        None,
                    )
                    .await;
                assert!(accepted.is_err(), "{file}");
                let resolved = git
                    .mark_conflict_resolved(
                        FileOptions {
                            project_path: project.clone(),
                            file: file.into(),
                        },
                        None,
                    )
                    .await;
                assert!(resolved.is_err(), "{file}");
                assert_eq!(
                    repo.run(&["ls-files", "-s", "-z"]).await,
                    index_before,
                    "{file}"
                );
                assert_eq!(
                    fs::read_to_string(base.join("config/settings.json"))
                        .await
                        .unwrap(),
                    "<<<<<<< unresolved\n"
                );
            }
            git.accept_conflict_side(
                ConflictAcceptOptions {
                    project_path: project.clone(),
                    file: "./config/settings.json".into(),
                    side: GitConflictSide::Theirs,
                },
                None,
            )
            .await
            .unwrap();
            assert_eq!(
                repo.run(&["show", ":config/settings.json"]).await,
                "theirs\n"
            );
            assert!(!repo.run(&["ls-files"]).await.contains("credentials"));
            assert_eq!(
                fs::read_to_string(base.join(GENERATION)).await.unwrap(),
                CANARY
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_secret_created_after_admission_is_neither_staged_nor_committed() {
    LocalSet::new()
        .run_until(async {
            let work = tempfile::tempdir().unwrap();
            let work = std::fs::canonicalize(work.path()).unwrap();
            let repo = GitFixture::with_commit().await;
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let project = base.to_str().unwrap();
            let roots = host_protected_paths(
                work.join("config").to_str().unwrap(),
                Some(base.join("data").to_str().unwrap()),
            );
            let secret = base.join("data/deep/executors.json");
            let selected = CommitOptions {
                project_path: project.into(),
                message: "Selected".into(),
                files: vec!["data".into()],
            };
            write(base.join("data/deep/notes.txt"), "ordinary\n").await;

            let lock = KeyedLock::default();
            let (holding, held) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let holder = with_repository_mutation(&lock, project, || async {
                holding.send(()).unwrap();
                released.await.unwrap();
                Ok(())
            });
            let committed = async {
                held.await.unwrap();
                let (requested, _) = probe_next_lock();
                let commit = with_git_operation(project, None, None, true, |_| async {
                    protect_git_operation(&roots).await?;
                    commit(&lock, &selected, &TemporaryGitIndexEnvironment::default()).await
                });
                let interloper = async {
                    requested.await.unwrap();
                    write(secret.clone(), CANARY).await;
                    release.send(()).unwrap();
                };
                tokio::join!(commit, interloper).0
            };
            let (held, committed) = tokio::join!(holder, committed);
            held.unwrap();
            assert!(committed.unwrap().index_synchronized);
            assert_eq!(
                repo.run(&["show", "--format=", "--name-only", "HEAD"])
                    .await,
                "data/deep/notes.txt\n"
            );

            write(base.join("data/deep/more.txt"), "ordinary\n").await;
            with_git_operation(project, None, None, true, |_| async {
                protect_git_operation(&roots).await?;
                stage_admitted_paths(project, &["data".to_owned()]).await
            })
            .await
            .unwrap();
            assert_eq!(
                repo.run(&["diff", "--cached", "--name-only"]).await,
                "data/deep/more.txt\n"
            );
            let objects = repo
                .run(&["cat-file", "--batch-all-objects", "--batch"])
                .await;
            assert!(!objects.contains(CANARY));
        })
        .await;
}

#[tokio::test]
async fn an_ignored_config_directory_does_not_block_ordinary_git_changes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let base = std::fs::canonicalize(fixture.repo.path()).unwrap();
            write(base.join(".gitignore"), "config/\n").await;
            fixture
                .git
                .initial_commit(
                    ProjectOptions {
                        project_path: fixture.project(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                fixture.repo.run(&["ls-files"]).await,
                ".gitignore\nnotes.txt\n"
            );
            write(base.join("notes.txt"), "stashed\n").await;
            fixture
                .git
                .create_stash(
                    StashCreateOptions {
                        project_path: fixture.project(),
                        message: None,
                        include_untracked: Some(true),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                fs::read_to_string(base.join("notes.txt")).await.unwrap(),
                "ordinary\n"
            );
            assert!(fixture.protected_file_exists().await);
            write(base.join("notes.txt"), "changed\n").await;
            fixture
                .git
                .stage_paths(
                    StagePathsOptions {
                        project_path: fixture.project(),
                        paths: vec!["notes.txt".into()],
                        mode: GitStageMode::Stage,
                    },
                    None,
                )
                .await
                .unwrap();
            fixture
                .git
                .commit(
                    CommitOptions {
                        project_path: fixture.project(),
                        message: "Synthetic".into(),
                        files: vec!["notes.txt".into()],
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                fixture.repo.run(&["show", "HEAD:notes.txt"]).await,
                "changed\n"
            );
        })
        .await;
}

#[tokio::test]
async fn ordinary_directories_inside_a_workspace_scope_stay_usable() {
    LocalSet::new()
        .run_until(async {
            let work = tempfile::tempdir().unwrap();
            let work = std::fs::canonicalize(work.path()).unwrap();
            let repo = GitFixture::with_commit().await;
            let project = work.join("project");
            repo.run(&["clone", "-q", ".", project.to_str().unwrap()])
                .await;
            let git = GitRuntime::new(GitRuntimeOptions {
                protected_roots: host_protected_paths(
                    work.join("elsewhere").to_str().unwrap(),
                    Some(work.to_str().unwrap()),
                ),
                scope: GitExecutorScope {
                    executor_id: "local".into(),
                    instance_id: "git-workspace-scope".into(),
                },
                project_base_path: work.to_string_lossy().into_owned(),
                child_environment: None,
                review_registry: None,
                assert_available: None,
            });
            let run = async |args: &[&str]| {
                let mut all = vec!["-C", project.to_str().unwrap()];
                all.extend(args);
                repo.run(&all).await
            };
            let stage = async |path: &str| {
                git.stage_paths(
                    StagePathsOptions {
                        project_path: project.to_string_lossy().into_owned(),
                        paths: vec![path.into()],
                        mode: GitStageMode::Stage,
                    },
                    None,
                )
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
            };
            let refusal = Err("The path contains protected Garcon files.".to_owned());

            write(project.join("src/deep/main.txt"), "ordinary\n").await;
            write(project.join("src/main.txt"), "ordinary\n").await;
            assert_eq!(stage("src").await, Ok(()));
            assert!(
                run(&["diff", "--cached", "--name-only"])
                    .await
                    .contains("src/deep/main.txt")
            );

            write(project.join("data/deep/executors.json"), CANARY).await;
            assert_eq!(stage("data").await, refusal);
            assert_eq!(stage(".").await, refusal);
            run(&["add", "data"]).await;
            fs::remove_file(project.join("data/deep/executors.json"))
                .await
                .unwrap();
            write(project.join("data/notes.txt"), "ordinary\n").await;
            assert_eq!(stage("data").await, refusal);
            let commit = async |path: &str| {
                git.commit(
                    CommitOptions {
                        project_path: project.to_string_lossy().into_owned(),
                        message: "synthetic".into(),
                        files: vec![path.into()],
                    },
                    None,
                )
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
            };
            fs::remove_dir_all(project.join("data")).await.unwrap();
            assert_eq!(stage("data").await, refusal);
            assert_eq!(commit("data").await, refusal);
            fs::write(project.join("data"), "ordinary\n").await.unwrap();
            assert_eq!(stage("data").await, refusal);
            assert_eq!(commit("data").await, refusal);
            fs::remove_file(project.join("data")).await.unwrap();

            run(&["config", "user.email", "test@example.invalid"]).await;
            run(&["config", "user.name", "Test User"]).await;
            run(&["commit", "-q", "-m", "synthetic", "--", "src"]).await;
            fs::remove_dir_all(project.join("src")).await.unwrap();
            fs::write(project.join("src"), "ordinary\n").await.unwrap();
            assert_eq!(stage("src/main.txt").await, Ok(()));
            fs::remove_file(project.join("src")).await.unwrap();
            assert_eq!(stage("src").await, Ok(()));

            let remove = |name: &str| RemoveWorktreeOptions {
                project_path: project.to_string_lossy().into_owned(),
                worktree_path: project
                    .join(".worktrees")
                    .join(name)
                    .to_string_lossy()
                    .into_owned(),
                force: Some(true),
            };
            for name in ["clean", "secret"] {
                let path = format!(".worktrees/{name}");
                run(&["worktree", "add", "-q", "-b", name, &path]).await;
            }
            let secret = project.join(".worktrees/secret/nested/api-providers.json");
            write(secret.clone(), CANARY).await;
            git.remove_worktree(remove("clean"), None).await.unwrap();
            assert!(!project.join(".worktrees/clean").exists());
            let refused = git.remove_worktree(remove("secret"), None).await;
            assert_eq!(refused.err().map(|error| error.to_string()), refusal.err());
            assert_eq!(fs::read_to_string(secret).await.unwrap(), CANARY);
        })
        .await;
}

#[tokio::test]
async fn forced_worktree_removal_refuses_a_worktree_holding_protected_files() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let protected = base.join(".worktrees/protected");
            let plain = base.join(".worktrees/plain");
            let git = runtime(&base, &protected.join("config"));
            repo.run(&[
                "worktree",
                "add",
                "-q",
                "-b",
                "protected",
                ".worktrees/protected",
            ])
            .await;
            repo.run(&["worktree", "add", "-q", "-b", "plain", ".worktrees/plain"])
                .await;
            write(protected.join(GENERATION), CANARY).await;
            write(plain.join("scratch.txt"), "scratch\n").await;
            let remove = |path: &std::path::Path| RemoveWorktreeOptions {
                project_path: base.to_string_lossy().into_owned(),
                worktree_path: path.to_string_lossy().into_owned(),
                force: Some(true),
            };
            let refused = git.remove_worktree(remove(&protected), None).await;
            assert_eq!(
                refused.err().unwrap().to_string(),
                "The path contains protected Garcon files."
            );
            assert_eq!(
                fs::read_to_string(protected.join(GENERATION))
                    .await
                    .unwrap(),
                CANARY
            );
            assert!(
                repo.run(&["worktree", "list"])
                    .await
                    .contains(".worktrees/protected")
            );
            git.remove_worktree(remove(&plain), None).await.unwrap();
            assert!(!plain.exists());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_repository_whose_directory_name_ends_in_whitespace_keeps_its_protected_status() {
    LocalSet::new()
        .run_until(async {
            let base = GitFixture::empty();
            let base = std::fs::canonicalize(base.path()).unwrap();
            let project = base.join("project ");
            fs::create_dir_all(&project).await.unwrap();
            let config = base.join("config");
            let git = runtime(&base, &config);
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["config", "user.email", "test@example.invalid"],
                vec!["config", "user.name", "Test User"],
            ] {
                let status = tokio::process::Command::new("git")
                    .args(args)
                    .current_dir(&project)
                    .status()
                    .await
                    .unwrap();
                assert!(status.success());
            }
            write(project.join("notes.txt"), "ordinary\n").await;
            write(
                project.join("config/credentials/v1/api-providers/abab.json"),
                CANARY,
            )
            .await;
            write(
                config.join("credentials/v1/api-providers/abab.json"),
                CANARY,
            )
            .await;
            let status = git
                .get_status(
                    ProjectOptions {
                        project_path: project.to_string_lossy().into_owned(),
                    },
                    None,
                )
                .await
                .unwrap()
                .result;
            assert!(
                status.untracked.iter().any(|path| path == "notes.txt"),
                "{:?}",
                status.untracked
            );
            assert!(
                status
                    .untracked
                    .iter()
                    .any(|path| path == "config/credentials/v1/api-providers/abab.json")
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn trailing_whitespace_in_a_repository_name_never_applies_the_policy_to_its_sibling() {
    LocalSet::new()
        .run_until(async {
            for name in ["project ", "project\r"] {
                let base = GitFixture::empty();
                let base = std::fs::canonicalize(base.path()).unwrap();
                let project = base.join(name);
                fs::create_dir_all(&project).await.unwrap();
                fs::create_dir_all(base.join("project")).await.unwrap();
                let config = project.join("config");
                let git = runtime(&base, &config);
                let status = tokio::process::Command::new("git")
                    .args(["init", "-q", "-b", "main"])
                    .current_dir(&project)
                    .status()
                    .await
                    .unwrap();
                assert!(status.success());
                write(project.join("notes.txt"), "ordinary\n").await;
                write(project.join("config/ordinary.txt"), "ordinary\n").await;
                write(
                    config.join("credentials/v1/api-providers/abab.json"),
                    CANARY,
                )
                .await;
                let mut untracked = git
                    .get_status(
                        ProjectOptions {
                            project_path: project.to_string_lossy().into_owned(),
                        },
                        None,
                    )
                    .await
                    .unwrap()
                    .result
                    .untracked;
                untracked.sort();
                assert_eq!(untracked, ["config/ordinary.txt", "notes.txt"], "{name:?}");
            }
        })
        .await;
}

#[tokio::test]
async fn a_repository_inside_the_credential_subtree_yields_no_commit_message_context() {
    LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let config = base.join("config");
            let repo = config.join("credentials/v1");
            let generation = "api-providers/abababab.json";
            write(repo.join(generation), CANARY).await;
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["config", "user.email", "test@example.invalid"],
                vec!["config", "user.name", "Test User"],
                vec!["add", "-f", generation],
            ] {
                let status = tokio::process::Command::new("git")
                    .args(&args)
                    .current_dir(&repo)
                    .status()
                    .await
                    .unwrap();
                assert!(status.success(), "{args:?}");
            }
            let git = runtime(&base, &config);
            let context = git
                .collect_commit_message_context(
                    CommitMessageContextOptions {
                        project_path: repo.to_string_lossy().into_owned(),
                        files: vec![generation.into()],
                    },
                    None,
                )
                .await
                .unwrap()
                .result;
            assert_eq!(context.diff, "");
        })
        .await;
}

#[tokio::test]
async fn refused_commits_leave_the_staged_selection_unchanged() {
    LocalSet::new()
        .run_until(async {
            for merging in [false, true] {
                let repo = if merging {
                    GitFixture::with_commit().await
                } else {
                    let repo = GitFixture::empty();
                    repo.run(&["init", "-b", "main"]).await;
                    repo
                };
                let base = std::fs::canonicalize(repo.path()).unwrap();
                let git = runtime(&base, &base.join("config"));
                write(base.join("source.txt"), "staged\n").await;
                repo.run(&["add", "source.txt"]).await;
                write(base.join(GENERATION), CANARY).await;
                repo.run(&["add", "-f", GENERATION]).await;
                write(base.join("source.txt"), "staged\nunstaged\n").await;
                let before = repo.run(&["ls-files", "--stage"]).await;
                let refused = if merging {
                    let head = repo.run(&["rev-parse", "HEAD"]).await;
                    write(base.join(".git/MERGE_HEAD"), &head).await;
                    git.commit(
                        CommitOptions {
                            project_path: base.to_string_lossy().into_owned(),
                            message: "synthetic".into(),
                            files: vec!["source.txt".into()],
                        },
                        None,
                    )
                    .await
                    .err()
                } else {
                    git.initial_commit(
                        ProjectOptions {
                            project_path: base.to_string_lossy().into_owned(),
                        },
                        None,
                    )
                    .await
                    .err()
                };
                assert_eq!(
                    refused.unwrap().to_string(),
                    "The path contains protected Garcon files."
                );
                assert_eq!(
                    repo.run(&["ls-files", "--stage"]).await,
                    before,
                    "{merging}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn a_stash_refuses_a_protected_file_that_is_already_staged() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let base = std::fs::canonicalize(repo.path()).unwrap();
            let git = runtime(&base, &base.join("config"));
            write(base.join(GENERATION), CANARY).await;
            repo.run(&["add", "-f", GENERATION]).await;
            write(base.join("a.txt"), "changed\n").await;
            let refused = git
                .create_stash(
                    StashCreateOptions {
                        project_path: base.to_string_lossy().into_owned(),
                        message: Some("synthetic".into()),
                        include_untracked: Some(false),
                    },
                    None,
                )
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "The path contains protected Garcon files."
            );
            assert_eq!(repo.run(&["stash", "list"]).await, "");
            assert!(!repo.run(&["log", "-p", "--all"]).await.contains(CANARY));
            assert_eq!(
                fs::read_to_string(base.join("a.txt")).await.unwrap(),
                "changed\n"
            );
        })
        .await;
}
