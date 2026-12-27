use std::fmt::Write;

use garcon_contract::{
    git::{
        GIT_REVIEW_DOCUMENT_LIMITS, GitReviewBodyPurpose, GitReviewBodyState,
        GitReviewDocumentFileBodiesResponse, GitReviewFilePatchBody, GitReviewLimitReason,
        GitReviewMode, GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse,
    },
    git_execution::{
        ExecutionGitReviewDocumentFileBodiesOptions, GitExecutorScope, GitReviewDocumentRef,
    },
};
use garcon_interface::git::ExecutionGitService;
use garcon_js::OptionalNullable;
use indexmap::IndexMap;
use tokio::{fs, task::LocalSet};

use crate::git::{
    git_fixture::GitFixture,
    runtime::{GitRuntime, GitRuntimeOptions},
};

struct Fixture {
    repo: GitFixture,
    git: GitRuntime,
}

impl Fixture {
    async fn new() -> Self {
        let repo = GitFixture::with_commit().await;
        let git = GitRuntime::new(GitRuntimeOptions {
            protected_roots: Default::default(),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "review-bodies".into(),
            },
            project_base_path: repo.path().to_str().unwrap().into(),
            child_environment: None,
            review_registry: None,
            assert_available: None,
        });
        Self { repo, git }
    }

    async fn put(&self, path: &str, content: impl AsRef<[u8]>) {
        fs::write(self.repo.path().join(path), content)
            .await
            .unwrap();
    }

    async fn bodies(
        &self,
        mode: GitReviewMode,
        files: &[&str],
    ) -> IndexMap<String, GitReviewFilePatchBody> {
        let project = self.repo.path().to_str().unwrap();
        let snapshot = self
            .git
            .get_workbench_snapshot(
                GitWorkbenchSnapshotOptions {
                    project_path: project.into(),
                    mode,
                    context: 3,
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
        let document_id = ready.review_summary.document_id;
        let response = self
            .git
            .get_review_document_file_bodies(
                ExecutionGitReviewDocumentFileBodiesOptions {
                    project_path: project.into(),
                    files: files.iter().map(|file| (*file).into()).collect(),
                    purpose: GitReviewBodyPurpose::Visible,
                    document: GitReviewDocumentRef {
                        executor_id: snapshot.scope.executor_id,
                        instance_id: snapshot.scope.instance_id,
                        document_id: document_id.clone(),
                    },
                },
                None,
            )
            .await
            .unwrap()
            .result;
        let GitReviewDocumentFileBodiesResponse::Ready {
            document_id: returned,
            files,
            errors,
            deferred_files,
        } = response
        else {
            panic!("expected ready patch bodies: {response:?}");
        };
        assert_eq!(returned, document_id);
        assert!(deferred_files.is_empty());
        assert!(errors.is_empty(), "{errors:?}");
        files
    }
}

#[tokio::test]
async fn does_not_create_a_trailing_context_row_from_the_terminal_patch_newline() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "one\ntwo\n").await;
            let bodies = fixture.bodies(GitReviewMode::Working, &["a.txt"]).await;
            let body = &bodies["a.txt"];
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert_eq!(body.rendered_row_count.get(), 3);
            assert_eq!(body.patch.as_ref().unwrap().lines().last(), Some("+two"));
        })
        .await;
}

#[tokio::test]
async fn classifies_deleted_binary_files_as_binary_review_data() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("blob.bin", [0, 1, 2, 3, 255, 0, 10]).await;
            fixture.repo.run(&["add", "blob.bin"]).await;
            fixture.repo.run(&["commit", "-m", "add binary"]).await;
            fs::remove_file(fixture.repo.path().join("blob.bin"))
                .await
                .unwrap();
            let bodies = fixture.bodies(GitReviewMode::Working, &["blob.bin"]).await;
            let body = &bodies["blob.bin"];
            assert_eq!(body.body_state, GitReviewBodyState::Binary);
            assert!(body.is_binary);
            assert_eq!(body.limit_reason, Some(GitReviewLimitReason::Binary));
            assert_eq!(body.rendered_row_count.get(), 0);
            assert!(body.patch.is_none());
        })
        .await;
}

#[tokio::test]
async fn parses_batch_review_data_for_paths_with_spaces() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a b.txt", "old\n").await;
            fixture.repo.run(&["add", "a b.txt"]).await;
            fixture.repo.run(&["commit", "-m", "add spaced path"]).await;
            fixture.put("a b.txt", "new\n").await;
            let bodies = fixture.bodies(GitReviewMode::Working, &["a b.txt"]).await;
            let body = &bodies["a b.txt"];
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            let patch = body.patch.as_ref().unwrap();
            assert!(patch.lines().any(|line| line == "-old"));
            assert!(patch.lines().any(|line| line == "+new"));
        })
        .await;
}

fn numbered_lines(lines: usize) -> String {
    let mut text = String::new();
    for index in 1..=lines {
        writeln!(text, "line {index}").unwrap();
    }
    text
}

#[tokio::test]
async fn returns_bounded_preview_rows_for_long_untracked_text_files() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("long.md", numbered_lines(2500)).await;
            let bodies = fixture.bodies(GitReviewMode::Working, &["long.md"]).await;
            let body = &bodies["long.md"];
            assert_eq!(body.body_state, GitReviewBodyState::Loaded);
            assert_eq!(body.rendered_row_count.get(), 2501);
            assert!(
                body.patch
                    .as_ref()
                    .unwrap()
                    .lines()
                    .any(|line| line == "+line 1")
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_staged_and_working_deletion_review_modes_separate() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "one\nstaged\n").await;
            fixture.repo.run(&["add", "a.txt"]).await;
            fs::remove_file(fixture.repo.path().join("a.txt"))
                .await
                .unwrap();
            for (mode, present, absent) in [
                (GitReviewMode::Staged, "+staged", '-'),
                (GitReviewMode::Working, "-staged", '+'),
            ] {
                let bodies = fixture.bodies(mode, &["a.txt"]).await;
                let body = &bodies["a.txt"];
                assert_eq!(body.body_state, GitReviewBodyState::Loaded);
                assert!(!body.is_binary);
                let patch = body.patch.as_ref().unwrap();
                let hunk: Vec<_> = patch
                    .lines()
                    .skip_while(|line| !line.starts_with("@@"))
                    .collect();
                assert!(hunk.contains(&present), "{patch}");
                assert!(!hunk.iter().any(|line| line.starts_with(absent)), "{patch}");
            }
        })
        .await;
}

#[tokio::test]
async fn returns_too_large_for_files_over_the_hard_row_limit() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture
                .put(
                    "huge.md",
                    numbered_lines(GIT_REVIEW_DOCUMENT_LIMITS.max_file_rows + 1),
                )
                .await;
            let bodies = fixture.bodies(GitReviewMode::Working, &["huge.md"]).await;
            let body = &bodies["huge.md"];
            assert_eq!(body.body_state, GitReviewBodyState::TooLarge);
            assert_eq!(
                body.limit_reason,
                Some(GitReviewLimitReason::FileTooManyRows)
            );
            assert_eq!(body.rendered_row_count.get(), 0);
            assert!(body.patch.is_none());
        })
        .await;
}
