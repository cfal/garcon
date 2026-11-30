use std::rc::Rc;

use garcon_contract::git::{
    GitCommitFileStatus, GitCommitFileSummary, GitCommitSnapshotOptions, GitCommitSnapshotReady,
    GitCommitSnapshotResponse, GitComparisonMode, GitComparisonRevisionEndpoint,
    GitComparisonRevisionKind, GitComparisonSnapshotOptions, GitComparisonSnapshotReady,
    GitComparisonSnapshotResponse, GitComparisonToEndpoint, GitHistoryCommitListOptions,
    GitReviewBodyPurpose, GitReviewBodyState, GitReviewDocumentFileBodiesOptions,
    GitReviewDocumentFileBodiesResponse, GitReviewFilePatchBody, RevertCommitOptions,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, OptionalNullable};
use tokio::{fs, task::LocalSet};

use crate::git::{
    commit_history::{get_commit_snapshot, get_history_commits},
    comparison::ComparisonOperations,
    git_domain_error::GitDomainError,
    git_fixture::GitFixture,
    review_diff_batch::GitReviewDiffBatchContext,
    review_document_registry::GitReviewDocumentRegistry,
    review_document_service::GitReviewDocumentOperations,
    status::revert_commit,
    temporary_index::TemporaryGitIndexEnvironment,
};

struct Fixture {
    repo: GitFixture,
    registry: Rc<GitReviewDocumentRegistry>,
    temporary_index: TemporaryGitIndexEnvironment,
}

impl Fixture {
    async fn new() -> Self {
        Self {
            repo: GitFixture::with_commit().await,
            registry: Rc::new(GitReviewDocumentRegistry::default()),
            temporary_index: TemporaryGitIndexEnvironment::default(),
        }
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    async fn put(&self, file: &str, content: impl AsRef<[u8]>) {
        fs::write(self.repo.path().join(file), content)
            .await
            .unwrap();
    }

    async fn commit(&self, message: &str) {
        self.repo.run(&["add", "-A"]).await;
        self.repo.run(&["commit", "-m", message]).await;
    }

    async fn head(&self) -> String {
        self.repo.run(&["rev-parse", "HEAD"]).await.trim().into()
    }

    fn context(&self) -> GitReviewDiffBatchContext<'_> {
        GitReviewDiffBatchContext {
            trace: None,
            signal: None,
            metrics: None,
            temporary_index: &self.temporary_index,
        }
    }

    async fn snapshot_with_parent(
        &self,
        commit: &str,
        parent: OptionalNullable<String>,
    ) -> ExecutorResult<Box<GitCommitSnapshotReady>> {
        let result = get_commit_snapshot(
            &GitCommitSnapshotOptions {
                project_path: self.project().into(),
                commit: commit.into(),
                parent,
                context: Some(5),
                body_candidate_count: Some(4),
            },
            &self.registry,
            None,
            None,
            None,
        )
        .await?;
        let GitCommitSnapshotResponse::Ready(snapshot) = result else {
            panic!("expected a ready snapshot: {result:?}");
        };
        Ok(snapshot)
    }

    async fn snapshot(&self, commit: &str) -> Box<GitCommitSnapshotReady> {
        self.snapshot_with_parent(commit, OptionalNullable::ABSENT)
            .await
            .unwrap()
    }

    async fn comparison(&self) -> Box<GitComparisonSnapshotReady> {
        let result = ComparisonOperations::new(self.registry.clone(), None)
            .get_comparison_snapshot(
                &GitComparisonSnapshotOptions {
                    project_path: self.project().into(),
                    from: GitComparisonRevisionEndpoint {
                        kind: GitComparisonRevisionKind::Revision,
                        revision: "HEAD~1".into(),
                    },
                    to: GitComparisonToEndpoint::Revision {
                        revision: "HEAD".into(),
                    },
                    mode: GitComparisonMode::Direct,
                    context: Some(5),
                    body_candidate_count: None,
                },
                &self.context(),
            )
            .await
            .unwrap();
        let GitComparisonSnapshotResponse::Ready(snapshot) = result else {
            panic!("expected a ready comparison: {result:?}");
        };
        snapshot
    }

    async fn body(&self, document_id: &str, file: &str) -> GitReviewFilePatchBody {
        let result = GitReviewDocumentOperations::new(self.registry.clone())
            .get_review_document_file_bodies(
                &GitReviewDocumentFileBodiesOptions {
                    project_path: self.project().into(),
                    document_id: document_id.into(),
                    files: vec![file.into()],
                    purpose: GitReviewBodyPurpose::Visible,
                },
                &self.context(),
            )
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready {
            mut files,
            errors,
            deferred_files,
            ..
        } = result
        else {
            panic!("expected ready bodies: {result:?}");
        };
        assert!(errors.is_empty(), "{errors:?}");
        assert!(deferred_files.is_empty(), "{deferred_files:?}");
        let body = files.shift_remove(file).unwrap();
        assert_eq!(body.body_state, GitReviewBodyState::Loaded);
        body
    }
}

fn file<'a>(files: &'a [GitCommitFileSummary], path: &str) -> &'a GitCommitFileSummary {
    files.iter().find(|file| file.path == path).unwrap()
}

fn patch_lines(body: &GitReviewFilePatchBody) -> impl Iterator<Item = &str> {
    body.patch.as_ref().unwrap().lines()
}

#[tokio::test]
async fn returns_structured_commit_history_and_lazy_commit_body_rows() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "one\ntwo\n").await;
            fixture.commit("add second line").await;
            let history = get_history_commits(
                &GitHistoryCommitListOptions {
                    project_path: fixture.project().into(),
                    reference: None,
                    limit: Some(10),
                    offset: Some(0),
                },
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(history.project, fixture.project());
            assert_eq!(history.reference, "HEAD");
            assert_eq!(history.commits.len(), 2);
            let head = &history.commits[0];
            assert_eq!(head.author, "Test User");
            assert_eq!(head.author_email, "test@example.invalid");
            assert_eq!(head.subject, "add second line");
            assert_eq!(head.parents.len(), 1);
            let snapshot = fixture.snapshot(&head.hash).await;
            let summary = file(&snapshot.files, "a.txt");
            assert_eq!(summary.status, GitCommitFileStatus::Modified);
            assert_eq!(
                (summary.additions, summary.deletions),
                (Number(1.0), Number(0.0))
            );
            assert_eq!(summary.body_state, GitReviewBodyState::Unloaded);
            assert_eq!(snapshot.first_body_candidates, ["a.txt"]);
            let body = fixture.body(&snapshot.document_id, "a.txt").await;
            assert_eq!(body.body_fingerprint, summary.body_fingerprint);
            assert!(patch_lines(&body).any(|line| line == "+two"));
        })
        .await;
}

#[tokio::test]
async fn renders_root_commits_against_the_empty_tree() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let root = fixture.head().await;
            let snapshot = fixture.snapshot(&root).await;
            assert_eq!(snapshot.commit.hash, root);
            assert!(snapshot.selected_parent.is_none());
            let summary = file(&snapshot.files, "a.txt");
            assert_eq!(summary.status, GitCommitFileStatus::Added);
            assert_eq!(summary.additions, Number(1.0));
        })
        .await;
}

#[tokio::test]
async fn exposes_merge_parents_and_rejects_non_parent_selections() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.repo.run(&["checkout", "-b", "side"]).await;
            fixture.put("side.txt", "side\n").await;
            fixture.commit("side change").await;
            let side = fixture.head().await;
            fixture.repo.run(&["checkout", "main"]).await;
            fixture.put("main.txt", "main\n").await;
            fixture.commit("main change").await;
            let main = fixture.head().await;
            fixture
                .repo
                .run(&["merge", "side", "-m", "merge side"])
                .await;
            let first = fixture.snapshot("HEAD").await;
            assert_eq!(
                first
                    .parent_options
                    .iter()
                    .map(|opt| opt.hash.as_str())
                    .collect::<Vec<_>>(),
                [main.as_str(), side.as_str()]
            );
            assert_eq!(first.selected_parent.as_deref(), Some(main.as_str()));
            assert_eq!(first.files[0].path, "side.txt");
            let second = fixture
                .snapshot_with_parent("HEAD", OptionalNullable::some(side.clone()))
                .await
                .unwrap();
            assert_eq!(second.selected_parent.as_deref(), Some(side.as_str()));
            assert_eq!(second.files[0].path, "main.txt");
            let error = fixture
                .snapshot_with_parent("HEAD", OptionalNullable::some("HEAD~3".into()))
                .await
                .unwrap_err();
            let error = error.downcast_ref::<GitDomainError>().unwrap();
            assert_eq!(error.code, "INVALID_INPUT");
            assert_eq!(
                error.message,
                "Requested parent is not a direct parent of the commit."
            );
        })
        .await;
}

#[tokio::test]
async fn preserves_renamed_paths_in_commit_summaries_and_bodies() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "one\ntwo\nthree\nfour\n").await;
            fixture.commit("expand file").await;
            fixture.repo.run(&["mv", "a.txt", "renamed file.txt"]).await;
            fixture
                .put("renamed file.txt", "one\ntwo\nthree\nfour\nfive\n")
                .await;
            fixture.commit("rename file").await;
            let snapshot = fixture.snapshot("HEAD").await;
            let renamed = file(&snapshot.files, "renamed file.txt");
            assert_eq!(renamed.original_path.as_deref(), Some("a.txt"));
            assert_eq!(renamed.status, GitCommitFileStatus::Renamed);
            assert_eq!(renamed.additions, Number(1.0));
            let body = fixture.body(&snapshot.document_id, &renamed.path).await;
            assert_eq!(
                patch_lines(&body)
                    .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
                    .collect::<Vec<_>>(),
                ["+five"]
            );
        })
        .await;
}

#[tokio::test]
async fn loads_historical_bodies_for_paths_containing_pathspec_metacharacters() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let path = "wild[slug].txt";
            fixture.put(path, "one\n").await;
            fixture.commit("add literal path").await;
            fixture.put(path, "one\ntwo\n").await;
            fixture.commit("change literal path").await;
            let snapshot = fixture.snapshot("HEAD").await;
            let body = fixture.body(&snapshot.document_id, path).await;
            assert!(patch_lines(&body).any(|line| line == "+two"));
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn ignores_user_diff_renderers_when_loading_exact_historical_bodies() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("a.txt", "one\ntwo\n").await;
            fixture.commit("change file").await;
            fixture
                .repo
                .run(&["config", "diff.external", "/bin/true"])
                .await;
            fixture.repo.run(&["config", "color.ui", "always"]).await;
            for document_id in [
                fixture.snapshot("HEAD").await.document_id,
                fixture.comparison().await.document_id,
            ] {
                let body = fixture.body(&document_id, "a.txt").await;
                assert!(patch_lines(&body).any(|line| line == "+two"));
            }
        })
        .await;
}

async fn file_to_directory(fixture: &Fixture, content: &str) {
    fs::create_dir(fixture.repo.path().join("bin"))
        .await
        .unwrap();
    fixture.put("bin/tool", content).await;
    fixture.commit("add tool file").await;
    fs::remove_file(fixture.repo.path().join("bin/tool"))
        .await
        .unwrap();
    fs::create_dir(fixture.repo.path().join("bin/tool"))
        .await
        .unwrap();
}

#[tokio::test]
async fn keeps_a_file_body_separate_when_the_same_path_becomes_a_directory() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            file_to_directory(&fixture, "old\n").await;
            fixture.put("bin/tool/main.sh", "new\n").await;
            fixture.commit("replace tool with directory").await;
            let snapshot = fixture.snapshot("HEAD").await;
            let deleted = file(&snapshot.files, "bin/tool");
            assert_eq!(deleted.status, GitCommitFileStatus::Deleted);
            let body = fixture.body(&snapshot.document_id, &deleted.path).await;
            assert!(patch_lines(&body).any(|line| line == "-old"));
            assert!(!patch_lines(&body).any(|line| line == "+new"));
        })
        .await;
}

#[tokio::test]
async fn isolates_prefix_path_rename_bodies_from_changed_siblings() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            file_to_directory(&fixture, "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n").await;
            let path = "bin/tool/main.sh";
            fixture
                .put(path, "one\ntwo\nthree\nfour\nCHANGED\nsix\nseven\neight\n")
                .await;
            fixture.put("bin/tool/aaa.sh", "sibling-alpha\n").await;
            fixture.put("bin/tool/zzz.bin", [0, 1, 2, 3]).await;
            fixture.commit("move tool below directory").await;
            let snapshot = fixture.snapshot("HEAD").await;
            let comparison = fixture.comparison().await;
            for (document_id, files) in [
                (&snapshot.document_id, &snapshot.files),
                (&comparison.document_id, &comparison.files),
            ] {
                let renamed = file(files, path);
                assert_eq!(renamed.status, GitCommitFileStatus::Renamed);
                assert_eq!(renamed.original_path.as_deref(), Some("bin/tool"));
                assert_eq!(
                    (renamed.additions, renamed.deletions),
                    (Number(1.0), Number(1.0))
                );
                let body = fixture.body(document_id, path).await;
                assert!(patch_lines(&body).any(|line| line == "+CHANGED"));
                assert!(!patch_lines(&body).any(|line| line.contains("sibling-alpha")));
            }
        })
        .await;
}

#[tokio::test]
async fn loads_historical_and_comparison_bodies_for_submodule_changes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let submodule = GitFixture::with_commit().await;
            let path = "vendor/sub";
            let before = submodule.run(&["rev-parse", "HEAD"]).await;
            fixture
                .repo
                .run(&[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    submodule.path().to_str().unwrap(),
                    path,
                ])
                .await;
            fixture.commit("add submodule").await;
            fs::write(submodule.path().join("a.txt"), "one\ntwo\n")
                .await
                .unwrap();
            submodule.run(&["commit", "-am", "update submodule"]).await;
            let after = submodule.run(&["rev-parse", "HEAD"]).await;
            fixture
                .repo
                .run(&[
                    "-C",
                    path,
                    "-c",
                    "protocol.file.allow=always",
                    "fetch",
                    "origin",
                ])
                .await;
            fixture
                .repo
                .run(&["-C", path, "checkout", after.trim()])
                .await;
            fixture.commit("advance submodule").await;
            fixture.repo.run(&["config", "diff.submodule", "log"]).await;
            let snapshot = fixture.snapshot("HEAD").await;
            let summary = file(&snapshot.files, path);
            assert_eq!(summary.status, GitCommitFileStatus::Modified);
            assert_eq!(
                (summary.additions, summary.deletions),
                (Number(1.0), Number(1.0))
            );
            let commit_body = fixture.body(&snapshot.document_id, path).await;
            assert!(
                patch_lines(&commit_body)
                    .any(|line| line == format!("+Subproject commit {}", after.trim()))
            );
            let comparison = fixture.comparison().await;
            let comparison_body = fixture.body(&comparison.document_id, path).await;
            assert!(
                patch_lines(&comparison_body)
                    .any(|line| line == format!("-Subproject commit {}", before.trim()))
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn renders_both_sides_when_a_historical_file_changes_type() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let path = fixture.repo.path().join("a.txt");
            fs::remove_file(&path).await.unwrap();
            fs::symlink("target.txt", path).await.unwrap();
            fixture.commit("replace file with link").await;
            let snapshot = fixture.snapshot("HEAD").await;
            let summary = file(&snapshot.files, "a.txt");
            assert_eq!(summary.status, GitCommitFileStatus::TypeChanged);
            let commit_body = fixture.body(&snapshot.document_id, "a.txt").await;
            assert!(patch_lines(&commit_body).any(|line| line == "-one"));
            assert!(patch_lines(&commit_body).any(|line| line == "+target.txt"));
            let comparison = fixture.comparison().await;
            let comparison_body = fixture.body(&comparison.document_id, "a.txt").await;
            assert!(patch_lines(&comparison_body).any(|line| line == "+target.txt"));
        })
        .await;
}

#[tokio::test]
async fn reverts_a_selected_non_head_commit_by_hash() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("b.txt", "two\n").await;
            fixture.commit("add b").await;
            let commit = fixture.head().await;
            fixture.put("c.txt", "three\n").await;
            fixture.commit("add c").await;
            let result = revert_commit(&RevertCommitOptions {
                project_path: fixture.project().into(),
                commit,
            })
            .await
            .unwrap();
            assert!(result.success);
            assert!(
                !fs::try_exists(fixture.repo.path().join("b.txt"))
                    .await
                    .unwrap()
            );
            assert!(
                fs::try_exists(fixture.repo.path().join("c.txt"))
                    .await
                    .unwrap()
            );
            assert_eq!(
                fixture.repo.run(&["log", "-1", "--pretty=%s"]).await.trim(),
                "Revert \"add b\""
            );
        })
        .await;
}
