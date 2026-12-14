use std::cell::RefCell;

use garcon_contract::git::{
    GitComparisonFreshnessTo, GitComparisonSnapshotReady, GitResolvedComparisonTo,
    GitReviewBodyPurpose, GitReviewDocumentFileBodiesOptions, GitReviewDocumentFileBodiesResponse,
    GitReviewFilePatchBody,
};
use tokio::fs;

use super::*;
use crate::git::{
    comparison_errors::{is_unresolved_revision, needs_revision_failure_diagnostics},
    review_document_service::GitReviewDocumentOperations,
    types::{GitCommandTrace, GitProcessError},
};

struct Fixture {
    repo: GitFixture,
    comparisons: ComparisonOperations,
    documents: GitReviewDocumentOperations,
    index: TemporaryGitIndexEnvironment,
}

impl Fixture {
    fn new(repo: GitFixture) -> Self {
        let registry = Rc::new(GitReviewDocumentRegistry::default());
        Self {
            repo,
            comparisons: ComparisonOperations::new(registry.clone(), None),
            documents: GitReviewDocumentOperations::new(registry),
            index: TemporaryGitIndexEnvironment::default(),
        }
    }

    async fn committed() -> Self {
        Self::new(GitFixture::with_commit().await)
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    async fn head(&self) -> String {
        self.repo.run(&["rev-parse", "HEAD"]).await.trim().into()
    }

    async fn put(&self, file: &str, text: impl AsRef<[u8]>) {
        fs::write(self.repo.path().join(file), text).await.unwrap();
    }

    async fn commit(&self, message: &str) {
        self.repo.run(&["add", "-A"]).await;
        self.repo.run(&["commit", "-m", message]).await;
    }

    fn request(&self, from: &str, to: GitComparisonToEndpoint) -> GitComparisonSnapshotOptions {
        GitComparisonSnapshotOptions {
            from: GitComparisonRevisionEndpoint {
                kind: GitComparisonRevisionKind::Revision,
                revision: from.into(),
            },
            to,
            context: Some(3),
            ..working(self.project())
        }
    }

    async fn snapshot(
        &self,
        request: &GitComparisonSnapshotOptions,
        trace: Option<&RefCell<Vec<GitCommandTrace>>>,
    ) -> ExecutorResult<GitComparisonSnapshotResponse> {
        self.comparisons
            .get_comparison_snapshot(
                request,
                &GitReviewDiffBatchContext {
                    trace,
                    ..context(&self.index)
                },
            )
            .await
    }

    async fn ready(
        &self,
        request: &GitComparisonSnapshotOptions,
        trace: Option<&RefCell<Vec<GitCommandTrace>>>,
    ) -> Box<GitComparisonSnapshotReady> {
        let response = self.snapshot(request, trace).await.unwrap();
        let GitComparisonSnapshotResponse::Ready(ready) = response else {
            panic!("{response:?}");
        };
        ready
    }

    async fn read(&self, document_id: &str, files: &[&str]) -> GitReviewDocumentFileBodiesResponse {
        self.documents
            .get_review_document_file_bodies(
                &GitReviewDocumentFileBodiesOptions {
                    project_path: self.project().into(),
                    document_id: document_id.into(),
                    files: files.iter().map(|f| (*f).into()).collect(),
                    purpose: GitReviewBodyPurpose::Visible,
                },
                &context(&self.index),
            )
            .await
            .unwrap()
    }

    async fn body(&self, document: &str, file: &str) -> GitReviewFilePatchBody {
        let response = self.read(document, &[file]).await;
        let GitReviewDocumentFileBodiesResponse::Ready {
            mut files,
            errors,
            deferred_files,
            ..
        } = response
        else {
            panic!("{response:?}");
        };
        assert!(errors.is_empty() && deferred_files.is_empty());
        files.shift_remove(file).unwrap()
    }

    async fn freshness(
        &self,
        from_revision: &str,
        from_hash: &str,
        to: GitComparisonFreshnessToExpectation,
    ) -> (
        Vec<GitComparisonEndpointSide>,
        String,
        GitComparisonFreshnessTo,
    ) {
        let result = self
            .comparisons
            .get_comparison_freshness(
                &GitComparisonFreshnessOptions {
                    project_path: self.project().into(),
                    from: GitComparisonRevisionExpectation {
                        kind: GitComparisonRevisionKind::Revision,
                        hash: from_hash.into(),
                        revision: from_revision.into(),
                    },
                    to,
                },
                &context(&self.index),
            )
            .await
            .unwrap();
        let GitComparisonFreshnessResponse::Ready {
            changed_endpoints,
            from_hash,
            to,
            ..
        } = result
        else {
            panic!("{result:?}");
        };
        (changed_endpoints, from_hash, to)
    }
}

fn revision(revision: &str) -> GitComparisonToEndpoint {
    GitComparisonToEndpoint::Revision {
        revision: revision.into(),
    }
}

fn paths(ready: &GitComparisonSnapshotReady) -> Vec<&str> {
    ready.files.iter().map(|file| file.path.as_str()).collect()
}

#[tokio::test]
async fn refreshes_identical_revisions_after_submodule_diff_policy_changes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let first = fixture.head().await;
            fixture
                .repo
                .run(&["commit", "--allow-empty", "-m", "second gitlink target"])
                .await;
            let second = fixture.head().await;
            fixture
                .repo
                .run(&[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{first},module"),
                ])
                .await;
            fixture.repo.run(&["commit", "-m", "base gitlink"]).await;
            let from = fixture.head().await;
            fixture
                .repo
                .run(&[
                    "update-index",
                    "--cacheinfo",
                    &format!("160000,{second},module"),
                ])
                .await;
            fixture.repo.run(&["commit", "-m", "changed gitlink"]).await;
            let request = fixture.request(&from, revision(&fixture.head().await));
            let mut previous = None;
            for (ignore, expected) in [
                ("all", &[][..]),
                ("none", &["module"][..]),
                ("all", &[][..]),
            ] {
                fixture
                    .repo
                    .run(&["config", "diff.ignoreSubmodules", ignore])
                    .await;
                let snapshot = fixture.ready(&request, None).await;
                assert_eq!(paths(&snapshot), expected);
                if ignore == "all" {
                    assert!(snapshot.first_body_candidates.is_empty());
                }
                assert_ne!(Some(&snapshot.document_id), previous.as_ref());
                previous = Some(snapshot.document_id);
            }
        })
        .await;
}

#[tokio::test]
async fn refreshes_identical_revisions_after_working_tree_attributes_change() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            fixture.put("a.txt", "changed\n").await;
            fixture.commit("target").await;
            let request = fixture.request("HEAD~1", revision("HEAD"));
            let text = fixture.ready(&request, None).await;
            assert_eq!(paths(&text), ["a.txt"]);
            assert!(!text.files[0].is_binary);
            assert_eq!(text.files[0].additions.get(), 1);
            fixture.put(".gitattributes", "a.txt -diff\n").await;
            let binary = fixture.ready(&request, None).await;
            assert_ne!(binary.document_id, text.document_id);
            assert_eq!(paths(&binary), ["a.txt"]);
            assert!(binary.files[0].is_binary);
            assert_eq!(binary.files[0].body_state, GitReviewBodyState::Binary);
            let body = fixture.body(&binary.document_id, "a.txt").await;
            assert_eq!(body.body_state, GitReviewBodyState::Binary);
            assert!(body.patch.is_none());
            fs::remove_file(fixture.repo.path().join(".gitattributes"))
                .await
                .unwrap();
            let restored = fixture.ready(&request, None).await;
            assert_ne!(restored.document_id, binary.document_id);
            assert_eq!(restored.files, text.files);
            let body = fixture.body(&restored.document_id, "a.txt").await;
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert!(!body.is_binary);
            assert!(body.patch.unwrap().contains("+changed"));
        })
        .await;
}

#[tokio::test]
async fn reuses_unchanged_documents_but_refreshes_summaries_aliases_candidates_and_moved_refs() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        fixture.repo.run(&["branch", "base"]).await;
        fixture.put("a.txt", "changed\n").await;
        fixture.put("b.ts", "export const value = 1;\n").await;
        fixture.commit("target").await;
        fixture.repo.run(&["branch", "alias"]).await;
        let trace = RefCell::new(Vec::new());
        let diff_count = || trace.borrow().iter().filter(|entry: &&GitCommandTrace| entry.args[0] == "diff").count();
        let mut request = fixture.request("base", revision("HEAD"));
        request.body_candidate_count = Some(1);
        let first = fixture.ready(&request, Some(&trace)).await;
        assert_eq!(diff_count(), 2);
        assert_eq!(first.first_body_candidates.len(), 1);
        trace.borrow_mut().clear();
        let mut alias = fixture.ready(&GitComparisonSnapshotOptions {
            to: revision("alias"), body_candidate_count: Some(2), ..request.clone()
        }, Some(&trace)).await;
        assert_eq!(alias.document_id, first.document_id);
        assert!(matches!(&alias.to, GitResolvedComparisonTo::Revision { requested_revision, .. } if requested_revision == "alias"));
        assert_eq!(alias.first_body_candidates.len(), 2);
        assert_eq!(alias.files, first.files);
        assert!(trace.borrow().iter().any(|entry| entry.args[0] == "rev-parse"));
        assert_eq!(diff_count(), 2);
        alias.files[0].additions = garcon_contract::js_safe_u64::JsSafeU64::new(999).unwrap();
        assert_eq!(fixture.ready(&request, None).await.files, first.files);
        for updated in [
            GitComparisonSnapshotOptions { context: Some(5), ..request.clone() },
            GitComparisonSnapshotOptions { mode: GitComparisonMode::MergeBase, ..request.clone() },
        ] {
            trace.borrow_mut().clear();
            let replacement = fixture.ready(&updated, Some(&trace)).await;
            assert_ne!(replacement.document_id, first.document_id);
            assert_eq!(diff_count(), 2);
        }
        fixture.put("a.txt", "changed again\nnew line\n").await;
        fixture.commit("advance").await;
        trace.borrow_mut().clear();
        let moved = fixture.ready(&request, Some(&trace)).await;
        assert_ne!(moved.document_id, first.document_id);
        assert!(matches!((&moved.to, &first.to), (GitResolvedComparisonTo::Revision { hash: new, .. }, GitResolvedComparisonTo::Revision { hash: old, .. }) if new != old));
        assert_eq!(diff_count(), 2);
    }).await;
}

#[test]
fn distinguishes_a_missing_revision_from_a_repository_failure() {
    for (code, stderr, timed_out, aborted, missing, diagnose) in [
        (1, "", false, false, true, false),
        (128, "", false, false, false, true),
        (
            128,
            "fatal: log for 'HEAD' only has 1 entries\n",
            false,
            false,
            true,
            false,
        ),
        (128, "fatal: bad object HEAD", false, false, false, false),
        (1, "", true, false, false, false),
        (1, "", false, true, false, false),
    ] {
        let error = GitProcessError {
            message: String::new(),
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.into(),
            timed_out: Some(timed_out),
            aborted: Some(aborted),
        };
        assert_eq!(is_unresolved_revision(&error), missing);
        assert_eq!(needs_revision_failure_diagnostics(&error), diagnose);
    }
}

#[tokio::test]
async fn reports_invalid_revision_syntax_through_the_typed_endpoint_error() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        for input in ["main..feature", "HEAD@{9999}"] {
            let result = fixture.snapshot(&fixture.request(input, revision("HEAD")), None).await.unwrap();
            assert!(matches!(result, GitComparisonSnapshotResponse::NotFound { endpoint: GitComparisonEndpointSide::From, revision, .. } if revision == input));
        }
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn propagates_repository_failures_while_resolving_comparison_revisions() {
    use std::os::unix::fs::PermissionsExt;

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let oid = fixture.head().await;
            let object = fixture
                .repo
                .path()
                .join(".git/objects")
                .join(&oid[..2])
                .join(&oid[2..]);
            fs::set_permissions(&object, std::fs::Permissions::from_mode(0o600))
                .await
                .unwrap();
            fs::write(object, "corrupt-object\n").await.unwrap();
            let error = fixture
                .snapshot(&fixture.request("HEAD", revision("HEAD")), None)
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<GitProcessError>().unwrap().code,
                Some(128)
            );
        })
        .await;
}

#[tokio::test]
async fn compares_resolved_revisions_and_lazily_loads_bodies() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        let base = fixture.head().await;
        fixture.put("a.txt", "one\ntwo\n").await;
        fixture.commit("add second line").await;
        let snapshot = fixture.ready(&fixture.request(&base, revision("HEAD")), None).await;
        assert_eq!(snapshot.from.hash, base);
        assert!(matches!(&snapshot.to, GitResolvedComparisonTo::Revision { hash, .. } if hash != &base));
        assert_eq!(paths(&snapshot), ["a.txt"]);
        let summary = &snapshot.files[0];
        assert_eq!(summary.additions.get(), 1);
        assert_eq!(summary.body_state, GitReviewBodyState::Unloaded);
        let body = fixture.body(&snapshot.document_id, "a.txt").await;
        assert_eq!(body.body_fingerprint, summary.body_fingerprint);
        assert!(body.rendered_row_count.get() > 0 && body.patch_bytes.get() > 0);
        assert!(body.patch.unwrap().contains("+two"));
    }).await;
}

#[tokio::test]
async fn detects_moved_requested_revisions_without_changing_frozen_comparison_identities() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let base = fixture.head().await;
            fixture
                .repo
                .run(&["update-ref", "refs/remotes/origin/main", &base])
                .await;
            fixture.put("a.txt", "feature\n").await;
            fixture.commit("feature").await;
            let head = fixture.head().await;
            let snapshot = fixture
                .ready(&fixture.request("origin/main", revision("HEAD")), None)
                .await;
            let expected_to = || GitComparisonFreshnessToExpectation::Revision {
                hash: head.clone(),
                revision: "HEAD".into(),
            };
            assert_eq!(
                fixture.freshness("origin/main", &base, expected_to()).await,
                (
                    vec![],
                    base.clone(),
                    GitComparisonFreshnessTo::Revision { hash: head.clone() }
                ),
            );
            fixture.put("a.txt", "rewritten\n").await;
            fixture.repo.run(&["add", "a.txt"]).await;
            fixture.repo.run(&["commit", "--amend", "--no-edit"]).await;
            let rewritten = fixture.head().await;
            assert_ne!(rewritten, head);
            assert_eq!(
                fixture.freshness("origin/main", &base, expected_to()).await,
                (
                    vec![GitComparisonEndpointSide::To],
                    base.clone(),
                    GitComparisonFreshnessTo::Revision {
                        hash: rewritten.clone()
                    }
                ),
            );
            let unchanged = fixture
                .freshness(
                    &base,
                    &base,
                    GitComparisonFreshnessToExpectation::Revision {
                        revision: rewritten.clone(),
                        hash: rewritten,
                    },
                )
                .await;
            assert!(unchanged.0.is_empty());
            let old_patch = fixture
                .body(&snapshot.document_id, "a.txt")
                .await
                .patch
                .unwrap();
            assert!(old_patch.contains("+feature"));
            assert!(!old_patch.contains("+rewritten"));
        })
        .await;
}

#[tokio::test]
async fn detects_a_moved_from_revision_in_a_working_tree_comparison() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let base = fixture.head().await;
            fixture
                .repo
                .run(&["update-ref", "refs/remotes/origin/main", &base])
                .await;
            fixture.put("a.txt", "feature\n").await;
            fixture.commit("feature").await;
            let snapshot = fixture
                .ready(
                    &fixture.request("origin/main", GitComparisonToEndpoint::WorkingTree),
                    None,
                )
                .await;
            let GitResolvedComparisonTo::WorkingTree {
                head_hash: Some(head),
                fingerprint,
                ..
            } = snapshot.to
            else {
                panic!("{:?}", snapshot.to);
            };
            fixture
                .repo
                .run(&["update-ref", "refs/remotes/origin/main", &head])
                .await;
            assert_eq!(
                fixture
                    .freshness(
                        "origin/main",
                        &base,
                        GitComparisonFreshnessToExpectation::WorkingTree {
                            fingerprint: fingerprint.clone()
                        }
                    )
                    .await,
                (
                    vec![GitComparisonEndpointSide::From],
                    head,
                    GitComparisonFreshnessTo::WorkingTree { fingerprint }
                ),
            );
        })
        .await;
}

#[tokio::test]
async fn uses_the_common_ancestor_only_when_requested() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let common = fixture.head().await;
            fixture.repo.run(&["checkout", "-b", "feature"]).await;
            fixture.put("feature.txt", "feature\n").await;
            fixture.commit("feature").await;
            fixture.repo.run(&["checkout", "main"]).await;
            fixture.put("main.txt", "main\n").await;
            fixture.commit("main").await;
            let mut request = fixture.request("main", revision("feature"));
            let direct = fixture.ready(&request, None).await;
            assert_eq!(paths(&direct), ["feature.txt", "main.txt"]);
            assert!(direct.merge_base_hash.is_none());
            request.mode = GitComparisonMode::MergeBase;
            let merged = fixture.ready(&request, None).await;
            assert_eq!(merged.merge_base_hash.as_deref(), Some(common.as_str()));
            assert_eq!(paths(&merged), ["feature.txt"]);
        })
        .await;
}

#[tokio::test]
async fn returns_a_typed_no_merge_base_status_for_the_empty_tree() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        let mut request = fixture.request(GIT_EMPTY_TREE, revision("HEAD"));
        request.mode = GitComparisonMode::MergeBase;
        assert!(matches!(
            fixture.snapshot(&request, None).await.unwrap(),
            GitComparisonSnapshotResponse::NoMergeBase { from, message, .. }
                if from.hash == GIT_EMPTY_TREE && message == "These revisions do not have a common ancestor."
        ));
    }).await;
}

#[tokio::test]
async fn limits_conflicted_working_tree_paths_instead_of_requesting_their_bodies() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            fixture.repo.run(&["checkout", "-b", "conflict-side"]).await;
            fixture.put("a.txt", "side\n").await;
            fixture.commit("side").await;
            fixture.repo.run(&["checkout", "main"]).await;
            fixture.put("a.txt", "main\n").await;
            fixture.commit("main").await;
            let merge = Command::new("git")
                .current_dir(fixture.repo.path())
                .args(["merge", "conflict-side"])
                .env("GIT_EDITOR", "true")
                .output()
                .await
                .unwrap();
            assert_eq!(merge.status.code(), Some(1));
            assert_eq!(
                fixture
                    .repo
                    .run(&["diff", "--diff-filter=U", "--name-only"])
                    .await,
                "a.txt\n"
            );
            let snapshot = fixture
                .ready(
                    &fixture.request("HEAD", GitComparisonToEndpoint::WorkingTree),
                    None,
                )
                .await;
            assert_eq!(paths(&snapshot), ["a.txt"]);
            assert_eq!(snapshot.files[0].body_state, GitReviewBodyState::TooLarge);
            assert_eq!(
                snapshot.files[0].limit_reason,
                Some(GitReviewLimitReason::UnsupportedFileKind)
            );
            assert!(snapshot.first_body_candidates.is_empty());
        })
        .await;
}

#[tokio::test]
async fn compares_a_revision_to_staged_unstaged_and_untracked_working_tree_content() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        fixture.put(".gitignore", "ignored.txt\n").await;
        fixture.commit("ignore fixture").await;
        let base = fixture.head().await;
        fixture.put("a.txt", "staged\n").await;
        fixture.repo.run(&["add", "a.txt"]).await;
        fixture.put("a.txt", "final\n").await;
        fixture.put("new.txt", "new\nsecond\n").await;
        fixture.put("wild[slug].txt", "literal pathspec\n").await;
        fixture.put("ignored.txt", "ignored\n").await;
        let snapshot = fixture.ready(&fixture.request(&base, GitComparisonToEndpoint::WorkingTree), None).await;
        assert!(matches!(snapshot.to, GitResolvedComparisonTo::WorkingTree { .. }));
        let names = ["a.txt", "new.txt", "wild[slug].txt"];
        assert_eq!(paths(&snapshot), names);
        assert_eq!(snapshot.files[1].additions.get(), 2);
        let loaded = fixture.read(&snapshot.document_id, &names).await;
        let GitReviewDocumentFileBodiesResponse::Ready { files, errors, deferred_files, .. } = loaded else { panic!("{loaded:?}"); };
        assert!(errors.is_empty() && deferred_files.is_empty());
        for (path, value) in [("a.txt", "+final"), ("new.txt", "+new"), ("wild[slug].txt", "+literal pathspec")] {
            let patch = files[path].patch.as_ref().unwrap();
            assert!(patch.contains(value));
            assert!(!patch.contains("+staged"));
        }
        fixture.put("a.txt", "changed again\n").await;
        assert!(matches!(fixture.read(&snapshot.document_id, &["a.txt"]).await,
            GitReviewDocumentFileBodiesResponse::Stale { changed_paths, .. } if changed_paths == ["a.txt"]));
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_working_tree_bodies_when_content_changes_while_a_body_is_loading() {
    use crate::{ChildEnvironment, git::operation_context::with_git_operation_with_environment};
    use garcon_cases::fixtures::write_executable;

    LocalSet::new().run_until(async {
        let fixture = Fixture::committed().await;
        fixture.put("a.txt", "before body load\n").await;
        let snapshot = fixture.ready(&fixture.request("HEAD", GitComparisonToEndpoint::WorkingTree), None).await;
        let tools = tempfile::tempdir().unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let git = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|file| file.is_file()).unwrap().canonicalize().unwrap();
        write_executable(&tools.path().join("git"), r#"#!/bin/sh
case " $* " in
  *" --patch-with-raw "*)
    "$REAL_GIT" "$@"
    result=$?
    printf 'changed during body load\n' > a.txt
    exit "$result"
    ;;
  *) exec "$REAL_GIT" "$@" ;;
esac
"#, 0o755).unwrap();
        let env: ChildEnvironment = std::env::vars_os().filter(|(key, _)| key != "PATH").chain([
            ("PATH".into(), tools.path().as_os_str().into()),
            ("REAL_GIT".into(), git.into_os_string()),
        ]).collect::<Vec<_>>().into();
        let response = with_git_operation_with_environment(fixture.project(), None, None, false, Some(env), |_| {
            let (fixture, snapshot) = (&fixture, &snapshot);
            async move { Ok(fixture.read(&snapshot.document_id, &["a.txt"]).await) }
        }).await.unwrap();
        assert_eq!(fs::read_to_string(fixture.repo.path().join("a.txt")).await.unwrap(), "changed during body load\n");
        assert!(matches!(response, GitReviewDocumentFileBodiesResponse::Stale { changed_paths, .. } if changed_paths == ["a.txt"]));
    }).await;
}

async fn preserves_a_deletion_despite_an_untracked_worktree_copy(committed: bool) {
    let fixture = Fixture::committed().await;
    let from = fixture.head().await;
    fixture.repo.run(&["rm", "--cached", "a.txt"]).await;
    if committed {
        fixture
            .repo
            .run(&["commit", "-m", "stop tracking file"])
            .await;
        fixture.put("a.txt", "changed\n").await;
        assert_eq!(
            fixture.repo.run(&["status", "--porcelain"]).await,
            "?? a.txt\n"
        );
    } else {
        assert_eq!(
            fixture.repo.run(&["status", "--porcelain"]).await,
            "D  a.txt\n?? a.txt\n"
        );
    }
    let snapshot = fixture
        .ready(
            &fixture.request(&from, GitComparisonToEndpoint::WorkingTree),
            None,
        )
        .await;
    assert_eq!(paths(&snapshot), ["a.txt"]);
    assert_eq!(snapshot.files[0].status, GitCommitFileStatus::Deleted);
    let body = fixture.body(&snapshot.document_id, "a.txt").await;
    let patch = body.patch.unwrap();
    assert!(patch.lines().any(|line| line == "-one"));
    assert!(
        !patch
            .lines()
            .skip_while(|line| !line.starts_with("@@"))
            .any(|line| line.starts_with('+'))
    );
}

#[tokio::test]
async fn keeps_index_deleted_tracked_files_as_deletions_when_they_are_also_untracked() {
    LocalSet::new()
        .run_until(preserves_a_deletion_despite_an_untracked_worktree_copy(
            false,
        ))
        .await;
}

#[tokio::test]
async fn keeps_files_tracked_only_at_from_as_deletions_when_they_are_now_untracked() {
    LocalSet::new()
        .run_until(preserves_a_deletion_despite_an_untracked_worktree_copy(
            true,
        ))
        .await;
}

#[tokio::test]
async fn compares_the_empty_tree_to_an_unborn_working_tree() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            repo.run(&["init", "-b", "main"]).await;
            let fixture = Fixture::new(repo);
            fixture.put("new.txt", "new\n").await;
            let snapshot = fixture
                .ready(
                    &fixture.request(GIT_EMPTY_TREE, GitComparisonToEndpoint::WorkingTree),
                    None,
                )
                .await;
            assert!(matches!(
                snapshot.to,
                GitResolvedComparisonTo::WorkingTree {
                    head_hash: None,
                    ..
                }
            ));
            assert_eq!(paths(&snapshot), ["new.txt"]);
            assert_eq!(snapshot.files[0].status, GitCommitFileStatus::Added);
        })
        .await;
}

#[tokio::test]
async fn returns_an_empty_document_for_equal_endpoints() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let snapshot = fixture
                .ready(&fixture.request("HEAD", revision("HEAD")), None)
                .await;
            assert!(snapshot.files.is_empty());
            assert!(snapshot.first_body_candidates.is_empty());
        })
        .await;
}

#[tokio::test]
async fn returns_a_typed_status_when_revisions_have_no_common_ancestor() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            fixture.repo.run(&["switch", "--orphan", "unrelated"]).await;
            fixture.put("unrelated.txt", "unrelated\n").await;
            fixture.commit("unrelated").await;
            let request = GitComparisonSnapshotOptions {
                mode: GitComparisonMode::MergeBase,
                ..fixture.request("main", revision("unrelated"))
            };
            assert!(matches!(
                fixture.snapshot(&request, None).await.unwrap(),
                GitComparisonSnapshotResponse::NoMergeBase { message, .. }
                    if message == "These revisions do not have a common ancestor."
            ));
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn limits_unsupported_binary_and_oversized_untracked_files() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            fixture.put("binary.dat", [0, 1, 2]).await;
            fixture
                .put(
                    "oversized.txt",
                    vec![b'a'; GIT_REVIEW_DOCUMENT_LIMITS.max_file_patch_bytes + 1],
                )
                .await;
            fs::symlink("a.txt", fixture.repo.path().join("linked.txt"))
                .await
                .unwrap();
            let snapshot = fixture
                .ready(
                    &fixture.request("HEAD", GitComparisonToEndpoint::WorkingTree),
                    None,
                )
                .await;
            for (path, state, reason) in [
                (
                    "binary.dat",
                    GitReviewBodyState::Binary,
                    GitReviewLimitReason::Binary,
                ),
                (
                    "oversized.txt",
                    GitReviewBodyState::TooLarge,
                    GitReviewLimitReason::FileTooManyBytes,
                ),
                (
                    "linked.txt",
                    GitReviewBodyState::TooLarge,
                    GitReviewLimitReason::UnsupportedFileKind,
                ),
            ] {
                let file = snapshot
                    .files
                    .iter()
                    .find(|file| file.path == path)
                    .unwrap();
                assert_eq!(file.body_state, state);
                assert_eq!(file.limit_reason, Some(reason));
            }
        })
        .await;
}

type StatHook = Rc<dyn Fn(&str) -> futures::future::LocalBoxFuture<'static, ()>>;

thread_local! {
    static BEFORE_STAT: RefCell<Option<StatHook>> = const { RefCell::new(None) };
}

pub(in crate::git) async fn observe_untracked_stat(path: &str) {
    let hook = BEFORE_STAT.with_borrow(Clone::clone);
    if let Some(hook) = hook {
        hook(path).await;
    }
}

async fn delay_one_stat(fixture: &Fixture, delayed: &str) -> Box<GitComparisonSnapshotReady> {
    use std::time::Duration;
    use tokio::{sync::oneshot, time::timeout};

    let (entered, started) = oneshot::channel();
    let (release, restart) = oneshot::channel();
    let action = Rc::new(RefCell::new(Some((entered, restart))));
    let visited = Rc::new(RefCell::new(Vec::new()));
    let previous = BEFORE_STAT.replace(Some(Rc::new({
        let visited = visited.clone();
        let delayed = delayed.to_owned();
        move |path| {
            visited.borrow_mut().push(path.to_owned());
            let action = (path == delayed)
                .then(|| action.borrow_mut().take())
                .flatten();
            Box::pin(async move {
                if let Some((entered, restart)) = action {
                    entered.send(()).unwrap();
                    restart.await.unwrap();
                }
            })
        }
    })));
    let _observer =
        garcon_base::subscription::Subscription::new(move || drop(BEFORE_STAT.replace(previous)));
    let request = fixture.request("HEAD", GitComparisonToEndpoint::WorkingTree);
    let pending = fixture.ready(&request, None);
    tokio::pin!(pending);
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            active = started => active.unwrap(),
            result = &mut pending => panic!("summary completed before delayed metadata: {result:?}"),
        }
    }).await.unwrap();
    assert_eq!(visited.borrow().last().map(String::as_str), Some(delayed));
    release.send(()).unwrap();
    let snapshot = timeout(Duration::from_secs(5), pending).await.unwrap();
    assert_eq!(*visited.borrow(), ["one.txt", "three.txt", "two.txt"]);
    snapshot
}

#[tokio::test]
async fn keeps_budget_limited_untracked_summaries_stable_across_io_completion_orders() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::committed().await;
            let bytes = vec![b'a'; 4_000_000];
            for path in ["one.txt", "three.txt", "two.txt"] {
                fixture.put(path, &bytes).await;
            }
            let first = delay_one_stat(&fixture, "one.txt").await;
            let second = delay_one_stat(&fixture, "two.txt").await;
            assert_eq!(second.to, first.to);
            assert_eq!(second.document_id, first.document_id);
            assert_eq!(second.files, first.files);
            let budget_limited: Vec<_> = first
                .files
                .iter()
                .filter(|file| file.stats_known == Some(false))
                .map(|f| f.path.as_str())
                .collect();
            assert_eq!(budget_limited, ["two.txt"]);
        })
        .await;
}
