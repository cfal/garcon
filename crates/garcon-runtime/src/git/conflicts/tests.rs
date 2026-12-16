use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use garcon_base::errors::{NamedError, SharedDiagnosticError};
#[cfg(unix)]
use garcon_contract::git::{
    GitCommitFileStatus, GitReviewBodyPurpose, GitReviewDocumentFileBodiesOptions,
    GitReviewDocumentFileBodiesResponse,
};
use garcon_contract::git::{
    GitComparisonMode, GitComparisonRevisionEndpoint, GitComparisonRevisionKind,
    GitComparisonSnapshotOptions, GitComparisonSnapshotReady, GitComparisonSnapshotResponse,
    GitComparisonToEndpoint, GitReviewBodyState, GitReviewLimitReason,
};
use garcon_interface::abort_signal::AbortSignal;
use tokio::{fs, task::LocalSet};

use super::*;
#[cfg(unix)]
use crate::git::review_document_service::GitReviewDocumentOperations;
use crate::git::{
    comparison::ComparisonOperations, git_fixture::GitFixture,
    review_diff_batch::GitReviewDiffBatchContext,
    review_document_registry::GitReviewDocumentRegistry,
    temporary_index::TemporaryGitIndexEnvironment, tests::with_git_operation,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadPhase {
    Before,
    After,
}

type ReadObserver = (ReadPhase, Box<dyn FnOnce()>);

tokio::task_local! {
    static OBSERVE_READ: RefCell<Option<ReadObserver>>;
}

pub(super) fn notify_read(phase: ReadPhase) {
    let _ = OBSERVE_READ.try_with(|observer| {
        let mut observer = observer.borrow_mut();
        if observer
            .as_ref()
            .is_some_and(|(expected, _)| *expected == phase)
            && let Some((_, run)) = observer.take()
        {
            run();
        }
    });
}

fn request(repo: &GitFixture, file: &str) -> FileOptions {
    FileOptions {
        project_path: repo.path().to_str().unwrap().into(),
        file: file.into(),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn previews_and_resolves_in_repository_symlinks_without_staging_their_targets() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = request(&repo, "link");
            fs::symlink("a.txt", repo.path().join("link"))
                .await
                .unwrap();
            let details = with_git_operation(&request.project_path, None, None, false, |signal| {
                let request = &request;
                async move { get_conflict_details(request, Some(&signal)).await }
            })
            .await
            .unwrap();
            assert_eq!(details.working.content.as_deref(), Some("one\n"));
            with_git_operation(&request.project_path, None, None, true, |signal| {
                let request = &request;
                async move { mark_conflict_resolved(request, Some(&signal)).await }
            })
            .await
            .unwrap();
            assert_eq!(repo.run(&["show", ":link"]).await, "a.txt");
            assert!(
                repo.run(&["ls-files", "-s", "link"])
                    .await
                    .starts_with("120000 ")
            );
            assert_eq!(
                fs::read_to_string(repo.path().join("a.txt")).await.unwrap(),
                "one\n"
            );
        })
        .await;
}

#[tokio::test]
async fn bounds_previews_at_the_exact_byte_limit_and_when_a_file_grows_after_stat() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = request(&repo, "a.txt");
            let path = repo.path().join("a.txt");
            let bytes = vec![b'x'; 256 * 1024];
            fs::write(&path, &bytes).await.unwrap();
            let exact = get_conflict_details(&request, None).await.unwrap().working;
            assert!(!exact.truncated);
            assert_eq!(exact.byte_length, Number(262_144.0));
            let grown = OBSERVE_READ
                .scope(
                    RefCell::new(Some((
                        ReadPhase::Before,
                        Box::new(move || {
                            std::fs::OpenOptions::new()
                                .append(true)
                                .open(path)
                                .unwrap()
                                .write_all(&bytes)
                                .unwrap();
                        }),
                    ))),
                    get_conflict_details(&request, None),
                )
                .await
                .unwrap()
                .working;
            assert!(grown.content.is_none());
            assert!(grown.truncated);
            assert_eq!(grown.byte_length, Number(524_288.0));
            assert_eq!(
                grown.limit_reason,
                Some(GitConflictContentLimitReason::ContentTooLarge)
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_nonregular_conflict_files_without_waiting_for_a_fifo_writer() {
    use std::time::Duration;

    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = request(&repo, "pipe");
            assert!(
                tokio::process::Command::new("mkfifo")
                    .arg(repo.path().join("pipe"))
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let check = async {
                let details = with_git_operation(
                    &request.project_path,
                    None,
                    Some(Duration::from_secs(1)),
                    false,
                    |signal| {
                        let request = &request;
                        async move { get_conflict_details(request, Some(&signal)).await }
                    },
                )
                .await
                .unwrap();
                assert!(details.working.content.is_none());
                let error = with_git_operation(
                    &request.project_path,
                    None,
                    Some(Duration::from_secs(1)),
                    true,
                    |signal| {
                        let request = &request;
                        async move { mark_conflict_resolved(request, Some(&signal)).await }
                    },
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains("regular file"));
                assert_eq!(repo.run(&["ls-files", "--", "pipe"]).await, "");
            };
            tokio::time::timeout(Duration::from_secs(5), check)
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn scans_all_resolution_content_including_split_markers_and_markers_near_eof() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = request(&repo, "a.txt");
            let path = repo.path().join("a.txt");
            for marker in ["<<<<<<<", "=======", ">>>>>>>"] {
                for (prefix, newline) in [(65_532, "\n"), (512 * 1024, "\n"), (65_531, "\u{2028}")]
                {
                    fs::write(
                        &path,
                        format!("{}{newline}{marker} unresolved\n", "x".repeat(prefix)),
                    )
                    .await
                    .unwrap();
                    let error = mark_conflict_resolved(&request, None).await.unwrap_err();
                    assert!(
                        error.to_string().contains("Conflict markers remain"),
                        "{marker} at {prefix}: {error}"
                    );
                    assert_eq!(repo.run(&["show", ":a.txt"]).await, "one\n");
                }
            }
            let resolved = format!(
                "{}<<<<<<< embedded, not a line marker\n",
                "x".repeat(65_532)
            )
            .repeat(10);
            fs::write(&path, &resolved).await.unwrap();
            assert!(
                mark_conflict_resolved(&request, None)
                    .await
                    .unwrap()
                    .success
            );
            assert_eq!(repo.run(&["show", ":a.txt"]).await, resolved);
        })
        .await;
}

#[tokio::test]
async fn honors_cancellation_during_conflict_filesystem_reads() {
    LocalSet::new()
        .run_until(async {
            for mark_resolved in [false, true] {
                let repo = GitFixture::with_commit().await;
                let request = request(&repo, "a.txt");
                fs::write(repo.path().join("a.txt"), "resolved\n".repeat(20_000))
                    .await
                    .unwrap();
                let caller = AbortSignal::new();
                let abort = caller.clone();
                let action = with_git_operation(
                    &request.project_path,
                    Some(&caller),
                    None,
                    mark_resolved,
                    |signal| {
                        let request = &request;
                        async move {
                            if mark_resolved {
                                mark_conflict_resolved(request, Some(&signal)).await?;
                            } else {
                                get_conflict_details(request, Some(&signal)).await?;
                            }
                            Ok(())
                        }
                    },
                );
                let result = OBSERVE_READ
                    .scope(
                        RefCell::new(Some((
                            ReadPhase::After,
                            Box::new(move || {
                                abort.abort(SharedDiagnosticError::from_diagnostic(NamedError {
                                    name: "Error".into(),
                                    message: "scan cancelled".into(),
                                    code: None,
                                }));
                            }),
                        ))),
                        action,
                    )
                    .await;
                let error = result.unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "scan cancelled",
                    "mark resolved: {mark_resolved}"
                );
                assert_eq!(repo.run(&["show", ":a.txt"]).await, "one\n");
            }
        })
        .await;
}

struct Comparison {
    registry: Rc<GitReviewDocumentRegistry>,
    temporary_index: TemporaryGitIndexEnvironment,
}

impl Comparison {
    fn new() -> Self {
        Self {
            registry: Rc::new(GitReviewDocumentRegistry::default()),
            temporary_index: TemporaryGitIndexEnvironment::default(),
        }
    }

    fn context(&self) -> GitReviewDiffBatchContext<'_> {
        GitReviewDiffBatchContext {
            trace: None,
            signal: None,
            metrics: None,
            temporary_index: &self.temporary_index,
        }
    }

    async fn snapshot(
        &self,
        project: &str,
        from: &str,
        to: GitComparisonToEndpoint,
    ) -> Box<GitComparisonSnapshotReady> {
        let snapshot = ComparisonOperations::new(self.registry.clone(), None)
            .get_comparison_snapshot(
                &GitComparisonSnapshotOptions {
                    project_path: project.into(),
                    from: GitComparisonRevisionEndpoint {
                        kind: GitComparisonRevisionKind::Revision,
                        revision: from.into(),
                    },
                    to,
                    mode: GitComparisonMode::Direct,
                    context: None,
                    body_candidate_count: None,
                },
                &self.context(),
            )
            .await
            .unwrap();
        let GitComparisonSnapshotResponse::Ready(snapshot) = snapshot else {
            panic!("expected a ready comparison: {snapshot:?}");
        };
        snapshot
    }
}

#[tokio::test]
async fn returns_bounded_conflict_details_for_large_conflicted_files() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let request = request(&repo, "a.txt");
            repo.run(&["update-index", "--force-remove", "a.txt"]).await;
            let mut stages = String::new();
            for (stage, text) in [
                "one\n".into(),
                "main\n".repeat(70_000),
                "side\n".repeat(70_000),
            ]
            .iter()
            .enumerate()
            {
                let object = repo
                    .git(&["hash-object", "-w", "--stdin"], Some(text.as_bytes()))
                    .await;
                stages.push_str(&format!("100644 {} {}\ta.txt\n", object.trim(), stage + 1));
            }
            repo.git(&["update-index", "--index-info"], Some(stages.as_bytes()))
                .await;
            fs::write(
                repo.path().join("a.txt"),
                format!(
                    "<<<<<<< HEAD\n{}=======\n{}>>>>>>> side\n",
                    "main\n".repeat(70_000),
                    "side\n".repeat(70_000)
                ),
            )
            .await
            .unwrap();
            let conflicts = get_conflicts(&request.project_path, None)
                .await
                .unwrap()
                .conflicts;
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].path, "a.txt");
            assert_eq!(conflicts[0].status, GitConflictStatus::UU);
            assert!(
                conflicts[0].base_available
                    && conflicts[0].ours_available
                    && conflicts[0].theirs_available
            );
            let details = get_conflict_details(&request, None).await.unwrap();
            assert!(details.truncated);
            for content in [details.ours, details.theirs] {
                assert!(content.content.is_none());
                assert!(content.truncated);
                assert_eq!(
                    content.limit_reason,
                    Some(GitConflictContentLimitReason::ContentTooLarge)
                );
            }
            assert!(details.working.byte_length.0 > 0.0);
            let comparison = Comparison::new()
                .snapshot(
                    &request.project_path,
                    "HEAD",
                    GitComparisonToEndpoint::WorkingTree,
                )
                .await;
            let conflict = comparison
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
async fn reports_no_conflicts_when_a_rename_source_name_parses_as_an_unmerged_status() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            repo.run(&["config", "status.renames", "true"]).await;
            fs::write(repo.path().join("UU a.txt"), "one\n")
                .await
                .unwrap();
            repo.run(&["add", "UU a.txt"]).await;
            repo.run(&["commit", "-m", "add named source"]).await;
            fs::copy(repo.path().join("UU a.txt"), repo.path().join("dst.txt"))
                .await
                .unwrap();
            repo.run(&["add", "dst.txt"]).await;
            repo.run(&["commit", "-m", "add dst"]).await;
            repo.run(&["rm", "--cached", "dst.txt"]).await;
            repo.run(&["add", "-N", "dst.txt"]).await;
            fs::remove_file(repo.path().join("UU a.txt")).await.unwrap();
            assert_eq!(
                repo.run(&["status", "--porcelain", "-z"]).await,
                "DR dst.txt\0UU a.txt\0"
            );
            assert!(
                get_conflicts(repo.path().to_str().unwrap(), None)
                    .await
                    .unwrap()
                    .conflicts
                    .is_empty()
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn parses_compare_output_for_paths_containing_tabs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let from = "a\tb.txt";
            let to = "c\td.txt";
            fs::write(repo.path().join(from), "one\n").await.unwrap();
            repo.run(&["add", from]).await;
            repo.run(&["commit", "-m", "initial tabbed path"]).await;
            repo.run(&["checkout", "-b", "next"]).await;
            repo.run(&["mv", from, to]).await;
            fs::write(repo.path().join(to), "one\ntwo\n").await.unwrap();
            repo.run(&["commit", "-am", "rename tabbed path"]).await;

            let project = repo.path().to_str().unwrap();
            let comparison = Comparison::new();
            let snapshot = comparison
                .snapshot(
                    project,
                    "main",
                    GitComparisonToEndpoint::Revision {
                        revision: "next".into(),
                    },
                )
                .await;
            let summary = snapshot.files.iter().find(|file| file.path == to).unwrap();
            assert_eq!(summary.status, GitCommitFileStatus::Renamed);
            assert!(summary.raw_status.starts_with('R'));
            assert_eq!(summary.original_path.as_deref(), Some(from));
            assert_eq!((summary.additions.get(), summary.deletions.get()), (1, 0));
            let result = GitReviewDocumentOperations::new(comparison.registry.clone())
                .get_review_document_file_bodies(
                    &GitReviewDocumentFileBodiesOptions {
                        project_path: project.into(),
                        document_id: snapshot.document_id.clone(),
                        files: vec![to.into()],
                        purpose: GitReviewBodyPurpose::Visible,
                    },
                    &comparison.context(),
                )
                .await
                .unwrap();
            let GitReviewDocumentFileBodiesResponse::Ready { files, errors, .. } = result else {
                panic!("expected ready bodies: {result:?}");
            };
            assert!(errors.is_empty());
            let body = &files[to];
            assert_eq!(body.path, to);
            assert_eq!(body.body_fingerprint, summary.body_fingerprint);
            assert!(
                body.patch
                    .as_ref()
                    .unwrap()
                    .lines()
                    .any(|line| line == "+two")
            );
        })
        .await;
}

#[test]
fn oversized_conflicts_keep_the_reported_byte_length_without_content() {
    let size = Number((MAX_CONFLICT_CONTENT_BYTES + 1) as f64);
    let content = too_large_conflict_content(size);
    assert_eq!(content.byte_length, size);
    assert!(content.truncated);
    assert_eq!(
        content.limit_reason,
        Some(GitConflictContentLimitReason::ContentTooLarge)
    );
}
