//! Native counterpart to integration-tests/tests/server/executor-git-prefetch-cancellation.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{cell::Cell, rc::Rc};

use futures::{
    poll,
    stream::{FuturesUnordered, StreamExt},
};
use garcon_contract::{
    git::{
        GitReviewBodyPurpose, GitReviewDocumentFileBodiesResponse, GitReviewMode,
        GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse, ProjectOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{ExecutionGitReviewDocumentFileBodiesOptions, GitReviewDocumentRef},
};
use garcon_js::optional_nullable::OptionalNullable;
use garcon_runtime::git::review_document_service::testing::{PrefetchPhase, observe_prefetch};
use remote_faults::{cancelled, in_both_directions};
use tokio::{
    fs,
    process::Command,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

async fn git(project: &str, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(project)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

remote_fault_test! {
async fn cancelled_remote_prefetches_release_read_admission_while_the_first_load_remains_active() {
    in_both_directions(async |fixture| {
        git(&fixture.project, &["init", "-b", "main"]).await;
        let path = std::path::Path::new(&fixture.project).join("example.txt");
        fs::write(&path, "initial\n").await.unwrap();
        git(&fixture.project, &["add", "example.txt"]).await;
        git(
            &fixture.project,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "initial",
            ],
        )
        .await;
        fs::write(&path, "changed\n").await.unwrap();

        let git = fixture.client.get_git_service(None).await.unwrap();
        let target = ProjectOptions {
            project_path: fixture.project.clone(),
        };
        let snapshot = git
            .get_workbench_snapshot(
                GitWorkbenchSnapshotOptions {
                    project_path: fixture.project.clone(),
                    mode: GitReviewMode::Working,
                    context: 3,
                    selected_file: OptionalNullable::ABSENT,
                    body_candidate_count: None,
                },
                None,
            )
            .await
            .unwrap();
        let GitWorkbenchSnapshotResponse::Ready(ready) = snapshot.result else {
            panic!("expected a live Git worktree");
        };
        let request = ExecutionGitReviewDocumentFileBodiesOptions {
            project_path: fixture.project.clone(),
            files: vec!["example.txt".into()],
            purpose: GitReviewBodyPurpose::Prefetch,
            document: GitReviewDocumentRef {
                executor_id: snapshot.scope.executor_id,
                instance_id: snapshot.scope.instance_id,
                document_id: ready.review_summary.document_id,
            },
        };
        let (release, wait) = oneshot::channel();
        let wait = Cell::new(Some(wait));
        let loads = Rc::new(Cell::new(0usize));
        let (reached, mut phases) = mpsc::unbounded_channel();
        let _hook = observe_prefetch(Rc::new({
            let loads = loads.clone();
            move |phase| {
                let loading = phase == PrefetchPhase::Loading;
                if loading {
                    loads.set(loads.get() + 1);
                }
                reached.send(phase).unwrap();
                let wait = loading.then(|| wait.take()).flatten();
                Box::pin(async move {
                    if let Some(wait) = wait {
                        wait.await.unwrap();
                    }
                })
            }
        }));
        let mut first = Box::pin(git.get_review_document_file_bodies(request.clone(), None));
        assert!(poll!(&mut first).is_pending());
        assert_eq!(phases.recv().await.unwrap(), PrefetchPhase::Queued);
        assert_eq!(phases.recv().await.unwrap(), PrefetchPhase::Loading);
        let signals: Vec<_> = (0..7).map(|_| CancellationToken::new()).collect();
        let mut pending: FuturesUnordered<_> = signals
            .iter()
            .map(|signal| git.get_review_document_file_bodies(request.clone(), cancelled(signal)))
            .collect();
        assert!(poll!(pending.next()).is_pending());
        for _ in 0..7 {
            assert_eq!(phases.recv().await.unwrap(), PrefetchPhase::Queued);
        }
        let busy = git.get_status(target.clone(), None).await.unwrap_err();
        assert_eq!(
            busy.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_SERVICE_BUSY
        );
        for signal in &signals {
            signal.cancel();
        }
        while let Some(result) = pending.next().await {
            let error = result.unwrap_err();
            assert_eq!(
                error.downcast_ref::<GitServiceError>().unwrap().code,
                GitServiceErrorCode::GIT_TIMEOUT
            );
        }
        for _ in 0..7 {
            assert_eq!(phases.recv().await.unwrap(), PrefetchPhase::Settled);
        }
        assert_eq!(
            git.get_status(target, None).await.unwrap().result.branch,
            "main"
        );
        assert_eq!(loads.get(), 1);
        assert!(
            poll!(&mut first).is_pending(),
            "active prefetch released prematurely"
        );
        release.send(()).unwrap();
        assert!(matches!(
            first.await.unwrap().result,
            GitReviewDocumentFileBodiesResponse::Ready { .. }
        ));
        assert_eq!(phases.recv().await.unwrap(), PrefetchPhase::Settled);
    })
    .await;
}
}
