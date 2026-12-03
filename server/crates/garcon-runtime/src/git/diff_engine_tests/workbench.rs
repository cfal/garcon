use garcon_contract::git::{
    GitChangeKind, GitReviewBodyState, GitWorkbenchSnapshotReady, GitWorkbenchTreeStatsState,
    TreeNode, TreeNodeKind,
};
use garcon_js::Number;
use tokio::fs;

use super::*;
use crate::git::{run::run_git_traced, types::GitCommandOptions};

fn options(project: &str, mode: GitReviewMode) -> GitWorkbenchSnapshotOptions {
    GitWorkbenchSnapshotOptions {
        project_path: project.into(),
        mode,
        context: 5,
        selected_file: OptionalNullable::ABSENT,
        body_candidate_count: None,
    }
}

async fn ready(
    review: &LiveReview,
    repo: &GitFixture,
    mode: GitReviewMode,
    trace: Option<&RefCell<Vec<GitCommandTrace>>>,
) -> Box<GitWorkbenchSnapshotReady> {
    let result = review
        .engine
        .get_workbench_snapshot(
            &options(repo.path().to_str().unwrap(), mode),
            &GitReviewDiffBatchContext {
                trace,
                ..review.context()
            },
        )
        .await
        .unwrap();
    let GitWorkbenchSnapshotResponse::Ready(ready) = result else {
        panic!("expected a ready snapshot: {result:?}");
    };
    ready
}

fn stats(node: &TreeNode) -> (Option<Number>, Option<Number>) {
    (node.additions, node.deletions)
}

#[tokio::test]
async fn records_git_command_duration_and_byte_counts_when_trace_is_provided() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let args = ["rev-parse", "--is-inside-work-tree"];
            let mut trace = Vec::new();
            let result = run_git_traced(
                repo.path().to_str().unwrap(),
                args.map(str::to_owned).into(),
                Some(&mut trace),
                GitCommandOptions::default(),
            )
            .await
            .unwrap();
            assert_eq!(trace.len(), 1);
            let entry = &trace[0];
            assert_eq!(entry.args, args);
            assert_eq!(entry.stdout_bytes, "true\n".len());
            assert_eq!(entry.stdout_bytes, result.stdout.len());
            assert_eq!(entry.stderr_bytes, result.stderr.len());
            assert!(
                serde_json::to_value(entry).unwrap()["durationMs"]
                    .as_u64()
                    .is_some()
            );
        })
        .await;
}

#[tokio::test]
async fn returns_tree_and_review_summary_from_one_loaded_snapshot() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            fs::write(repo.path().join("a.txt"), "one\ntwo\n")
                .await
                .unwrap();
            let trace = RefCell::new(Vec::new());
            let snapshot = ready(
                &LiveReview::new(),
                &repo,
                GitReviewMode::Working,
                Some(&trace),
            )
            .await;
            assert_eq!(
                snapshot.tree.stats_state,
                GitWorkbenchTreeStatsState::Loaded
            );
            assert!(
                trace
                    .borrow()
                    .iter()
                    .any(|entry| entry.args.iter().any(|arg| arg == "--numstat"))
            );
            let node = &snapshot.tree.root[0];
            assert_eq!(node.path, "a.txt");
            assert_eq!(stats(node), (Some(Number(1.0)), Some(Number(0.0))));
            let summary = &snapshot.review_summary.files[0];
            assert_eq!(summary.path, "a.txt");
            assert_eq!(
                (summary.additions, summary.deletions),
                (Number(1.0), Number(0.0))
            );
            assert_eq!(summary.body_state, GitReviewBodyState::Unloaded);
            assert_eq!(snapshot.selected_file.as_deref(), Some("a.txt"));
        })
        .await;
}

#[tokio::test]
async fn aggregates_directory_stats_from_each_changed_file_entry() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let dir = repo.path().join("src/nested");
            fs::create_dir_all(&dir).await.unwrap();
            for file in ["large.txt", "small.txt"] {
                fs::write(dir.join(file), "base\n").await.unwrap();
            }
            repo.run(&["add", "src"]).await;
            repo.run(&["commit", "-m", "add nested files"]).await;
            fs::write(
                dir.join("large.txt"),
                format!("base\n{}", "large line\n".repeat(75)),
            )
            .await
            .unwrap();
            fs::write(dir.join("small.txt"), "base\nsmall 1\n")
                .await
                .unwrap();
            let snapshot = ready(&LiveReview::new(), &repo, GitReviewMode::Working, None).await;
            let src = &snapshot.tree.root[0];
            let nested = &src.children.as_ref().unwrap()[0];
            let files = nested.children.as_ref().unwrap();
            for (node, path, additions) in [
                (src, "src", 76.0),
                (nested, "src/nested", 76.0),
                (&files[0], "src/nested/large.txt", 75.0),
                (&files[1], "src/nested/small.txt", 1.0),
            ] {
                assert_eq!(node.path, path);
                assert_eq!(
                    stats(node),
                    (Some(Number(additions)), Some(Number(0.0))),
                    "{path}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn returns_typed_non_repository_snapshots() {
    LocalSet::new().run_until(async {
        let repo = GitFixture::empty();
        let project = repo.path().to_str().unwrap();
        let review = LiveReview::new();
        let snapshot = review.engine.get_workbench_snapshot(
            &options(project, GitReviewMode::Working), &review.context(),
        ).await.unwrap();
        assert!(matches!(snapshot, GitWorkbenchSnapshotResponse::NotGitRepository { .. }));
        assert_eq!(serde_json::to_value(snapshot).unwrap(), json!({
            "status": "not-git-repository", "project": project,
            "target": null, "tree": null, "reviewSummary": null, "selectedFile": null,
            "firstBodyCandidates": [], "message": "Git is not initialized in this directory.",
        }));
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn loads_numstat_for_paths_containing_tabs() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let file = "a\tb.txt";
            let path = repo.path().join(file);
            fs::write(&path, "one\n").await.unwrap();
            repo.run(&["add", file]).await;
            repo.run(&["commit", "-m", "initial tabbed path"]).await;
            fs::write(&path, "one\ntwo\n").await.unwrap();
            let snapshot = ready(&LiveReview::new(), &repo, GitReviewMode::Working, None).await;
            assert_eq!(snapshot.tree.root.len(), 1);
            let node = &snapshot.tree.root[0];
            assert_eq!(node.path, file);
            assert_eq!(stats(node), (Some(Number(1.0)), Some(Number(0.0))));
            assert_eq!(snapshot.review_summary.files[0].path, file);
        })
        .await;
}

#[tokio::test]
async fn expands_untracked_directories_to_untracked_files() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::empty();
            repo.run(&["init", "-b", "main"]).await;
            let root = repo.path().join("newdir/subdir");
            fs::create_dir_all(&root).await.unwrap();
            fs::write(root.join("file.txt"), "hello\n").await.unwrap();
            let snapshot = ready(&LiveReview::new(), &repo, GitReviewMode::Working, None).await;
            let mut nodes = &snapshot.tree.root;
            for (path, name, kind) in [
                ("newdir", "newdir", TreeNodeKind::Directory),
                ("newdir/subdir", "subdir", TreeNodeKind::Directory),
                ("newdir/subdir/file.txt", "file.txt", TreeNodeKind::File),
            ] {
                assert_eq!(nodes.len(), 1);
                let node = &nodes[0];
                assert_eq!((&*node.path, &*node.name, node.kind), (path, name, kind));
                assert_eq!(node.change_kind, Some(GitChangeKind::Untracked));
                assert_eq!(node.staged, Some(false));
                assert_eq!(node.has_unstaged, Some(true));
                if kind == TreeNodeKind::Directory {
                    nodes = node.children.as_ref().unwrap();
                } else {
                    assert_eq!((&*node.index_status, &*node.work_tree_status), ("?", "?"));
                    let facet = node.unstaged_facet.as_ref().unwrap();
                    assert_eq!(facet.status, "?");
                    assert_eq!(facet.change_kind, GitChangeKind::Untracked);
                    let change = &facet.stats;
                    assert_eq!(
                        (change.additions, change.deletions),
                        (Number(0.0), Number(0.0))
                    );
                    assert_eq!(stats(node), (Some(Number(0.0)), Some(Number(0.0))));
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reports_separate_staged_and_unstaged_facets_for_the_same_file() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let path = repo.path().join("a.txt");
            fs::write(&path, "one\nstaged\n").await.unwrap();
            repo.run(&["add", "a.txt"]).await;
            fs::write(&path, "one\nstaged\nunstaged\n").await.unwrap();
            let snapshot = ready(&LiveReview::new(), &repo, GitReviewMode::Working, None).await;
            let node = &snapshot.tree.root[0];
            assert_eq!((&*node.index_status, &*node.work_tree_status), ("M", "M"));
            assert_eq!((node.staged, node.has_unstaged), (Some(true), Some(true)));
            for facet in [node.staged_facet.as_ref(), node.unstaged_facet.as_ref()] {
                let facet = facet.unwrap();
                assert_eq!(facet.status, "M");
                assert_eq!(facet.change_kind, GitChangeKind::Modified);
            }
        })
        .await;
}

#[tokio::test]
async fn keeps_staged_text_summaries_independent_from_later_binary_worktree_edits() {
    LocalSet::new()
        .run_until(async {
            let repo = GitFixture::with_commit().await;
            let path = repo.path().join("a.txt");
            fs::write(&path, "one\nstaged text\n").await.unwrap();
            repo.run(&["add", "a.txt"]).await;
            fs::write(&path, [0, 1, 2, 3, 4, 5]).await.unwrap();
            let review = LiveReview::new();
            let snapshot = ready(&review, &repo, GitReviewMode::Staged, None).await;
            let summary = &snapshot.review_summary.files[0];
            assert_eq!(summary.path, "a.txt");
            assert!(!summary.is_binary);
            assert_eq!(summary.body_state, GitReviewBodyState::Unloaded);
            let response = review
                .documents
                .get_review_document_file_bodies(
                    &GitReviewDocumentFileBodiesOptions {
                        project_path: repo.path().to_str().unwrap().into(),
                        document_id: snapshot.snapshot_id,
                        files: vec!["a.txt".into()],
                        purpose: GitReviewBodyPurpose::Visible,
                    },
                    &review.context(),
                )
                .await
                .unwrap();
            let GitReviewDocumentFileBodiesResponse::Ready { files, errors, .. } = response else {
                panic!("expected ready bodies: {response:?}");
            };
            assert!(errors.is_empty());
            let body = &files["a.txt"];
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert!(!body.is_binary);
            assert!(
                body.patch
                    .as_ref()
                    .unwrap()
                    .lines()
                    .any(|line| line == "+staged text")
            );
        })
        .await;
}

#[tokio::test]
async fn uses_body_compatible_fingerprints_for_common_review_states() {
    LocalSet::new()
        .run_until(async {
            let review = LiveReview::new();
            for (mode, file) in [
                (GitReviewMode::Working, "a b.txt"),
                (GitReviewMode::Working, "new file.txt"),
                (GitReviewMode::Working, "a.txt"),
                (GitReviewMode::Staged, "a.txt"),
                (GitReviewMode::Staged, "deleted.txt"),
            ] {
                let repo = GitFixture::with_commit().await;
                let path = repo.path().join(file);
                let visible_change = match file {
                    "a b.txt" => {
                        fs::write(&path, "base\n").await.unwrap();
                        repo.run(&["add", "--", file]).await;
                        repo.run(&["commit", "-m", "add spaced path"]).await;
                        fs::write(&path, "base\nchanged\n").await.unwrap();
                        "+changed"
                    }
                    "new file.txt" => {
                        fs::write(&path, "new\n").await.unwrap();
                        "+new"
                    }
                    "a.txt" if mode == GitReviewMode::Working => {
                        fs::remove_file(&path).await.unwrap();
                        "-one"
                    }
                    "a.txt" => {
                        fs::write(&path, "one\nstaged\n").await.unwrap();
                        repo.run(&["add", "a.txt"]).await;
                        "+staged"
                    }
                    _ => {
                        fs::write(&path, "deleted\n").await.unwrap();
                        repo.run(&["add", "--", file]).await;
                        repo.run(&["commit", "-m", "add deletion fixture"]).await;
                        repo.run(&["rm", "--", file]).await;
                        "-deleted"
                    }
                };
                let (_, patch) = review
                    .proof(repo.path().to_str().unwrap(), file, mode, 5)
                    .await;
                assert!(patch.lines().any(|line| line == visible_change), "{patch}");
            }
        })
        .await;
}
