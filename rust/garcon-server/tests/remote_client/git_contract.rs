//! Native counterparts to git-rpc.test.ts, gh-rpc.test.ts and git-dispatch-deadline.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, rc::Rc, time::Duration};

use futures::poll;
use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::{
    gh::GetPullRequestRequest,
    git::{
        BlameOptions, BranchOptions, CheckoutOptions, CommitIndexOptions,
        CommitMessageContextOptions, CreateWorktreeOptions, FileHistoryOptions, FileOptions,
        GitCommitSnapshotOptions, GitCommitSnapshotResponse, GitComparisonMode,
        GitComparisonRevisionEndpoint, GitComparisonRevisionKind, GitComparisonSnapshotOptions,
        GitComparisonSnapshotResponse, GitComparisonToEndpoint, GitHistoryCommitListOptions,
        GitRefsOptions, GitReviewBodyPurpose, GitReviewBodyState,
        GitReviewDocumentFileBodiesResponse, GitReviewMode, GitStageMode,
        GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse, GraphOptions, ProjectOptions,
        PushOptions, RemoveWorktreeOptions, StageHunkOptions, StagePathsOptions,
        StashCreateOptions, StashRefOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode as Code},
    git_execution::{
        ExecutionGitReviewDocumentFileBodiesOptions, ExecutionStageHunkOptions,
        GIT_MAX_RESULT_BYTES, GitReviewDocumentRef, GitSelectionProof,
    },
};
use garcon_executor::{Executor, ExecutorOptions};
use garcon_interface::{
    errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability,
    git::ExecutionGitService, resources::ExecutorCallOptions,
};
use garcon_js::performance_now_ms;
use garcon_link::rpc::{ExecutorRpc, RpcTimeout};
use remote_faults::{
    Fixture, FrozenTime, cancelled, in_both_directions, in_both_directions_with_reverse_requests,
};
use serde_json::json;
use tokio::{
    fs,
    process::Command,
    time::{Instant, advance},
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
mod gh;

async fn git(dir: &str, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn repository(fixture: &Fixture) -> ProjectOptions {
    initialize_repository(&fixture.project).await
}

async fn initialize_repository(path: &str) -> ProjectOptions {
    git(path, &["init", "-b", "main"]).await;
    git(path, &["config", "user.email", "fixture@example.invalid"]).await;
    git(path, &["config", "user.name", "Fixture"]).await;
    git(path, &["config", "commit.gpgsign", "false"]).await;
    fs::write(std::path::Path::new(path).join("example.txt"), "original\n")
        .await
        .unwrap();
    git(path, &["add", "example.txt"]).await;
    git(path, &["commit", "-m", "initial"]).await;
    ProjectOptions {
        project_path: path.into(),
    }
}

fn git_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
    expected: Code,
) -> &'a GitServiceError {
    let error = error
        .downcast_ref::<GitServiceError>()
        .unwrap_or_else(|| panic!("expected {expected}, got {error}"));
    assert_eq!(error.code, expected);
    error
}

fn definite(error: &(dyn std::error::Error + 'static), message: &str) {
    let error = as_agent_call_error(error).unwrap();
    assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
    assert_eq!(error.message, message);
}

fn timeout(ms: f64) -> Option<ExecutorCallOptions> {
    Some(ExecutorCallOptions {
        timeout_ms: Some(ms),
        ..Default::default()
    })
}

fn working(project: &str) -> GitWorkbenchSnapshotOptions {
    GitWorkbenchSnapshotOptions {
        project_path: project.into(),
        mode: GitReviewMode::Working,
        context: 3,
        selected_file: Default::default(),
        body_candidate_count: None,
    }
}

async fn document(git: &dyn ExecutionGitService, project: &str) -> GitReviewDocumentRef {
    let snapshot = git
        .get_workbench_snapshot(working(project), None)
        .await
        .unwrap();
    let GitWorkbenchSnapshotResponse::Ready(ready) = snapshot.result else {
        panic!("expected workbench snapshot");
    };
    GitReviewDocumentRef {
        executor_id: snapshot.scope.executor_id,
        instance_id: snapshot.scope.instance_id,
        document_id: ready.review_summary.document_id.clone(),
    }
}

async fn assert_bounded_batches(git: &dyn ExecutionGitService, project: &str) {
    let paths = ["quoted-file.ts".to_owned(), "unicode-\u{e9}.ts".to_owned()];
    let content = ("const value = \"\\\\\u{e9}\";".repeat(100) + "\n").repeat(900);
    for path in &paths {
        fs::write(std::path::Path::new(project).join(path), &content)
            .await
            .unwrap();
    }
    let mut request = ExecutionGitReviewDocumentFileBodiesOptions {
        project_path: project.into(),
        files: paths.to_vec(),
        purpose: GitReviewBodyPurpose::Visible,
        document: document(git, project).await,
    };
    for _ in 0..2 {
        let response = git
            .get_review_document_file_bodies(request.clone(), None)
            .await
            .unwrap();
        assert!(serde_json::to_vec(&response).unwrap().len() < GIT_MAX_RESULT_BYTES);
        let GitReviewDocumentFileBodiesResponse::Ready {
            files,
            deferred_files,
            ..
        } = response.result
        else {
            panic!("expected a bounded body batch");
        };
        assert_eq!(files.len(), 1);
        assert_eq!(deferred_files.len(), 1);
        assert_ne!(files.first().unwrap().0, &deferred_files[0]);
        assert!(
            paths
                .iter()
                .all(|path| files.contains_key(path) || deferred_files.contains(path))
        );
        let continuation = git
            .get_review_document_file_bodies(
                ExecutionGitReviewDocumentFileBodiesOptions {
                    files: deferred_files,
                    ..request.clone()
                },
                None,
            )
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready {
            files,
            deferred_files,
            ..
        } = continuation.result
        else {
            panic!("expected the deferred body");
        };
        assert!(deferred_files.is_empty());
        assert_eq!(files.len(), 1);
        let body = files.first().unwrap().1;
        assert_eq!(body.body_state, GitReviewBodyState::Loaded);
        let digest = body.patch_digest.as_deref().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
    }
    fs::write(std::path::Path::new(project).join(&paths[1]), "replaced\n")
        .await
        .unwrap();
    request.files = vec![paths[1].clone()];
    assert!(matches!(
        git.get_review_document_file_bodies(request, None)
            .await
            .unwrap()
            .result,
        GitReviewDocumentFileBodiesResponse::Stale { .. }
    ));
}

remote_fault_test! {
async fn large_review_batches_defer_without_exceeding_the_result_cap() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let project = workspace.path().canonicalize().unwrap();
            let project = project.to_str().unwrap();
            initialize_repository(project).await;
            let local = Executor::start(ExecutorOptions {
                executor_id: "local".into(),
                project_base_path: project.into(),
                terminal_runtime_id: None,
                user_shell: None,
                child_environment: None,
                integrations: None,
            })
            .await
            .unwrap();
            let git = local.api().get_git_service(None).await.unwrap();
            assert_bounded_batches(git.as_ref(), project).await;
            local.api().dispose().await.unwrap();
        })
        .await;
    in_both_directions(async |fixture| {
        repository(fixture).await;
        let git = fixture.client.get_git_service(None).await.unwrap();
        assert_bounded_batches(git.as_ref(), &fixture.project).await;
    })
    .await;
}
}

remote_fault_test! {
async fn incomplete_review_summaries_fail_without_retiring_the_remote() {
    in_both_directions(async |fixture| {
        repository(fixture).await;
        fs::write(
            std::path::Path::new(&fixture.project).join("example.txt"),
            "changed\n",
        )
        .await
        .unwrap();
        let git = fixture.client.get_git_service(None).await.unwrap();
        let mut replies = fixture
            .from_worker
            .hold("result", "git.getWorkbenchSnapshot");
        for field in ["indexStatus", "workTreeStatus", "isGenerated"] {
            let mut query = Box::pin(git.get_workbench_snapshot(working(&fixture.project), None));
            assert!(poll!(&mut query).is_pending());
            replies.recv().await.unwrap().release_edited(|frame| {
                assert!(
                    frame["value"]["reviewSummary"]["files"][0]
                        .as_object_mut()
                        .unwrap()
                        .remove(field)
                        .is_some()
                );
            });
            git_error(query.await.unwrap_err().as_ref(), Code::GIT_INVALID_RESULT);
        }
        drop(replies);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        document(git.as_ref(), &fixture.project).await;
    })
    .await;
}
}

remote_fault_test! {
async fn git_and_gh_read_deadlines_stay_typed_but_an_admitted_mutation_is_uncertain() {
    in_both_directions(async |fixture| {
        let target = repository(fixture).await;
        let git = fixture.client.get_git_service(None).await.unwrap();
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let mut status = fixture.from_worker.hold("result", "git.getStatus");
        let signal = CancellationToken::new();
        let mut read = Box::pin(git.get_status(target.clone(), cancelled(&signal)));
        assert!(poll!(&mut read).is_pending());
        let late = status.recv().await.unwrap();
        signal.cancel();
        git_error(read.await.unwrap_err().as_ref(), Code::GIT_TIMEOUT);
        late.release();
        {
            let _time = FrozenTime::new();
            let mut read = Box::pin(git.get_status(target, timeout(300.0)));
            assert!(poll!(&mut read).is_pending());
            let late = status.recv().await.unwrap();
            advance(Duration::from_millis(301)).await;
            git_error(read.await.unwrap_err().as_ref(), Code::GIT_TIMEOUT);
            late.release();
            let mut gh_status = fixture.from_worker.hold("result", "gh.getStatus");
            let mut read = Box::pin(gh.get_status(timeout(500.0)));
            assert!(poll!(&mut read).is_pending());
            let late = gh_status.recv().await.unwrap();
            advance(Duration::from_millis(501)).await;
            git_error(read.await.unwrap_err().as_ref(), Code::GIT_TIMEOUT);
            late.release();
        }
        git_command_with_change(fixture).await;
        let mut requests = fixture
            .from_controller
            .observe("request", "git.commitIndex");
        let mut replies = fixture.from_worker.hold("result", "git.commitIndex");
        let _time = FrozenTime::new();
        let mut commit = Box::pin(git.commit_index(
            CommitIndexOptions {
                project_path: fixture.project.clone(),
                message: "once".into(),
            },
            timeout(500.0),
        ));
        assert!(poll!(&mut commit).is_pending());
        let late = replies.recv().await.unwrap();
        advance(Duration::from_millis(501)).await;
        git_error(
            commit.await.unwrap_err().as_ref(),
            Code::GIT_MUTATION_OUTCOME_UNKNOWN,
        );
        late.release();
        requests.recv().await.unwrap();
        assert!(requests.try_recv().is_err());
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

async fn git_command_with_change(fixture: &Fixture) {
    fs::write(
        std::path::Path::new(&fixture.project).join("example.txt"),
        "changed\n",
    )
    .await
    .unwrap();
    git(&fixture.project, &["add", "example.txt"]).await;
}

remote_fault_test! {
async fn review_proofs_and_mutations_are_evaluated_on_the_worker_repository() {
    in_both_directions(async |fixture| {
        let target = repository(fixture).await;
        let service = fixture.client.get_git_service(None).await.unwrap();
        assert!(
            service
                .get_repo_info(target.clone(), None)
                .await
                .unwrap()
                .result
                .is_git_repository
        );
        assert_eq!(
            service
                .get_status(target.clone(), None)
                .await
                .unwrap()
                .result
                .branch,
            "main"
        );
        assert!(
            service
                .get_branches(target.clone(), None)
                .await
                .unwrap()
                .result
                .branches
                .contains(&"main".to_owned())
        );
        assert!(matches!(
            service
                .get_quick_summary(target.clone(), None)
                .await
                .unwrap()
                .result,
            garcon_contract::git::GitQuickSummaryResponse::Ready { .. }
        ));
        assert!(matches!(
            service
                .get_working_tree_fingerprint(target.clone(), None)
                .await
                .unwrap()
                .result,
            garcon_contract::git::GitWorkingTreeFingerprintResponse::Ready { .. }
        ));
        assert!(
            service
                .get_conflicts(target.clone(), None)
                .await
                .unwrap()
                .result
                .conflicts
                .is_empty()
        );
        assert_eq!(
            service
                .get_worktrees(target.clone(), None)
                .await
                .unwrap()
                .result
                .worktrees
                .len(),
            1
        );
        let project = &fixture.project;
        let refs = service
            .get_refs(
                GitRefsOptions {
                    project_path: project.clone(),
                    query: None,
                    limit: None,
                    sort: None,
                },
                None,
            )
            .await
            .unwrap();
        assert!(!refs.result.refs.is_empty());
        assert_eq!(
            service
                .get_history_commits(
                    GitHistoryCommitListOptions {
                        project_path: project.clone(),
                        reference: None,
                        limit: None,
                        offset: None,
                    },
                    None
                )
                .await
                .unwrap()
                .result
                .commits
                .len(),
            1
        );
        assert!(matches!(
            service
                .get_commit_snapshot(
                    GitCommitSnapshotOptions {
                        project_path: project.clone(),
                        commit: "HEAD".into(),
                        parent: Default::default(),
                        context: Some(3),
                        body_candidate_count: None,
                    },
                    None
                )
                .await
                .unwrap()
                .result,
            GitCommitSnapshotResponse::Ready(_)
        ));
        assert_eq!(
            service
                .get_file_history(
                    FileHistoryOptions {
                        project_path: project.clone(),
                        file: "example.txt".into(),
                        limit: None,
                    },
                    None
                )
                .await
                .unwrap()
                .result
                .commits
                .len(),
            1
        );
        assert_eq!(
            service
                .get_blame(
                    BlameOptions {
                        project_path: project.clone(),
                        file: "example.txt".into(),
                        reference: None,
                        limit: None,
                    },
                    None
                )
                .await
                .unwrap()
                .result
                .lines
                .len(),
            1
        );
        assert_eq!(
            service
                .get_graph(
                    GraphOptions {
                        project_path: project.clone(),
                        limit: None
                    },
                    None
                )
                .await
                .unwrap()
                .result
                .commits
                .len(),
            1
        );
        assert!(matches!(
            service
                .get_comparison_snapshot(
                    GitComparisonSnapshotOptions {
                        project_path: project.clone(),
                        from: GitComparisonRevisionEndpoint {
                            kind: GitComparisonRevisionKind::Revision,
                            revision: "HEAD".into(),
                        },
                        to: GitComparisonToEndpoint::WorkingTree,
                        mode: GitComparisonMode::Direct,
                        context: Some(3),
                        body_candidate_count: None,
                    },
                    None
                )
                .await
                .unwrap()
                .result,
            GitComparisonSnapshotResponse::Ready(_)
        ));
        assert_eq!(
            service
                .get_target_candidates(target.clone(), None)
                .await
                .unwrap()
                .result
                .targets
                .len(),
            1
        );
        fs::write(
            std::path::Path::new(&fixture.project).join("example.txt"),
            "changed\n",
        )
        .await
        .unwrap();
        let document = document(service.as_ref(), &fixture.project).await;
        let mut request = ExecutionGitReviewDocumentFileBodiesOptions {
            project_path: fixture.project.clone(),
            files: vec!["example.txt".into()],
            purpose: GitReviewBodyPurpose::Visible,
            document: document.clone(),
        };
        let response = service
            .get_review_document_file_bodies(request.clone(), None)
            .await
            .unwrap();
        let GitReviewDocumentFileBodiesResponse::Ready { files, .. } = response.result else {
            panic!("expected a review patch");
        };
        let body = &files["example.txt"];
        assert!(body.patch.as_deref().unwrap().contains("+changed"));
        request.document.instance_id = "old".into();
        let error = service
            .get_review_document_file_bodies(request, None)
            .await
            .unwrap_err();
        git_error(error.as_ref(), Code::GIT_STALE_DOCUMENT);
        service
            .stage_hunk(
                ExecutionStageHunkOptions {
                    hunk: StageHunkOptions {
                        project_path: fixture.project.clone(),
                        file: "example.txt".into(),
                        mode: GitStageMode::Stage,
                        hunk_index: 0,
                        context_lines: Some(3),
                    },
                    proof: GitSelectionProof {
                        document,
                        body_fingerprint: body.body_fingerprint.clone(),
                        patch_digest: body.patch_digest.clone().unwrap(),
                    },
                },
                None,
            )
            .await
            .unwrap();
        service
            .commit_index(
                CommitIndexOptions {
                    project_path: fixture.project.clone(),
                    message: "staged on executor".into(),
                },
                None,
            )
            .await
            .unwrap();
        assert!(
            service
                .get_status(target.clone(), None)
                .await
                .unwrap()
                .result
                .modified
                .is_empty()
        );
        assert_eq!(
            git(&fixture.project, &["show", "HEAD:example.txt"]).await,
            "changed\n"
        );
        service
            .create_branch(
                BranchOptions {
                    project_path: project.clone(),
                    branch: "other".into(),
                    base_ref: None,
                },
                None,
            )
            .await
            .unwrap();
        service
            .checkout(
                CheckoutOptions {
                    project_path: project.clone(),
                    reference: "main".into(),
                    ref_kind: None,
                },
                None,
            )
            .await
            .unwrap();
        let file = std::path::Path::new(project).join("example.txt");
        fs::write(&file, "stash\n").await.unwrap();
        service
            .create_stash(
                StashCreateOptions {
                    project_path: project.clone(),
                    message: Some("synthetic stash".into()),
                    include_untracked: None,
                },
                None,
            )
            .await
            .unwrap();
        let stash = service
            .get_stashes(target.clone(), None)
            .await
            .unwrap()
            .result
            .stashes
            .remove(0);
        assert_eq!(stash.reference, "stash@{0}");
        assert_eq!(stash.message, "On main: synthetic stash");
        let mut request = StashRefOptions {
            project_path: project.clone(),
            stash_ref: stash.reference,
            expected_hash: "0".repeat(40),
        };
        let error = service.drop_stash(request.clone(), None).await.unwrap_err();
        assert_eq!(git_error(error.as_ref(), Code::GIT_STALE_STASH).status, 409);
        request.expected_hash = stash.hash;
        service.pop_stash(request, None).await.unwrap();
        service
            .discard(
                FileOptions {
                    project_path: project.clone(),
                    file: "example.txt".into(),
                },
                None,
            )
            .await
            .unwrap();
        let worktree_path = std::path::Path::new(project)
            .join("linked")
            .to_str()
            .unwrap()
            .to_owned();
        service
            .create_worktree(
                CreateWorktreeOptions {
                    project_path: project.clone(),
                    base_ref: None,
                    worktree_path: worktree_path.clone(),
                    branch: Some("linked".into()),
                    new_branch: None,
                    detach: None,
                },
                None,
            )
            .await
            .unwrap();
        service
            .remove_worktree(
                RemoveWorktreeOptions {
                    project_path: project.clone(),
                    worktree_path,
                    force: None,
                },
                None,
            )
            .await
            .unwrap();
        fs::write(&file, "context change\n").await.unwrap();
        fs::write(std::path::Path::new(project).join("new.txt"), "new\n")
            .await
            .unwrap();
        service
            .stage_paths(
                StagePathsOptions {
                    project_path: project.clone(),
                    paths: vec!["example.txt".into()],
                    mode: GitStageMode::Stage,
                },
                None,
            )
            .await
            .unwrap();
        let context = service
            .collect_commit_message_context(
                CommitMessageContextOptions {
                    project_path: project.clone(),
                    files: vec!["example.txt".into()],
                },
                None,
            )
            .await
            .unwrap();
        assert!(context.result.diff.contains("context change"));
        service
            .delete_untracked(
                FileOptions {
                    project_path: project.clone(),
                    file: "new.txt".into(),
                },
                None,
            )
            .await
            .unwrap();
        assert!(
            service
                .get_remotes(target.clone(), None)
                .await
                .unwrap()
                .result
                .remotes
                .is_empty()
        );
        assert!(
            !service
                .get_remote_status(target, None)
                .await
                .unwrap()
                .result
                .has_remote
        );
    })
    .await;
}
}

remote_fault_test! {
async fn losing_a_push_reply_reports_uncertainty_and_directs_the_caller_to_the_remote() {
    in_both_directions(async |fixture| {
        repository(fixture).await;
        git(&fixture.project, &["init", "--bare", "published.git"]).await;
        git(
            &fixture.project,
            &["remote", "add", "origin", "published.git"],
        )
        .await;
        let remote = fixture.client.get_git_service(None).await.unwrap();
        let mut requests = fixture.from_controller.observe("request", "git.push");
        let mut replies = fixture.from_worker.hold("result", "git.push");
        let signal = CancellationToken::new();
        let mut pushing = Box::pin(remote.push(
            PushOptions {
                project_path: fixture.project.clone(),
                remote: Some("origin".into()),
                remote_branch: Some("main".into()),
            },
            cancelled(&signal),
        ));
        assert!(poll!(&mut pushing).is_pending());
        let held = replies.recv().await.unwrap();
        assert_eq!(requests.recv().await.unwrap().session.id, held.session.id);
        fixture.controller.dispose().await;
        signal.cancel();
        let error = pushing.await.unwrap_err();
        let error = git_error(error.as_ref(), Code::GIT_MUTATION_OUTCOME_UNKNOWN);
        assert!(
            error
                .message
                .contains("Inspect the remote before pushing again")
        );
        let head = git(&fixture.project, &["rev-parse", "HEAD"]).await;
        assert_eq!(
            git(
                &fixture.project,
                &["--git-dir=published.git", "rev-parse", "refs/heads/main"]
            )
            .await,
            head
        );
        assert!(requests.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn lost_commit_confirmation_never_replays_the_completed_commit() {
    in_both_directions(async |fixture| {
        repository(fixture).await;
        fs::write(
            std::path::Path::new(&fixture.project).join("new.txt"),
            "new\n",
        )
        .await
        .unwrap();
        git(&fixture.project, &["add", "new.txt"]).await;
        let remote = fixture.client.get_git_service(None).await.unwrap();
        let mut requests = fixture
            .from_controller
            .observe("request", "git.commitIndex");
        let mut replies = fixture.from_worker.hold("result", "git.commitIndex");
        let _time = FrozenTime::new();
        let mut committing = Box::pin(remote.commit_index(
            CommitIndexOptions {
                project_path: fixture.project.clone(),
                message: "confirmed side effect".into(),
            },
            timeout(2_000.0),
        ));
        assert!(poll!(&mut committing).is_pending());
        let held = replies.recv().await.unwrap();
        assert_eq!(requests.recv().await.unwrap().session.id, held.session.id);
        fixture.controller.dispose().await;
        advance(Duration::from_millis(2_001)).await;
        git_error(
            committing.await.unwrap_err().as_ref(),
            Code::GIT_MUTATION_OUTCOME_UNKNOWN,
        );
        assert_eq!(
            git(&fixture.project, &["log", "--format=%s"]).await,
            "confirmed side effect\ninitial\n"
        );
        assert!(requests.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn oversized_or_invalid_mutation_replies_are_unknown_but_pre_dispatch_loss_is_definite() {
    in_both_directions(async |fixture| {
        repository(fixture).await;
        let remote = fixture.client.get_git_service(None).await.unwrap();
        let mut requests = fixture
            .from_controller
            .observe("request", "git.createBranch");
        let mut replies = fixture.from_worker.hold("result", "git.createBranch");
        for (name, oversized) in [
            ("created-with-oversize-reply", true),
            ("created-with-invalid-reply", false),
        ] {
            let mut creating = Box::pin(remote.create_branch(
                BranchOptions {
                    project_path: fixture.project.clone(),
                    branch: name.into(),
                    base_ref: None,
                },
                None,
            ));
            assert!(poll!(&mut creating).is_pending());
            let reply = replies.recv().await.unwrap();
            reply.release_edited(|reply| {
                if oversized {
                    reply["value"]["message"] = json!("x".repeat(GIT_MAX_RESULT_BYTES));
                } else {
                    reply["value"]["instanceId"] = json!("synthetic-wrong-instance");
                }
            });
            git_error(
                creating.await.unwrap_err().as_ref(),
                Code::GIT_MUTATION_OUTCOME_UNKNOWN,
            );
            assert_eq!(
                requests.recv().await.unwrap().body["request"]["input"]["branch"],
                name
            );
            assert!(requests.try_recv().is_err());
            assert!(
                git(&fixture.project, &["branch", "--list", name])
                    .await
                    .contains(name)
            );
        }
        fixture.controller.dispose().await;
        let error = remote
            .create_branch(
                BranchOptions {
                    project_path: fixture.project.clone(),
                    branch: "not-created".into(),
                    base_ref: None,
                },
                timeout(100.0),
            )
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert!(
            git(&fixture.project, &["branch", "--list", "not-created"])
                .await
                .is_empty()
        );
        assert!(requests.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn invalid_git_and_gh_requests_fail_before_acquiring_a_remote_session() {
    in_both_directions(async |fixture| {
        let git = fixture.client.get_git_service(None).await.unwrap();
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        fixture.client.dispose().await.unwrap();
        let error = git
            .stage_paths(
                StagePathsOptions {
                    project_path: fixture.project.clone(),
                    paths: vec!["x".repeat(300_000)],
                    mode: GitStageMode::Stage,
                },
                None,
            )
            .await
            .unwrap_err();
        git_error(error.as_ref(), Code::GIT_INVALID_INPUT);
        let options: GetPullRequestRequest = serde_json::from_value(json!({
            "projectPath": fixture.project, "number": 0,
            "repository": {"host":"github.com","nameWithOwner":"synthetic/example"},
        }))
        .unwrap();
        let error = gh.get_pull_request(options, None).await.unwrap_err();
        git_error(error.as_ref(), Code::GIT_INVALID_INPUT);
    })
    .await;
}
}

remote_fault_test! {
async fn git_rejects_oversized_escaped_or_foreign_query_results_without_retiring_the_lane() {
    in_both_directions(async |fixture| {
        let target = repository(fixture).await;
        let service = fixture.client.get_git_service(None).await.unwrap();
        let mut replies = fixture.from_worker.hold("result", "git.getStatus");
        let mut requests = fixture.from_controller.observe("request", "git.getStatus");
        let bulk = fixture.controller.bulk().unwrap();
        for (fault, expected) in [
            ("size", Code::GIT_RESULT_TOO_LARGE),
            ("escaping", Code::GIT_RESULT_TOO_LARGE),
            ("scope", Code::GIT_INVALID_RESULT),
        ] {
            let mut reading = Box::pin(service.get_status(target.clone(), None));
            assert!(poll!(&mut reading).is_pending());
            let reply = replies.recv().await.unwrap();
            assert_eq!(reply.session.id, bulk.id);
            reply.release_edited(|frame| match fault {
                "size" => frame["value"]["untracked"] = json!(["x".repeat(GIT_MAX_RESULT_BYTES)]),
                "escaping" => {
                    frame["value"]["untracked"] =
                        json!(["\u{001f}".repeat(GIT_MAX_RESULT_BYTES.div_ceil(6))])
                }
                _ => frame["value"]["executorId"] = json!("different-executor"),
            });
            git_error(reading.await.unwrap_err().as_ref(), expected);
            assert_eq!(requests.recv().await.unwrap().session.id, bulk.id);
            assert!(requests.try_recv().is_err());
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        }
        drop(replies);
        assert_eq!(
            service
                .get_status(target, None)
                .await
                .unwrap()
                .result
                .branch,
            "main"
        );
        assert_eq!(fixture.controller.bulk().unwrap().id, bulk.id);
    })
    .await;
}
}

remote_fault_test! {
async fn github_rejects_missing_or_mismatched_payload_scope_inside_a_valid_rpc_envelope() {
    in_both_directions(async |fixture| {
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        let bulk = fixture.controller.bulk().unwrap();
        let mut replies = fixture.from_worker.hold("result", "gh.getStatus");
        for field in ["executorId", "instanceId"] {
            for missing in [false, true] {
                let mut status = Box::pin(gh.get_status(None));
                assert!(poll!(&mut status).is_pending());
                let reply = replies.recv().await.unwrap();
                assert_eq!(reply.session.id, bulk.id);
                reply.release_edited(|frame| {
                    let payload = frame["value"].as_object_mut().unwrap();
                    if missing {
                        assert!(payload.shift_remove(field).is_some());
                    } else {
                        assert!(payload.insert(field.into(), json!("wrong")).is_some());
                    }
                });
                git_error(status.await.unwrap_err().as_ref(), Code::GIT_INVALID_RESULT);
            }
        }
        drop(replies);
        assert_eq!(gh.get_status(None).await.unwrap().scope.executor_id, fixture.client.id());
        assert_eq!(fixture.controller.bulk().unwrap().id, bulk.id);
    }).await;
}
}

remote_fault_test! {
async fn git_and_gh_dispatch_deadlines_reach_rpc_and_bound_acquiring_a_replacement() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let observed = calls.clone();
    let bind = Rc::new(move |rpc: Rc<ExecutorRpc>| {
        let observed = observed.clone();
        rpc.set_test_before_call(Rc::new(move |method, options| {
            if matches!(
                method,
                "git.getQuickSummary" | "git.getBranches" | "gh.getStatus"
            ) {
                observed.borrow_mut().push((
                    method.to_owned(),
                    options.dispatch_deadline,
                    options.timeout,
                ));
            }
        }));
    });
    in_both_directions_with_reverse_requests(bind, async |fixture| {
        let target = repository(fixture).await;
        let git = fixture.client.get_git_service(None).await.unwrap();
        let gh = fixture.client.get_gh_service(None).await.unwrap();
        calls.borrow_mut().clear();
        {
            let _time = FrozenTime::new();
            let expected_deadline = Instant::now() + Duration::from_secs(1);
            let options = Some(ExecutorCallOptions {
                timeout_ms: Some(2_000.0),
                dispatch_deadline: Some(performance_now_ms() + 1_000.0),
                ..Default::default()
            });
            git.get_quick_summary(target.clone(), options.clone())
                .await
                .unwrap();
            git.get_branches(target.clone(), options.clone())
                .await
                .unwrap();
            gh.get_status(options).await.unwrap();
            let sent = calls.borrow();
            assert_eq!(sent.len(), 3);
            for ((method, deadline, budget), expected) in
                sent.iter()
                    .zip(["git.getQuickSummary", "git.getBranches", "gh.getStatus"])
            {
                assert_eq!(method, expected);
                assert_eq!(*deadline, Some(expected_deadline));
                assert!(matches!(budget, RpcTimeout::Milliseconds(2_000)));
            }
        }
        let (old, description) = fixture.hold_primary_replacement().await;
        {
            let _time = FrozenTime::new();
            let options = Some(ExecutorCallOptions {
                timeout_ms: Some(2_000.0),
                dispatch_deadline: Some(performance_now_ms() + 50.0),
                ..Default::default()
            });
            let mut pending = Box::pin(async {
                tokio::join!(
                    git.get_quick_summary(target.clone(), options.clone()),
                    git.get_branches(target.clone(), options.clone()),
                    gh.get_status(options)
                )
            });
            assert!(poll!(&mut pending).is_pending());
            advance(Duration::from_millis(51)).await;
            let (summary, branches, gh) = pending.await;
            for error in [summary.unwrap_err(), branches.unwrap_err(), gh.unwrap_err()] {
                definite(error.as_ref(), "The executor did not reconnect in time.");
            }
            let signal = CancellationToken::new();
            let mut call = Box::pin(git.get_branches(target, cancelled(&signal)));
            assert!(poll!(&mut call).is_pending());
            signal.cancel();
            definite(
                call.await.unwrap_err().as_ref(),
                "The request was cancelled while the executor reconnected.",
            );
            assert_eq!(calls.borrow().len(), 3);
        }
        description.release();
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert_eq!(calls.borrow().len(), 3);
    })
    .await;
}
}
