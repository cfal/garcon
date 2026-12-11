use crate::{remote_fault_test, support::remote_faults};

use std::time::Duration;

use futures::{
    poll,
    stream::{FuturesUnordered, StreamExt},
};
use garcon_base::panic_containment::test_fault::{self, Tally};
use garcon_contract::{
    git::{
        GitReviewBodyPurpose, GitReviewDocumentFileBodiesResponse, GitReviewMode,
        GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse, ProjectOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{ExecutionGitReviewDocumentFileBodiesOptions, GitReviewDocumentRef},
};
use garcon_js::optional_nullable::OptionalNullable;
use garcon_runtime::fault_points::{PREFETCH_LOADING, PREFETCH_QUEUED, PREFETCH_SETTLED};
use remote_faults::{cancelled, in_both_directions};
use tokio::{fs, process::Command, time::timeout};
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

async fn reaches(points: &Tally, count: usize) {
    timeout(Duration::from_secs(10), async {
        while points.count() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} of {count} prefetch points reached", points.count()));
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
        let document = ready.review_summary.document_id.clone();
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
        let queued = test_fault::count(PREFETCH_QUEUED, &document);
        let settled = test_fault::count(PREFETCH_SETTLED, &document);
        let mut loading = test_fault::hold(PREFETCH_LOADING, &document);
        let mut first = Box::pin(git.get_review_document_file_bodies(request.clone(), None));
        assert!(poll!(&mut first).is_pending());
        timeout(Duration::from_secs(10), loading.entered()).await.unwrap();
        assert_eq!(queued.count(), 1);
        let later_loads = test_fault::count(PREFETCH_LOADING, &document);
        let signals: Vec<_> = (0..7).map(|_| CancellationToken::new()).collect();
        let mut pending: FuturesUnordered<_> = signals
            .iter()
            .map(|signal| git.get_review_document_file_bodies(request.clone(), cancelled(signal)))
            .collect();
        assert!(poll!(pending.next()).is_pending());
        reaches(&queued, 8).await;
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
        reaches(&settled, 7).await;
        assert_eq!(
            git.get_status(target, None).await.unwrap().result.branch,
            "main"
        );
        assert_eq!(later_loads.count(), 0);
        assert!(
            poll!(&mut first).is_pending(),
            "active prefetch released prematurely"
        );
        loading.release();
        assert!(matches!(
            first.await.unwrap().result,
            GitReviewDocumentFileBodiesResponse::Ready { .. }
        ));
        reaches(&settled, 8).await;
    })
    .await;
}
}
