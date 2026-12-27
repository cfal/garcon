use std::{cell::RefCell, future::Future};

use garcon_base::path_boundary::is_project_boundary_error;
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::{
    git::{
        BlameOptions, CommitOptions, FileHistoryOptions, FileOptions, GitCommitSnapshotOptions,
        GitCommitSnapshotResponse, GitFileReviewCategory, GitReviewBodyPurpose, GitReviewBodyState,
        GitReviewDocumentFileBodiesResponse, GitReviewFilePatchBody, GitReviewMode, GitStageMode,
        GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse, StagePathsOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitReviewDocumentFileBodiesOptions, GitExecutorScope, GitReviewDocumentRef,
    },
};
use garcon_interface::{git::ExecutionGitService, resources::ExecutorResult};
use garcon_js::OptionalNullable;
use indexmap::IndexMap;
use tokio::{fs, task::LocalSet};

use crate::git::{
    git_fixture::GitFixture,
    review_diff_batch::{GitReviewDiffBatchContext, load_review_diff_batches},
    review_document_registry::{
        GitReviewDocumentRegistry, GitReviewDocumentSource, RegisterGitReviewDocumentInput,
        RegisteredGitReviewChange, RegisteredGitReviewFile,
    },
    runtime::{GitRuntime, GitRuntimeOptions},
    temporary_index::TemporaryGitIndexEnvironment,
    tests::with_git_operation,
    working_path_token::{WorkingPathTokenInputs, capture_working_path_tokens},
    working_tree_comparison::{create_untracked_summary_budget, summarize_untracked_file},
};

thread_local! {
    static METADATA_ENTRIES: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

pub(in crate::git) fn record_metadata_entry(path: &str) {
    METADATA_ENTRIES.with_borrow_mut(|entries| {
        if let Some(entries) = entries {
            entries.push(path.into());
        }
    });
}

async fn trace_metadata<T>(action: impl Future<Output = T>) -> (T, Vec<String>) {
    struct ClearOnDrop;
    impl Drop for ClearOnDrop {
        fn drop(&mut self) {
            METADATA_ENTRIES.take();
        }
    }
    assert!(METADATA_ENTRIES.replace(Some(Vec::new())).is_none());
    let _clear = ClearOnDrop;
    let result = action.await;
    (result, METADATA_ENTRIES.take().unwrap())
}

struct Fixture {
    repo: GitFixture,
    outside: tempfile::TempDir,
    _config: tempfile::TempDir,
    git: GitRuntime,
}

impl Fixture {
    async fn new() -> Self {
        let repo = GitFixture::with_commit().await;
        let parent = repo.path().parent().unwrap();
        let outside = tempfile::tempdir_in(parent).unwrap();
        let config = tempfile::tempdir().unwrap();
        let git = GitRuntime::new(GitRuntimeOptions {
            protected_roots: garcon_base::private_file::host_protected_paths(
                config.path().to_str().unwrap(),
                None,
            ),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "git-path-safety".into(),
            },
            project_base_path: parent.to_str().unwrap().into(),
            child_environment: None,
            review_registry: None,
            assert_available: None,
        });
        Self {
            repo,
            outside,
            _config: config,
            git,
        }
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    async fn directory_file(&self, text: &str) {
        fs::create_dir(self.repo.path().join("dir")).await.unwrap();
        fs::write(self.repo.path().join("dir/file.txt"), text)
            .await
            .unwrap();
        self.repo.run(&["add", "dir/file.txt"]).await;
    }

    async fn stage(&self, paths: &[&str], mode: GitStageMode) -> ExecutorResult<()> {
        self.git
            .stage_paths(
                StagePathsOptions {
                    project_path: self.project().into(),
                    paths: paths.iter().map(|path| (*path).to_owned()).collect(),
                    mode,
                },
                None,
            )
            .await
            .map(|_| ())
    }

    async fn commit(&self, file: &str, message: &str) -> ExecutorResult<()> {
        self.git
            .commit(
                CommitOptions {
                    project_path: self.project().into(),
                    message: message.into(),
                    files: vec![file.into()],
                },
                None,
            )
            .await
            .map(|_| ())
    }

    async fn history(&self, file: &str) -> ExecutorResult<String> {
        let response = self
            .git
            .get_file_history(
                FileHistoryOptions {
                    project_path: self.project().into(),
                    file: file.into(),
                    limit: None,
                },
                None,
            )
            .await?;
        Ok(response.result.commits[0].subject.clone())
    }

    async fn blame(&self, file: &str) -> ExecutorResult<String> {
        let response = self
            .git
            .get_blame(
                BlameOptions {
                    project_path: self.project().into(),
                    file: file.into(),
                    reference: Some("HEAD".into()),
                    limit: Some(1),
                },
                None,
            )
            .await?;
        Ok(response.result.lines[0].content.clone())
    }

    async fn workbench(&self, mode: GitReviewMode) -> GitReviewDocumentRef {
        let snapshot = self
            .git
            .get_workbench_snapshot(
                GitWorkbenchSnapshotOptions {
                    project_path: self.project().into(),
                    mode,
                    context: 2,
                    selected_file: OptionalNullable::ABSENT,
                    body_candidate_count: None,
                },
                None,
            )
            .await
            .unwrap();
        let GitWorkbenchSnapshotResponse::Ready(ready) = snapshot.result else {
            panic!("expected a ready workbench: {:?}", snapshot.result);
        };
        GitReviewDocumentRef {
            executor_id: snapshot.scope.executor_id,
            instance_id: snapshot.scope.instance_id,
            document_id: ready.review_summary.document_id,
        }
    }

    async fn bodies(
        &self,
        document: GitReviewDocumentRef,
        files: &[&str],
    ) -> IndexMap<String, GitReviewFilePatchBody> {
        let response = self
            .git
            .get_review_document_file_bodies(
                ExecutionGitReviewDocumentFileBodiesOptions {
                    project_path: self.project().into(),
                    document,
                    files: files.iter().map(|file| (*file).to_owned()).collect(),
                    purpose: GitReviewBodyPurpose::Visible,
                },
                None,
            )
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready {
            files,
            errors,
            deferred_files,
            ..
        } = response.result
        else {
            panic!("expected ready bodies: {:?}", response.result);
        };
        assert!(errors.is_empty(), "{errors:?}");
        assert!(deferred_files.is_empty(), "{deferred_files:?}");
        files
    }
}

fn assert_outside_base<T>(result: ExecutorResult<T>) {
    let error = result.err().expect("expected an outside-base error");
    assert_eq!(
        error.downcast_ref::<GitServiceError>().unwrap().code,
        GitServiceErrorCode::GIT_OUTSIDE_BASE
    );
}

#[tokio::test]
async fn whole_file_staging_and_selected_commit_preserve_outside_and_dangling_leaf_symlinks() {
    LocalSet::new()
        .run_until(async {
            for kind in ["outside", "dangling"] {
                let fixture = Fixture::new().await;
                let target = fixture.outside.path().join(kind);
                if kind == "outside" {
                    fs::write(&target, "not link contents\n").await.unwrap();
                }
                for link in ["staged-link", "committed-link"] {
                    fs::symlink(&target, fixture.repo.path().join(link))
                        .await
                        .unwrap();
                }
                fixture
                    .stage(&["staged-link"], GitStageMode::Stage)
                    .await
                    .unwrap();
                assert!(
                    fixture
                        .repo
                        .run(&["ls-files", "-s", "staged-link"])
                        .await
                        .starts_with("120000 ")
                );
                assert_eq!(
                    fixture.repo.run(&["show", ":staged-link"]).await,
                    target.to_str().unwrap()
                );
                fixture
                    .commit("committed-link", "Commit a symlink")
                    .await
                    .unwrap();
                assert!(
                    fixture
                        .repo
                        .run(&["ls-tree", "HEAD", "committed-link"])
                        .await
                        .starts_with("120000 ")
                );
                assert_eq!(
                    fixture.repo.run(&["show", "HEAD:committed-link"]).await,
                    target.to_str().unwrap()
                );
                assert_eq!(
                    fixture.repo.run(&["diff", "--cached", "--name-only"]).await,
                    "staged-link\n"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn immutable_history_ignores_a_current_symlink() {
    LocalSet::new()
        .run_until(async {
            for replacement in ["leaf", "parent", "missing-parent"] {
                let fixture = Fixture::new().await;
                fixture.directory_file("historical content\n").await;
                fixture.repo.run(&["commit", "-m", "Historical file"]).await;
                let outside = fixture.outside.path();
                fs::write(outside.join("file.txt"), "outside content\n")
                    .await
                    .unwrap();
                let repo = fixture.repo.path();
                let path = "dir/file.txt";
                if replacement == "leaf" {
                    fs::remove_file(repo.join(path)).await.unwrap();
                    fs::symlink(outside.join("file.txt"), repo.join(path))
                        .await
                        .unwrap();
                } else {
                    fs::remove_dir_all(repo.join("dir")).await.unwrap();
                    let target = if replacement == "parent" {
                        outside.to_owned()
                    } else {
                        outside.join("missing")
                    };
                    fs::symlink(target, repo.join("dir")).await.unwrap();
                }
                let snapshot = fixture
                    .git
                    .get_commit_snapshot(
                        GitCommitSnapshotOptions {
                            project_path: fixture.project().into(),
                            commit: "HEAD".into(),
                            parent: OptionalNullable::ABSENT,
                            context: Some(2),
                            body_candidate_count: None,
                        },
                        None,
                    )
                    .await
                    .unwrap();
                let GitCommitSnapshotResponse::Ready(ready) = snapshot.result else {
                    panic!("expected a ready commit: {:?}", snapshot.result);
                };
                let document = GitReviewDocumentRef {
                    executor_id: snapshot.scope.executor_id,
                    instance_id: snapshot.scope.instance_id,
                    document_id: ready.document_id,
                };
                let bodies = fixture.bodies(document, &[path]).await;
                let patch = bodies[path].patch.as_ref().unwrap();
                assert!(patch.contains("+historical content"));
                assert!(!patch.contains("outside content"));
                assert_eq!(fixture.history(path).await.unwrap(), "Historical file");
                assert_eq!(fixture.blame(path).await.unwrap(), "historical content");
            }
        })
        .await;
}

#[tokio::test]
async fn working_review_treats_descendants_of_a_directory_symlink_as_deleted() {
    LocalSet::new()
        .run_until(async {
            for replacement in ["outside", "dangling"] {
                let fixture = Fixture::new().await;
                fixture.directory_file("tracked descendant\n").await;
                fixture.repo.run(&["commit", "-m", "Track directory"]).await;
                let target = fixture.outside.path().join(replacement);
                if replacement == "outside" {
                    fs::create_dir(&target).await.unwrap();
                    fs::write(target.join("file.txt"), "outside secret\n")
                        .await
                        .unwrap();
                }
                let dir = fixture.repo.path().join("dir");
                fs::remove_dir_all(&dir).await.unwrap();
                fs::symlink(target, dir).await.unwrap();
                fs::write(fixture.repo.path().join("a.txt"), "unrelated change\n")
                    .await
                    .unwrap();
                let path = "dir/file.txt";
                let (bodies, metadata) = trace_metadata(async {
                    let document = fixture.workbench(GitReviewMode::Working).await;
                    fixture.bodies(document, &[path, "a.txt"]).await
                })
                .await;
                let patch = bodies[path].patch.as_ref().unwrap();
                assert!(patch.contains("-tracked descendant"));
                assert!(!patch.contains("outside secret"));
                assert!(
                    bodies["a.txt"]
                        .patch
                        .as_ref()
                        .unwrap()
                        .contains("+unrelated change")
                );
                assert!(
                    metadata.iter().any(|entry| entry.ends_with("/a.txt")),
                    "metadata observer inactive"
                );
                assert!(
                    !metadata
                        .iter()
                        .any(|entry| entry.ends_with("/dir/file.txt")),
                    "{metadata:?}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn index_only_review_and_unstaging_ignore_current_parent_symlinks() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.directory_file("staged content\n").await;
            let dir = fixture.repo.path().join("dir");
            fs::remove_dir_all(&dir).await.unwrap();
            fs::symlink(fixture.outside.path(), dir).await.unwrap();
            let path = "dir/file.txt";
            let document = fixture.workbench(GitReviewMode::Staged).await;
            let bodies = fixture.bodies(document, &[path]).await;
            assert!(
                bodies[path]
                    .patch
                    .as_ref()
                    .unwrap()
                    .contains("+staged content")
            );
            fixture.stage(&[path], GitStageMode::Unstage).await.unwrap();
            assert_eq!(fixture.repo.run(&["ls-files", path]).await, "");
        })
        .await;
}

#[tokio::test]
async fn lexical_escapes_and_working_operations_through_outside_parents_remain_forbidden() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let outside = fixture.outside.path().join("outside.txt");
            fs::write(&outside, "outside\n").await.unwrap();
            fs::symlink(fixture.outside.path(), fixture.repo.path().join("link"))
                .await
                .unwrap();
            for file in ["../outside.txt", outside.to_str().unwrap()] {
                assert_outside_base(fixture.history(file).await);
                assert_outside_base(fixture.blame(file).await);
            }
            let select = |file: &str| FileOptions {
                project_path: fixture.project().into(),
                file: file.into(),
            };
            for file in ["../outside.txt", "link/outside.txt"] {
                assert_outside_base(fixture.stage(&[file], GitStageMode::Stage).await);
                assert_outside_base(fixture.commit(file, "No escape").await);
                assert_outside_base(fixture.git.get_conflict_details(select(file), None).await);
            }
            fs::symlink(&outside, fixture.repo.path().join("leaf"))
                .await
                .unwrap();
            assert_outside_base(fixture.git.get_conflict_details(select("leaf"), None).await);
            assert_outside_base(fixture.git.delete_untracked(select("leaf"), None).await);
            assert_eq!(fs::read_to_string(outside).await.unwrap(), "outside\n");
        })
        .await;
}

#[tokio::test]
async fn content_and_metadata_sinks_reject_outside_parents_before_accessing_the_entry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let project = fixture.project();
            let path = "link/secret.txt";
            fs::write(
                fixture.outside.path().join("secret.txt"),
                "outside secret\n",
            )
            .await
            .unwrap();
            fs::symlink(fixture.outside.path(), fixture.repo.path().join("link"))
                .await
                .unwrap();
            let (result, metadata) = trace_metadata(with_git_operation(
                project,
                None,
                None,
                false,
                |signal| async move {
                    let path = path.to_owned();
                    let error = capture_working_path_tokens(
                        project,
                        std::slice::from_ref(&path),
                        WorkingPathTokenInputs {
                            status_entries: Some(&[]),
                            index_entries_by_path: Some(&IndexMap::new()),
                            ..Default::default()
                        },
                        Some(signal.clone()),
                    )
                    .await
                    .unwrap_err();
                    assert!(is_project_boundary_error(error.as_ref()), "{error}");
                    let mut budget = create_untracked_summary_budget();
                    assert!(
                        summarize_untracked_file(project, &path, &mut budget, Some(&signal))
                            .await
                            .unwrap()
                            .unsupported
                    );
                    let registry = GitReviewDocumentRegistry::default();
                    let doc = registry
                        .register(RegisterGitReviewDocumentInput {
                            source_cache_key: "untracked-boundary".into(),
                            project_path: project.into(),
                            repo_root: project.into(),
                            context: 2,
                            source: GitReviewDocumentSource::Workbench {
                                mode: GitReviewMode::Working,
                                staged_base_hash: "HEAD".into(),
                                fingerprint: "test".into(),
                            },
                            files: vec![RegisteredGitReviewFile {
                                path: path.clone(),
                                original_path: None,
                                change: RegisteredGitReviewChange::Workbench {
                                    index_status: "?".into(),
                                    work_tree_status: "?".into(),
                                },
                                category: GitFileReviewCategory::Normal,
                                additions: JsSafeU64::new(1).unwrap(),
                                deletions: JsSafeU64::ZERO,
                                estimated_rows: JsSafeU64::new(2).unwrap(),
                                body_state: GitReviewBodyState::Unloaded,
                                body_fingerprint: "test".into(),
                                is_binary: false,
                                is_too_large: false,
                                limit_reason: None,
                                limit_message: None,
                            }],
                            working_path_tokens: IndexMap::new(),
                        })
                        .unwrap();
                    let context = GitReviewDiffBatchContext {
                        trace: None,
                        signal: Some(&signal),
                        metrics: None,
                        temporary_index: &TemporaryGitIndexEnvironment::default(),
                    };
                    let loaded = load_review_diff_batches(
                        &doc,
                        &[&doc.files_by_path[&path]],
                        &context,
                        Default::default(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(loaded.bodies.len(), 1);
                    assert_eq!(loaded.bodies[0].body_state, GitReviewBodyState::Error);
                    assert!(loaded.bodies[0].patch.is_none());
                    Ok(())
                },
            ))
            .await;
            result.unwrap();
            assert!(metadata.is_empty(), "{metadata:?}");
        })
        .await;
}

#[tokio::test]
async fn whole_file_staging_treats_pathspec_metacharacters_as_literal_file_names() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            for file in ["*.txt", "other.txt", ":(glob)*"] {
                fs::write(fixture.repo.path().join(file), "untracked\n")
                    .await
                    .unwrap();
            }
            fixture
                .stage(&["*.txt", ":(glob)*"], GitStageMode::Stage)
                .await
                .unwrap();
            assert_eq!(
                fixture
                    .repo
                    .run(&["diff", "--cached", "--name-only"])
                    .await
                    .lines()
                    .collect::<Vec<_>>(),
                ["*.txt", ":(glob)*"]
            );
        })
        .await;
}
