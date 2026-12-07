use std::{cell::Cell, time::Duration};

use garcon_base::errors::{NamedError, SharedDiagnosticError};
use garcon_contract::git::{
    GitComparisonMode, GitComparisonRevisionEndpoint, GitComparisonRevisionKind,
    GitComparisonSnapshotOptions, GitComparisonSnapshotReady, GitComparisonSnapshotResponse,
    GitComparisonToEndpoint, GitReviewFileSummary, GitWorkbenchSnapshotOptions,
    GitWorkbenchSnapshotReady, GitWorkbenchSnapshotResponse,
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::OptionalNullable;
use tokio::{fs, sync::oneshot, time::timeout};

use super::*;
use crate::git::{
    comparison::ComparisonOperations,
    diff_engine::DiffEngine,
    operation_context::with_git_operation,
    review_document_service::testing::{Hook, PrefetchPhase},
};

struct Fixture {
    repo: GitFixture,
    engine: DiffEngine,
    compare: ComparisonOperations,
    operations: GitReviewDocumentOperations,
    temporary_index: TemporaryGitIndexEnvironment,
}

impl Fixture {
    async fn new() -> Self {
        Self::observed(None).await
    }

    async fn observed(hook: Option<Hook>) -> Self {
        let repo = GitFixture::with_commit().await;
        fs::write(repo.path().join("b.txt"), "initial b.txt\n")
            .await
            .unwrap();
        repo.run(&["add", "b.txt"]).await;
        repo.run(&["commit", "-m", "add b"]).await;
        let registry = Rc::new(GitReviewDocumentRegistry::default());
        Self {
            repo,
            engine: DiffEngine::new(registry.clone()),
            compare: ComparisonOperations::new(registry.clone(), None),
            operations: GitReviewDocumentOperations::new_observed(registry, hook),
            temporary_index: TemporaryGitIndexEnvironment::default(),
        }
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    async fn put(&self, path: &str, text: &str) {
        fs::write(self.repo.path().join(path), text).await.unwrap();
    }

    fn context<'a>(
        &'a self,
        trace: Option<&'a RefCell<Vec<crate::git::types::GitCommandTrace>>>,
    ) -> GitReviewDiffBatchContext<'a> {
        GitReviewDiffBatchContext {
            trace,
            signal: None,
            metrics: None,
            temporary_index: &self.temporary_index,
        }
    }

    async fn workbench(&self, mode: GitReviewMode) -> Box<GitWorkbenchSnapshotReady> {
        let result = self
            .engine
            .get_workbench_snapshot(
                &GitWorkbenchSnapshotOptions {
                    project_path: self.project().into(),
                    mode,
                    context: 3,
                    selected_file: OptionalNullable::ABSENT,
                    body_candidate_count: None,
                },
                &self.context(None),
            )
            .await
            .unwrap();
        let GitWorkbenchSnapshotResponse::Ready(snapshot) = result else {
            panic!("{result:?}");
        };
        snapshot
    }

    async fn comparison(
        &self,
        from: &str,
        to: GitComparisonToEndpoint,
    ) -> Box<GitComparisonSnapshotReady> {
        let result = self
            .compare
            .get_comparison_snapshot(
                &GitComparisonSnapshotOptions {
                    project_path: self.project().into(),
                    from: GitComparisonRevisionEndpoint {
                        kind: GitComparisonRevisionKind::Revision,
                        revision: from.into(),
                    },
                    to,
                    mode: GitComparisonMode::Direct,
                    context: Some(3),
                    body_candidate_count: None,
                },
                &self.context(None),
            )
            .await
            .unwrap();
        let GitComparisonSnapshotResponse::Ready(snapshot) = result else {
            panic!("{result:?}");
        };
        snapshot
    }

    fn request(
        &self,
        document_id: &str,
        files: &[&str],
        purpose: GitReviewBodyPurpose,
    ) -> GitReviewDocumentFileBodiesOptions {
        GitReviewDocumentFileBodiesOptions {
            project_path: self.project().into(),
            document_id: document_id.into(),
            files: files.iter().map(|f| (*f).into()).collect(),
            purpose,
        }
    }

    async fn read(&self, document: &str, files: &[&str]) -> ExecutorResult<Response> {
        self.operations
            .get_review_document_file_bodies(
                &self.request(document, files, GitReviewBodyPurpose::Visible),
                &self.context(None),
            )
            .await
    }

    async fn tracked_prefetch(
        &self,
        document: &str,
        file: &str,
        caller: Option<&AbortSignal>,
    ) -> ExecutorResult<Response> {
        with_git_operation(self.project(), caller, None, false, |signal| async move {
            self.operations
                .get_review_document_file_bodies(
                    &self.request(document, &[file], GitReviewBodyPurpose::Prefetch),
                    &GitReviewDiffBatchContext {
                        signal: Some(&signal),
                        ..self.context(None)
                    },
                )
                .await
        })
        .await
    }
}

fn rename_summary<'a>(
    snapshot: &'a GitWorkbenchSnapshotReady,
    from: &str,
    to: &str,
) -> &'a GitReviewFileSummary {
    let summary = snapshot
        .review_summary
        .files
        .iter()
        .find(|file| file.path == to)
        .unwrap();
    assert_eq!(summary.original_path.as_deref(), Some(from));
    summary
}

fn one_body(response: Response, path: &str) -> GitReviewFilePatchBody {
    let Response::Ready {
        mut files,
        deferred_files,
        ..
    } = response
    else {
        panic!("{response:?}");
    };
    assert!(deferred_files.is_empty(), "{deferred_files:?}");
    files.shift_remove(path).unwrap()
}

struct FirstPrefetch {
    entered: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
    loads: Rc<Cell<usize>>,
}

fn hold_first_prefetch() -> (Hook, FirstPrefetch) {
    let (entered, started) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let barrier = Rc::new(RefCell::new(Some((entered, resume))));
    let loads = Rc::new(Cell::new(0));
    let hook: Hook = Rc::new({
        let loads = loads.clone();
        move |phase| {
            let next = if phase == PrefetchPhase::Loading {
                loads.set(loads.get() + 1);
                barrier.borrow_mut().take()
            } else {
                None
            };
            Box::pin(async move {
                if let Some((entered, resume)) = next {
                    entered.send(()).unwrap();
                    resume.await.unwrap();
                }
            })
        }
    });
    (
        hook,
        FirstPrefetch {
            entered: started,
            release,
            loads,
        },
    )
}

fn abort_reason(index: usize) -> SharedDiagnosticError {
    SharedDiagnosticError::from_diagnostic(NamedError {
        name: "Error".into(),
        message: format!("Cancelled prefetch {index}"),
        code: None,
    })
}

#[tokio::test]
async fn settles_cancelled_queued_prefetches_before_the_active_body_load_completes() {
    LocalSet::new()
        .run_until(async {
            let (hook, hold) = hold_first_prefetch();
            let fixture = Fixture::observed(Some(hook)).await;
            fixture.put("a.txt", "changed a\n").await;
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            let document = &snapshot.review_summary.document_id;
            let first = fixture.tracked_prefetch(document, "a.txt", None);
            tokio::pin!(first);
            timeout(Duration::from_secs(5), async {
            tokio::select! {
                entered = hold.entered => entered.unwrap(),
                response = &mut first => panic!("prefetch ended before body load: {response:?}"),
            }
        }).await.unwrap();
            let callers: Vec<_> = (0..7)
                .map(|i| (AbortSignal::new(), abort_reason(i)))
                .collect();
            callers[0].0.abort(callers[0].1.clone());
            let queued = futures::future::join_all(
                callers
                    .iter()
                    .map(|(caller, _)| fixture.tracked_prefetch(document, "a.txt", Some(caller))),
            );
            tokio::pin!(queued);
            assert!(futures::poll!(&mut queued).is_pending());
            for (caller, reason) in &callers {
                caller.abort(reason.clone());
            }
            let results = timeout(Duration::from_secs(1), queued).await.unwrap();
            for (index, (result, (_, reason))) in results.into_iter().zip(&callers).enumerate() {
                let error = result.unwrap_err();
                assert_eq!(error.to_string(), reason.to_string(), "prefetch {index}");
                assert!(std::ptr::eq(
                    error.source().unwrap(),
                    std::error::Error::source(reason).unwrap()
                ));
            }
            assert_eq!(hold.loads.get(), 1);
            hold.release.send(()).unwrap();
            assert_eq!(
                one_body(first.await.unwrap(), "a.txt").body_state,
                GitReviewBodyState::Loaded
            );
        })
        .await;
}

#[tokio::test]
async fn retains_each_queued_prefetch_operation_context_after_the_preceding_request_settles() {
    LocalSet::new()
        .run_until(async {
            let (hook, hold) = hold_first_prefetch();
            let fixture = Fixture::observed(Some(hook)).await;
            fixture.put("a.txt", "changed a\n").await;
            fixture.put("b.txt", "changed b\n").await;
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            let document = &snapshot.review_summary.document_id;
            let first = fixture.tracked_prefetch(document, "a.txt", None);
            tokio::pin!(first);
            timeout(Duration::from_secs(5), async {
            tokio::select! {
                entered = hold.entered => entered.unwrap(),
                response = &mut first => panic!("prefetch ended before body load: {response:?}"),
            }
        }).await.unwrap();
            let second = fixture.tracked_prefetch(document, "b.txt", None);
            tokio::pin!(second);
            assert!(futures::poll!(&mut second).is_pending());
            assert_eq!(hold.loads.get(), 1);
            hold.release.send(()).unwrap();
            let (first, second) = timeout(Duration::from_secs(5), async {
                tokio::join!(first, second)
            })
            .await
            .unwrap();
            assert_eq!(
                one_body(first.unwrap(), "a.txt").body_state,
                GitReviewBodyState::Loaded
            );
            assert!(
                one_body(second.unwrap(), "b.txt")
                    .patch
                    .unwrap()
                    .contains("+changed b")
            );
            assert_eq!(hold.loads.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn loads_multiple_revision_files_through_one_compact_body_batch() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "changed a\n").await;
            fixture.put("b.txt", "changed b\n").await;
            fixture.repo.run(&["commit", "-am", "change"]).await;
            let snapshot = fixture
                .comparison(
                    "HEAD~1",
                    GitComparisonToEndpoint::Revision {
                        revision: "HEAD".into(),
                    },
                )
                .await;
            let request = fixture.request(
                &snapshot.document_id,
                &["a.txt", "b.txt"],
                GitReviewBodyPurpose::Visible,
            );
            for expected_count in [1, 0] {
                let trace = RefCell::new(Vec::new());
                let response = fixture
                    .operations
                    .get_review_document_file_bodies(&request, &fixture.context(Some(&trace)))
                    .await
                    .unwrap();
                let Response::Ready {
                    files,
                    errors,
                    deferred_files,
                    ..
                } = response
                else {
                    panic!("{response:?}");
                };
                assert!(errors.is_empty() && deferred_files.is_empty());
                assert_eq!(files.len(), 2);
                assert!(
                    files["a.txt"]
                        .patch
                        .as_deref()
                        .unwrap()
                        .contains("+changed a")
                );
                assert!(
                    serde_json::to_value(&files["a.txt"])
                        .unwrap()
                        .get("rows")
                        .is_none()
                );
                assert_eq!(
                    trace
                        .borrow()
                        .iter()
                        .filter(|entry| entry.args[0] == "diff")
                        .count(),
                    expected_count
                );
            }
        })
        .await;
}

#[tokio::test]
async fn caps_cached_responses_without_caching_collection_limit_sentinels() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let paths = ["a.txt", "b.txt", "c.txt", "d.txt"];
            for path in ["c.txt", "d.txt"] {
                fixture.put(path, "old\n").await;
            }
            fixture.repo.run(&["add", "c.txt", "d.txt"]).await;
            fixture.repo.run(&["commit", "-m", "base"]).await;
            for path in paths {
                fixture
                    .put(
                        path,
                        &(0..34_000)
                            .map(|index| format!("{path}:{index}\n"))
                            .collect::<String>(),
                    )
                    .await;
            }
            fixture.repo.run(&["commit", "-am", "large change"]).await;
            let snapshot = fixture
                .comparison(
                    "HEAD~1",
                    GitComparisonToEndpoint::Revision {
                        revision: "HEAD".into(),
                    },
                )
                .await;
            let document = &snapshot.document_id;
            let first = fixture.read(document, &paths).await.unwrap();
            let Response::Ready {
                files,
                deferred_files,
                ..
            } = first
            else {
                panic!("{first:?}");
            };
            assert_eq!(
                files.keys().map(String::as_str).collect::<Vec<_>>(),
                paths[..2]
            );
            assert_eq!(deferred_files, paths[2..]);
            for (requested, expected_count, deferred) in [
                (&paths[2..3], 1, &paths[3..3]),
                (&paths[..3], 0, &paths[2..3]),
            ] {
                let trace = RefCell::new(Vec::new());
                let response = fixture
                    .operations
                    .get_review_document_file_bodies(
                        &fixture.request(document, requested, GitReviewBodyPurpose::Visible),
                        &fixture.context(Some(&trace)),
                    )
                    .await
                    .unwrap();
                let Response::Ready {
                    files,
                    deferred_files,
                    ..
                } = response
                else {
                    panic!("{response:?}");
                };
                if deferred.is_empty() {
                    assert_eq!(files["c.txt"].body_state, GitReviewBodyState::Loaded);
                } else {
                    assert!(!files.contains_key("c.txt"));
                }
                assert_eq!(deferred_files, deferred);
                assert_eq!(
                    trace
                        .borrow()
                        .iter()
                        .filter(|entry| entry.args[0] == "diff")
                        .count(),
                    expected_count
                );
            }
        })
        .await;
}

#[tokio::test]
async fn retries_transient_body_errors_instead_of_caching_them() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            repo.run(&["init", "-b", "main"]).await;
            let path = repo.path().to_str().unwrap();
            let registration = Registration {
                project_path: path,
                repo_root: path,
                source_cache_key: "comparison:transient-body",
                context: 3,
                source: GitReviewDocumentSource::ComparisonRevisions {
                    effective_from_hash: "base".into(),
                    to_hash: "target".into(),
                },
                files: vec![review_file(
                    "retry.txt",
                    GitCommitFileStatus::Added,
                    "?",
                    2.0,
                )],
            };
            let registry = Rc::new(GitReviewDocumentRegistry::default());
            let document = registration.register(&registry);
            let operations = GitReviewDocumentOperations::new(registry);
            let request = GitReviewDocumentFileBodiesOptions {
                project_path: path.into(),
                files: vec!["retry.txt".into()],
                document_id: document.id.clone(),
                purpose: GitReviewBodyPurpose::Visible,
            };
            let context = GitReviewDiffBatchContext {
                trace: None,
                signal: None,
                metrics: None,
                temporary_index: &TemporaryGitIndexEnvironment::default(),
            };
            let first = one_body(
                operations
                    .get_review_document_file_bodies(&request, &context)
                    .await
                    .unwrap(),
                "retry.txt",
            );
            assert_eq!(first.body_state, GitReviewBodyState::Error);
            fs::write(repo.path().join("retry.txt"), "available now\n")
                .await
                .unwrap();
            let retried = one_body(
                operations
                    .get_review_document_file_bodies(&request, &context)
                    .await
                    .unwrap(),
                "retry.txt",
            );
            assert_eq!(retried.body_state, GitReviewBodyState::Loaded);
            assert!(retried.patch.unwrap().contains("+available now"));
        })
        .await;
}

#[tokio::test]
async fn validates_only_requested_working_tree_paths() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        fixture.put("a.txt", "changed a\n").await;
        fixture.put("b.txt", "changed b\n").await;
        let snapshot = fixture.comparison("HEAD", GitComparisonToEndpoint::WorkingTree).await;
        fixture.put("b.txt", "changed b again\n").await;
        assert_eq!(one_body(fixture.read(&snapshot.document_id, &["a.txt"]).await.unwrap(), "a.txt").body_state, GitReviewBodyState::Loaded);
        fixture.put("a.txt", "changed a again\n").await;
        assert!(matches!(fixture.read(&snapshot.document_id, &["a.txt"]).await.unwrap(), Response::Stale { changed_paths, .. } if changed_paths == ["a.txt"]));
    }).await;
}

#[tokio::test]
async fn loads_working_tree_bodies_for_files_that_are_clean_against_head() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "committed change\n").await;
            fixture.repo.run(&["commit", "-am", "change a"]).await;
            let snapshot = fixture
                .comparison("HEAD~1", GitComparisonToEndpoint::WorkingTree)
                .await;
            let body = one_body(
                fixture
                    .read(&snapshot.document_id, &["a.txt"])
                    .await
                    .unwrap(),
                "a.txt",
            );
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert!(body.patch.unwrap().contains("+committed change"));
        })
        .await;
}

#[tokio::test]
async fn validates_the_source_path_of_a_mutable_rename() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        fixture.repo.run(&["mv", "a.txt", "renamed.txt"]).await;
        let snapshot = fixture.comparison("HEAD", GitComparisonToEndpoint::WorkingTree).await;
        assert!(snapshot.files.iter().any(|file| file.path == "renamed.txt" && file.original_path.as_deref() == Some("a.txt")));
        fixture.put("a.txt", "recreated source path\n").await;
        assert!(matches!(fixture.read(&snapshot.document_id, &["renamed.txt"]).await.unwrap(), Response::Stale { changed_paths, .. } if changed_paths == ["a.txt"]));
    }).await;
}

async fn rename_fixture(tracked_destination: bool) -> Fixture {
    let fixture = Fixture::new().await;
    fixture
        .repo
        .run(&["config", "status.renames", "true"])
        .await;
    fs::copy(
        fixture.repo.path().join("a.txt"),
        fixture.repo.path().join("dst.txt"),
    )
    .await
    .unwrap();
    if tracked_destination {
        fixture.repo.run(&["add", "dst.txt"]).await;
        fixture.repo.run(&["commit", "-m", "add dst"]).await;
        fixture.repo.run(&["rm", "--cached", "dst.txt"]).await;
    }
    fixture.repo.run(&["add", "-N", "dst.txt"]).await;
    fs::remove_file(fixture.repo.path().join("a.txt"))
        .await
        .unwrap();
    let status = if tracked_destination { "DR" } else { " R" };
    assert_eq!(
        fixture.repo.run(&["status", "--porcelain"]).await,
        format!("{status} a.txt -> dst.txt\n")
    );
    fixture
}

async fn load_working_rename(tracked_destination: bool) {
    let fixture = rename_fixture(tracked_destination).await;
    let snapshot = fixture.workbench(GitReviewMode::Working).await;
    rename_summary(&snapshot, "a.txt", "dst.txt");
    let body = one_body(
        fixture
            .read(&snapshot.snapshot_id, &["dst.txt"])
            .await
            .unwrap(),
        "dst.txt",
    );
    assert_eq!(body.body_state, GitReviewBodyState::Loaded);
    assert!(!body.patch.unwrap().is_empty());
}

#[tokio::test]
async fn loads_workbench_rename_bodies_whose_source_still_sits_in_the_index() {
    LocalSet::new().run_until(load_working_rename(true)).await;
}

#[tokio::test]
async fn loads_workbench_unstaged_rename_bodies_through_an_intent_to_add_destination() {
    LocalSet::new().run_until(load_working_rename(false)).await;
}

#[tokio::test]
async fn loads_unstaged_edits_to_a_staged_rename_without_a_mirrored_rename_source() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.repo.run(&["mv", "a.txt", "renamed.txt"]).await;
            fixture.put("renamed.txt", "renamed and edited\n").await;
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            rename_summary(&snapshot, "a.txt", "renamed.txt");
            let body = one_body(
                fixture
                    .read(&snapshot.snapshot_id, &["renamed.txt"])
                    .await
                    .unwrap(),
                "renamed.txt",
            );
            assert!(body.patch.unwrap().contains("+renamed and edited"));
        })
        .await;
}

#[tokio::test]
async fn loads_the_staged_deletion_behind_a_worktree_rename_destination() {
    LocalSet::new()
        .run_until(async {
            let fixture = rename_fixture(true).await;
            let snapshot = fixture.workbench(GitReviewMode::Staged).await;
            assert_eq!(
                rename_summary(&snapshot, "a.txt", "dst.txt").index_status,
                "D"
            );
            let body = one_body(
                fixture
                    .read(&snapshot.snapshot_id, &["dst.txt"])
                    .await
                    .unwrap(),
                "dst.txt",
            );
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert!(body.patch.unwrap().contains("-one"));
        })
        .await;
}

#[tokio::test]
async fn loads_the_worktree_deletion_of_a_staged_rename_destination() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture
                .repo
                .run(&["config", "status.renames", "true"])
                .await;
            fixture.repo.run(&["mv", "a.txt", "renamed.txt"]).await;
            fs::remove_file(fixture.repo.path().join("renamed.txt"))
                .await
                .unwrap();
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            assert_eq!(
                rename_summary(&snapshot, "a.txt", "renamed.txt").work_tree_status,
                "D"
            );
            let body = one_body(
                fixture
                    .read(&snapshot.snapshot_id, &["renamed.txt"])
                    .await
                    .unwrap(),
                "renamed.txt",
            );
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert!(body.patch.unwrap().contains("-one"));
        })
        .await;
}

#[tokio::test]
async fn returns_a_typed_response_for_an_expired_document() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        assert!(matches!(fixture.read("missing", &["a.txt"]).await.unwrap(), Response::DocumentExpired { document_id, .. } if document_id == "missing"));
    }).await;
}

#[tokio::test]
async fn rejects_files_outside_the_registered_review() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "changed a\n").await;
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            let error = fixture
                .read(&snapshot.snapshot_id, &["not-in-review.txt"])
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("does not contain not-in-review.txt")
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn does_not_follow_untracked_symbolic_links_while_loading_bodies() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fs::symlink("a.txt", fixture.repo.path().join("linked.txt"))
                .await
                .unwrap();
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            let body = one_body(
                fixture
                    .read(&snapshot.snapshot_id, &["linked.txt"])
                    .await
                    .unwrap(),
                "linked.txt",
            );
            assert_eq!(body.body_state, GitReviewBodyState::TooLarge);
            assert_eq!(
                body.limit_reason,
                Some(GitReviewLimitReason::UnsupportedFileKind)
            );
            assert!(body.patch.is_none());
        })
        .await;
}

#[tokio::test]
async fn keeps_conflicted_workbench_files_terminal_instead_of_parsing_combined_diffs() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.repo.run(&["checkout", "-b", "other"]).await;
            fixture.put("a.txt", "other\n").await;
            fixture.repo.run(&["commit", "-am", "other"]).await;
            fixture.repo.run(&["checkout", "main"]).await;
            fixture.put("a.txt", "current\n").await;
            fixture.repo.run(&["commit", "-am", "current"]).await;
            let merge = Command::new("git")
                .current_dir(fixture.repo.path())
                .args(["merge", "other"])
                .env("GIT_EDITOR", "true")
                .output()
                .await
                .unwrap();
            assert_eq!(merge.status.code(), Some(1));
            let snapshot = fixture.workbench(GitReviewMode::Working).await;
            let conflict = snapshot
                .review_summary
                .files
                .iter()
                .find(|file| file.path == "a.txt")
                .unwrap();
            assert_eq!(conflict.body_state, GitReviewBodyState::TooLarge);
            assert_eq!(
                conflict.limit_reason,
                Some(GitReviewLimitReason::UnsupportedFileKind)
            );
        })
        .await;
}

#[tokio::test]
async fn loads_renamed_revision_files_through_their_registered_source_paths() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.repo.run(&["mv", "a.txt", "renamed.txt"]).await;
            fixture.repo.run(&["commit", "-am", "rename"]).await;
            let snapshot = fixture
                .comparison(
                    "HEAD~1",
                    GitComparisonToEndpoint::Revision {
                        revision: "HEAD".into(),
                    },
                )
                .await;
            let rename = snapshot
                .files
                .iter()
                .find(|file| file.path == "renamed.txt")
                .unwrap();
            assert_eq!(rename.original_path.as_deref(), Some("a.txt"));
            let body = one_body(
                fixture
                    .read(&snapshot.document_id, &["renamed.txt"])
                    .await
                    .unwrap(),
                "renamed.txt",
            );
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            let patch = body.patch.unwrap();
            assert!(patch.contains("rename from a.txt") && patch.contains("rename to renamed.txt"));
        })
        .await;
}
