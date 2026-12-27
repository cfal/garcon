mod stashes;
mod transport;

use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

use garcon_contract::{
    git::{
        BranchOptions, CommitIndexOptions, CommitOptions, ConflictAcceptOptions,
        CreateWorktreeOptions, FileHistoryOptions, FileOptions, GitCommitScope, GitConflictSide,
        GitLineSelection, GitMethod, GitMutationResult, GitStageMode, GitStashEntry,
        RevertCommitOptions, StageHunkOptions, StagePathsOptions, StageSelectionOptions,
        StashCreateOptions, StashRefOptions,
    },
    git_execution::{
        ExecutionStageHunkOptions, ExecutionStageSelectionOptions, GIT_MAX_CONCURRENT_QUERIES,
        GitSelectionProof,
    },
    git_request_validation::validate_git_request,
    git_result_validation::validate_git_result,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use serde_json::Value;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::git::review_document_registry::{
    GitReviewDocumentRegistry, GitReviewDocumentRegistryOptions,
};
use crate::git::runtime::GitRuntimeObservers;
#[cfg(unix)]
use crate::git::tests::repository_lock_probe::probe_next_lock;

struct Fixture {
    coordination: Rc<crate::git::runtime::GitCoordination>,
    git: Rc<GitRuntime>,
    repo: GitFixture,
    original: String,
}

impl Fixture {
    async fn new() -> Self {
        Self::configured(None).await
    }

    async fn configured(max_body_bytes: Option<f64>) -> Self {
        let repo = GitFixture::empty();
        repo.run(&["init", "-b", "main"]).await;
        repo.run(&["config", "user.name", "Synthetic Author"]).await;
        repo.run(&["config", "user.email", "test@example.invalid"])
            .await;
        let original: String = (0..30).map(|index| format!("line {index}\n")).collect();
        fs::write(repo.path().join("example.txt"), &original)
            .await
            .unwrap();
        repo.run(&["add", "example.txt"]).await;
        repo.run(&["commit", "-m", "initial"]).await;
        let base = repo.path().parent().unwrap();
        let review_registry = max_body_bytes.map(|max_body_bytes| {
            Rc::new(GitReviewDocumentRegistry::new(
                GitReviewDocumentRegistryOptions {
                    max_body_bytes,
                    ..Default::default()
                },
            ))
        });
        let coordination = Rc::<crate::git::runtime::GitCoordination>::default();
        let git = Rc::new(GitRuntime::with_coordination(
            Self::options(base, "serving-one", review_registry),
            coordination.clone(),
        ));
        Self {
            coordination,
            git,
            repo,
            original,
        }
    }

    fn runtime(
        base: &Path,
        instance_id: &str,
        review_registry: Option<Rc<GitReviewDocumentRegistry>>,
    ) -> GitRuntime {
        GitRuntime::new(Self::options(base, instance_id, review_registry))
    }

    fn options(
        base: &Path,
        instance_id: &str,
        review_registry: Option<Rc<GitReviewDocumentRegistry>>,
    ) -> GitRuntimeOptions {
        GitRuntimeOptions {
            protected_roots: Default::default(),
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: instance_id.into(),
            },
            project_base_path: base.to_str().unwrap().into(),
            child_environment: None,
            review_registry,
            assert_available: None,
        }
    }

    fn project(&self) -> &str {
        self.repo.path().to_str().unwrap()
    }

    fn project_options(&self) -> ProjectOptions {
        ProjectOptions {
            project_path: self.project().into(),
        }
    }

    fn select_file(&self, file: &str) -> FileOptions {
        FileOptions {
            project_path: self.project().into(),
            file: file.into(),
        }
    }

    async fn put(&self, file: &str, text: &str) {
        fs::write(self.repo.path().join(file), text).await.unwrap();
    }

    async fn read(&self, file: &str) -> String {
        fs::read_to_string(self.repo.path().join(file))
            .await
            .unwrap()
    }

    async fn commit(&self, file: &str, message: &str) -> garcon_contract::git::GitCommitResult {
        self.git
            .commit(
                CommitOptions {
                    project_path: self.project().into(),
                    files: vec![file.into()],
                    message: message.into(),
                },
                None,
            )
            .await
            .unwrap()
            .result
    }

    async fn selection(&self, file: &str) -> ExecutionStageHunkOptions {
        let snapshot = self
            .git
            .get_workbench_snapshot(
                GitWorkbenchSnapshotOptions {
                    project_path: self.project().into(),
                    mode: GitReviewMode::Working,
                    context: 2,
                    selected_file: OptionalNullable::ABSENT,
                    body_candidate_count: None,
                },
                None,
            )
            .await
            .unwrap();
        let GitWorkbenchSnapshotResponse::Ready(ready) = snapshot.result else {
            panic!("{:?}", snapshot.result);
        };
        let document = GitReviewDocumentRef {
            executor_id: snapshot.scope.executor_id,
            instance_id: snapshot.scope.instance_id,
            document_id: ready.review_summary.document_id,
        };
        let loaded = self
            .git
            .get_review_document_file_bodies(
                ExecutionGitReviewDocumentFileBodiesOptions {
                    project_path: self.project().into(),
                    files: vec![file.into()],
                    document: document.clone(),
                    purpose: GitReviewBodyPurpose::Visible,
                },
                None,
            )
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready { files, .. } = loaded.result else {
            panic!("{:?}", loaded.result);
        };
        let body = &files[file];
        ExecutionStageHunkOptions {
            hunk: StageHunkOptions {
                project_path: self.project().into(),
                file: file.into(),
                mode: GitStageMode::Stage,
                context_lines: Some(2),
                hunk_index: 0,
            },
            proof: GitSelectionProof {
                document,
                body_fingerprint: body.body_fingerprint.clone(),
                patch_digest: body.patch_digest.clone().unwrap(),
            },
        }
    }
}

fn expect_service_error<T>(result: ExecutorResult<T>, code: Code) -> GitServiceError {
    let error = result.err().expect("expected service error");
    let error = error.downcast::<GitServiceError>().unwrap();
    assert_eq!(error.code, code, "{error}");
    *error
}

#[tokio::test]
async fn executor_service_scopes_operations_and_rejects_untrusted_fields_before_execution() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let project = fixture.project();
        let status = fixture.git.get_status(fixture.project_options(), None).await.unwrap();
        assert_eq!(status.scope.executor_id, "local");
        assert_eq!(status.scope.instance_id, "serving-one");
        assert_eq!(status.result.branch, "main");
        for (method, input) in [
            (GitMethod::Checkout, json!({"projectPath": project, "ref": "main", "env": {"GIT_DIR": "/wrong"}})),
            (GitMethod::StageSelection, json!({"projectPath": project, "file": "x", "mode": "stage", "selection": {"lineIndices": [0]}})),
        ] {
            assert_eq!(validate_git_request(method, &input).unwrap_err().code, Code::GIT_INVALID_INPUT);
        }
        for method in [GitMethod::ApplyStash, GitMethod::PopStash, GitMethod::DropStash] {
            let mut input = json!({"projectPath": project, "stashRef": "stash@{0}"});
            assert!(validate_git_request(method, &input).is_err());
            input["expectedHash"] = json!("HEAD");
            assert!(validate_git_request(method, &input).is_err());
            input["expectedHash"] = json!("a".repeat(40));
            validate_git_request(method, &input).unwrap();
        }
        let entry = json!({"index": 0, "ref": "stash@{0}", "hash": "a".repeat(40), "message": "On main: listed", "date": "2026-01-01 00:00:00 +0000"});
        let listed = |stashes: Vec<Value>| json!({"executorId": "local", "instanceId": "serving-one", "stashes": stashes});
        let mut second = entry.clone();
        second["index"] = json!(1);
        second["ref"] = json!("stash@{1}");
        validate_git_result(GitMethod::GetStashes, &listed(vec![entry.clone(), second.clone()]), &status.scope).unwrap();
        for invalid in [
            vec![entry.clone(), entry.clone()],
            vec![{
                let mut timestamp = entry.clone();
                timestamp["index"] = json!(-1);
                timestamp["ref"] = json!("stash@{2026-01-01 00:00:00 +0000}");
                timestamp
            }],
            vec![{ let mut wrong = entry.clone(); wrong["ref"] = json!("stash@{1}"); wrong }],
            vec![{ let mut wrong = entry; wrong["hash"] = json!("listed"); wrong }],
        ] {
            assert_eq!(validate_git_result(GitMethod::GetStashes, &listed(invalid), &status.scope).unwrap_err().code, Code::GIT_INVALID_RESULT);
        }
        let item = json!({"hash": "b".repeat(40), "author": "Synthetic Author", "email": "test@example.invalid", "date": "2026-01-01 00:00:00 +0000", "subject": "listed"});
        assert_eq!(validate_git_result(
            GitMethod::GetFileHistory, &json!({"executorId": "local", "instanceId": "serving-one", "commits": [item, item]}), &status.scope,
        ).unwrap_err().code, Code::GIT_INVALID_RESULT);
        let other = GitFixture::empty();
        let snapshot = fixture.git.get_workbench_snapshot(
            GitWorkbenchSnapshotOptions {
                project_path: other.path().to_str().unwrap().into(), mode: GitReviewMode::Working,
                context: 5, selected_file: OptionalNullable::ABSENT, body_candidate_count: None,
            }, None,
        ).await.unwrap().result;
        assert!(matches!(snapshot, GitWorkbenchSnapshotResponse::NotGitRepository { .. }));
    }).await;
}

#[tokio::test]
async fn admits_normal_query_bursts_while_bounding_active_reads_across_serving_instances() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = Fixture::new().await;
            let arrivals = Rc::new(Cell::new(0));
            let (entered, arrivals_received) = oneshot::channel();
            let entered = Rc::new(RefCell::new(Some(entered)));
            let release = Rc::new(Barrier::new(GIT_MAX_CONCURRENT_QUERIES + 1));
            let validate_repository = Box::new({
                let (arrivals, release) = (arrivals.clone(), release.clone());
                move |_: &str| {
                    let count = arrivals.get() + 1;
                    arrivals.set(count);
                    if count == GIT_MAX_CONCURRENT_QUERIES {
                        entered.borrow_mut().take().unwrap().send(()).unwrap();
                    }
                    let release = release.clone();
                    let held: futures::future::LocalBoxFuture<'static, ()> = Box::pin(async move {
                        release.wait().await;
                    });
                    held
                }
            });
            let refusals = Rc::new(RefCell::new(Vec::new()));
            let capture_refusal = || {
                let refusals = refusals.clone();
                Box::new(move |diagnostic: &Value| refusals.borrow_mut().push(diagnostic.clone()))
            };
            let base = fixture.repo.path().parent().unwrap();
            let replacement = GitRuntime::with_observers(
                fixture.coordination.clone(),
                Fixture::options(base, "other-instance", None),
                GitRuntimeObservers {
                    admission_refused: Some(capture_refusal()),
                    ..Default::default()
                },
            );
            fixture.git = Rc::new(GitRuntime::with_observers(
                fixture.coordination.clone(),
                Fixture::options(base, "serving-one", None),
                GitRuntimeObservers {
                    validate_repository: Some(validate_repository),
                    admission_refused: Some(capture_refusal()),
                    ..Default::default()
                },
            ));
            let active: Vec<_> = (0..GIT_MAX_CONCURRENT_QUERIES)
                .map(|_| {
                    let request = fixture.project_options();
                    let git = fixture.git.clone();
                    tokio::task::spawn_local(async move {
                        git.get_repo_info(request, None).await.unwrap()
                    })
                })
                .collect();
            timeout(Duration::from_secs(5), arrivals_received)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(arrivals.get(), 8);
            for git in [fixture.git.as_ref(), &replacement] {
                let error = expect_service_error(
                    git.get_repo_info(fixture.project_options(), None).await,
                    Code::GIT_SERVICE_BUSY,
                );
                assert_eq!(error.status, 503);
            }
            let independent = Fixture::runtime(base, "independent", None);
            assert!(
                independent
                    .get_repo_info(fixture.project_options(), None)
                    .await
                    .unwrap()
                    .result
                    .is_git_repository
            );
            let refusals = refusals.take();
            assert_eq!(refusals.len(), 1);
            let refusal = &refusals[0];
            assert_eq!(refusal["method"], "getRepoInfo");
            assert_eq!(refusal["reads"], GIT_MAX_CONCURRENT_QUERIES);
            assert_eq!(refusal["mutations"], 0);
            let admitted = refusal["admitted"].as_array().unwrap();
            assert_eq!(admitted.len(), GIT_MAX_CONCURRENT_QUERIES);
            for operation in admitted {
                assert_eq!(operation["method"], "getRepoInfo");
                assert_eq!(operation["aborted"], false);
                assert!(operation["ageMs"].is_number());
            }
            release.wait().await;
            for result in active {
                assert!(result.await.unwrap().result.is_git_repository);
            }
            assert_eq!(
                replacement
                    .get_repo_info(fixture.project_options(), None)
                    .await
                    .unwrap()
                    .scope
                    .instance_id,
                "other-instance"
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_an_ancestor_repository_outside_the_executor_base_and_escaping_file_symlinks() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let allowed = fixture.repo.path().join("allowed");
            fs::create_dir(&allowed).await.unwrap();
            let restricted = Fixture::runtime(&allowed, "restricted", None);
            expect_service_error(
                restricted
                    .get_status(
                        ProjectOptions {
                            project_path: allowed.to_str().unwrap().into(),
                        },
                        None,
                    )
                    .await,
                Code::GIT_OUTSIDE_BASE,
            );
            let outside = GitFixture::empty();
            let outside_file = outside.path().join("outside.txt");
            fs::write(&outside_file, "outside").await.unwrap();
            fs::symlink(outside_file, fixture.repo.path().join("link.txt"))
                .await
                .unwrap();
            expect_service_error(
                fixture
                    .git
                    .get_conflict_details(fixture.select_file("link.txt"), None)
                    .await,
                Code::GIT_OUTSIDE_BASE,
            );
            expect_service_error(
                fixture
                    .git
                    .stage_paths(
                        StagePathsOptions {
                            project_path: fixture.project().into(),
                            paths: vec!["../outside.txt".into()],
                            mode: GitStageMode::Stage,
                        },
                        None,
                    )
                    .await,
                Code::GIT_OUTSIDE_BASE,
            );
        })
        .await;
}

#[tokio::test]
async fn validates_every_read_once_and_revalidates_mutations_after_locking() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let checks = Rc::new(Cell::new(0));
            let observed = GitRuntime::with_observers(
                fixture.coordination.clone(),
                Fixture::options(fixture.repo.path().parent().unwrap(), "observed", None),
                GitRuntimeObservers {
                    validate_repository: Some(Box::new({
                        let (checks, expected) = (checks.clone(), fixture.project().to_owned());
                        move |project| {
                            assert_eq!(project, expected);
                            checks.set(checks.get() + 1);
                            Box::pin(async {})
                        }
                    })),
                    ..Default::default()
                },
            );
            fixture
                .git
                .get_repo_info(fixture.project_options(), None)
                .await
                .unwrap();
            assert_eq!(checks.get(), 0);
            for count in [1, 2] {
                observed
                    .get_repo_info(fixture.project_options(), None)
                    .await
                    .unwrap();
                assert_eq!(checks.get(), count);
            }
            observed
                .create_branch(
                    BranchOptions {
                        project_path: fixture.project().into(),
                        branch: "validated".into(),
                        base_ref: None,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(checks.get(), 4);
            fixture
                .git
                .get_repo_info(fixture.project_options(), None)
                .await
                .unwrap();
            assert_eq!(checks.get(), 4);
        })
        .await;
}

#[tokio::test]
async fn filters_forbidden_sibling_worktrees_and_validates_missing_creation_destinations() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let project = fixture.project();
            let sandbox = GitFixture::empty();
            let root = sandbox.path();
            let repository = root.join("repo");
            fs::rename(fixture.repo.path(), &repository).await.unwrap();
            let git = Fixture::runtime(root, "limited", None);
            let project_path = repository.to_str().unwrap();
            let create = |path: &str| CreateWorktreeOptions {
                project_path: project_path.into(),
                worktree_path: path.into(),
                branch: Some("other".into()),
                base_ref: None,
                new_branch: None,
                detach: None,
            };
            expect_service_error(
                git.create_worktree(create("../../outside/missing"), None)
                    .await,
                Code::GIT_OUTSIDE_BASE,
            );
            let linked = root.join("allowed");
            let outcome = git
                .create_worktree(create(linked.to_str().unwrap()), None)
                .await
                .unwrap()
                .result;
            assert_eq!(outcome.worktree_path.as_deref(), linked.to_str());
            let restricted = Fixture::runtime(&repository, "scope", None);
            let worktrees = restricted
                .get_worktrees(
                    ProjectOptions {
                        project_path: project_path.into(),
                    },
                    None,
                )
                .await
                .unwrap()
                .result
                .worktrees;
            assert_eq!(worktrees.len(), 1);
            assert_eq!(worktrees[0].path, project_path);
            assert!(!fs::try_exists(project).await.unwrap());
        })
        .await;
}

#[tokio::test]
async fn partial_staging_binds_to_the_displayed_patch_and_rejects_changed_contents_and_instances() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture
                .put(
                    "example.txt",
                    &fixture.original.replace("line 2\n", "changed\n"),
                )
                .await;
            let selected = fixture.selection("example.txt").await;
            let mut stale = selected.clone();
            stale.proof.document.instance_id = "old".into();
            expect_service_error(
                fixture.git.stage_hunk(stale, None).await,
                Code::GIT_STALE_DOCUMENT,
            );
            fixture
                .put(
                    "example.txt",
                    &fixture.original.replace("line 2\n", "different\n"),
                )
                .await;
            expect_service_error(
                fixture.git.stage_hunk(selected, None).await,
                Code::GIT_STALE_DOCUMENT,
            );
            fixture
                .git
                .stage_hunk(fixture.selection("example.txt").await, None)
                .await
                .unwrap();
            assert!(
                fixture
                    .repo
                    .run(&["diff", "--cached"])
                    .await
                    .contains("+different")
            );
        })
        .await;
}

#[tokio::test]
async fn evicted_patch_digests_survive_git_configuration_changes_that_merge_hunk_boundaries() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::configured(Some(0.0)).await;
            fixture
                .put(
                    "example.txt",
                    &fixture
                        .original
                        .replace("line 2\n", "first\n")
                        .replace("line 20\n", "second\n"),
                )
                .await;
            let selected = fixture.selection("example.txt").await;
            fixture
                .repo
                .run(&["config", "diff.interHunkContext", "40"])
                .await;
            expect_service_error(
                fixture.git.stage_hunk(selected.clone(), None).await,
                Code::GIT_STALE_DOCUMENT,
            );
            assert_eq!(fixture.repo.run(&["diff", "--cached"]).await, "");
            let refreshed = fixture.selection("example.txt").await;
            assert_ne!(
                refreshed.proof.document.document_id,
                selected.proof.document.document_id
            );
            assert_ne!(refreshed.proof.patch_digest, selected.proof.patch_digest);
            fixture.git.stage_hunk(refreshed, None).await.unwrap();
            assert!(
                fixture
                    .repo
                    .run(&["diff", "--cached"])
                    .await
                    .contains("+second")
            );
        })
        .await;
}

#[tokio::test]
async fn untracked_files_retain_partial_staging_and_failed_selection_cleanup() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("new.txt", "new content\n").await;
            let selected = fixture.selection("new.txt").await;
            let mut invalid = selected.clone();
            invalid.hunk.hunk_index = 10;
            assert!(fixture.git.stage_hunk(invalid, None).await.is_err());
            assert_eq!(fixture.repo.run(&["ls-files", "new.txt"]).await, "");
            fixture.git.stage_hunk(selected, None).await.unwrap();
            assert_eq!(
                fixture.repo.run(&["show", ":new.txt"]).await,
                "new content\n"
            );
        })
        .await;
}

#[tokio::test]
async fn retired_services_and_cancelled_requests_never_execute_mutations() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let request = |branch: &str| BranchOptions {
                project_path: fixture.project().into(),
                branch: branch.into(),
                base_ref: None,
            };
            let signal = CancellationToken::new();
            signal.cancel();
            assert!(
                fixture
                    .git
                    .create_branch(
                        request("cancelled"),
                        Some(ExecutorCallOptions {
                            signal: Some(signal),
                            ..Default::default()
                        })
                    )
                    .await
                    .is_err()
            );
            fixture.git.dispose();
            assert!(
                fixture
                    .git
                    .create_branch(request("retired"), None)
                    .await
                    .is_err()
            );
            assert_eq!(fixture.repo.run(&["branch", "--list"]).await, "* main\n");
        })
        .await;
}

#[tokio::test]
async fn untracked_selections_preserve_an_absent_final_newline() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            for (file, use_hunk) in [("stage-hunk.txt", true), ("stage-selection.txt", false)] {
                fixture.put(file, "no newline").await;
                let selected = fixture.selection(file).await;
                if use_hunk {
                    fixture.git.stage_hunk(selected, None).await.unwrap();
                } else {
                    let hunk = selected.hunk;
                    fixture
                        .git
                        .stage_selection(
                            ExecutionStageSelectionOptions {
                                selection: StageSelectionOptions {
                                    project_path: hunk.project_path,
                                    file: hunk.file,
                                    mode: hunk.mode,
                                    context_lines: hunk.context_lines,
                                    selection: GitLineSelection {
                                        line_indices: vec![0],
                                    },
                                },
                                proof: selected.proof,
                            },
                            None,
                        )
                        .await
                        .unwrap();
                }
                assert_eq!(
                    fixture.repo.run(&["show", &format!(":{file}")]).await,
                    "no newline"
                );
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn linked_worktrees_share_locks_until_native_work_settles_including_across_serving_instances()
{
    LocalSet::new().run_until(async {
        let fixture = Fixture::new().await;
        let linked_root = GitFixture::empty();
        let linked = linked_root.path().join("linked");
        let linked_project = linked.to_str().unwrap();
        fixture.repo.run(&["worktree", "add", "-b", "linked", linked_project]).await;
        let other = GitRuntime::with_coordination(Fixture::options(linked_root.path(), "other-instance", None), fixture.coordination.clone());
        let (entered, first_ready) = oneshot::channel();
        let settled = Rc::new(Cell::new(false));
        let first = fixture.git.invoke(GitMethod::InitialCommit, fixture.project_options(), None, None, {
            let settled = settled.clone();
            async move |_, request, _| {
                start_tracked_git(&request.project_path, entered, settled).await;
                Ok(successful_commit())
            }
        });
        tokio::pin!(first);
        let input = timeout(Duration::from_secs(5), async {
            tokio::select! {
                waiter = first_ready => waiter.unwrap(),
                result = &mut first => panic!("first mutation released its native process: {result:?}"),
            }
        }).await.unwrap();
        let independent = Fixture::runtime(linked_root.path(), "independent", None);
        let isolated = independent.invoke(GitMethod::InitialCommit, ProjectOptions { project_path: linked_project.into() }, None, None,
            async |_, _, _| Ok(successful_commit()));
        assert!(timeout(Duration::from_secs(5), isolated).await.unwrap().unwrap().result.success);
        let (waiting, acquired) = probe_next_lock();
        let second = other.invoke(GitMethod::InitialCommit, ProjectOptions { project_path: linked_project.into() }, None, None, {
            let settled = settled.clone();
            async move |_, _, _| { assert!(settled.get()); Ok(successful_commit()) }
        });
        tokio::pin!(second);
        timeout(Duration::from_secs(5), async {
            tokio::select! {
                queued = waiting => queued.unwrap(),
                result = &mut second => panic!("linked mutation did not queue: {result:?}"),
            }
        }).await.unwrap();
        assert!(!acquired.get());
        assert!(!settled.get());
        drop(input);
        let (one, two) = timeout(Duration::from_secs(5), async { tokio::join!(first, second) }).await.unwrap();
        assert!(one.unwrap().result.success && two.unwrap().result.success);
        assert!(acquired.get());
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn nested_repository_mutations_reenter_only_the_same_lock() {
    use crate::git::repository_coordination::with_repository_mutation;
    use garcon_base::keyed_lock::KeyedLock;

    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let project = fixture.project();
            let first = KeyedLock::default();
            let second = KeyedLock::default();
            let nested = with_repository_mutation(&first, project, || async {
                with_repository_mutation(&first, project, || async { Ok(()) }).await?;
                let (_requested, acquired) = probe_next_lock();
                with_repository_mutation(&second, project, || async { Ok(()) }).await?;
                assert!(acquired.get());
                Ok(())
            });
            timeout(Duration::from_secs(5), nested)
                .await
                .unwrap()
                .unwrap();
        })
        .await;
}

#[cfg(unix)]
fn successful_commit() -> GitMutationResult {
    GitMutationResult {
        success: true,
        output: None,
        output_truncated: None,
        message: None,
        remote_name: None,
        remote_branch: None,
        worktree_path: None,
    }
}

#[tokio::test]
async fn selected_file_commits_preserve_unrelated_staged_and_unstaged_contents() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            fixture.put("other.txt", "staged\n").await;
            fixture
                .git
                .stage_paths(
                    StagePathsOptions {
                        project_path: fixture.project().into(),
                        paths: vec!["other.txt".into()],
                        mode: GitStageMode::Stage,
                    },
                    None,
                )
                .await
                .unwrap();
            fixture.put("other.txt", "unstaged\n").await;
            fixture.put("example.txt", "selected\n").await;
            let committed = fixture.commit("example.txt", "selected only").await;
            assert_eq!(committed.commit_scope, GitCommitScope::SelectedFiles);
            assert!(committed.index_synchronized);
            assert_eq!(
                fixture
                    .repo
                    .run(&["show", "--pretty=", "--name-only", "HEAD"])
                    .await,
                "example.txt\n"
            );
            assert_eq!(fixture.repo.run(&["show", ":other.txt"]).await, "staged\n");
            assert_eq!(fixture.read("other.txt").await, "unstaged\n");
            fixture
                .git
                .commit_index(
                    CommitIndexOptions {
                        project_path: fixture.project().into(),
                        message: "staged remainder".into(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                fixture.repo.run(&["show", "HEAD:other.txt"]).await,
                "staged\n"
            );
        })
        .await;
}
