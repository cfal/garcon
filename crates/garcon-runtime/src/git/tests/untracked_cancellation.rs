use std::time::Duration;

use garcon_contract::{
    git::{
        GitReviewBodyPurpose, GitReviewMode, GitWorkbenchSnapshotOptions,
        GitWorkbenchSnapshotResponse, ProjectOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitReviewDocumentFileBodiesOptions, GitExecutorScope, GitReviewDocumentRef,
    },
};
use garcon_interface::{git::ExecutionGitService, resources::ExecutorCallOptions};
use garcon_js::OptionalNullable;
use tokio::{
    fs,
    io::AsyncReadExt,
    net::UnixListener,
    sync::oneshot,
    task::{LocalSet, spawn_blocking},
    time::{advance, pause, resume, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::git::{
    git_fixture::GitFixture,
    runtime::{GitRuntime, GitRuntimeOptions},
};

async fn interrupted_filter(by_deadline: bool) {
    if by_deadline {
        resume();
    }
    let repo = GitFixture::with_commit().await;
    let root = tempfile::tempdir().unwrap();
    let socket_path = root.path().join("filter.sock");
    let listener = UnixListener::bind(&socket_path).unwrap();
    let filter = root.path().join("filter.js");
    fs::write(
        &filter,
        format!(
            r#"
import {{ createConnection }} from 'node:net';
process.on('SIGTERM', () => {{}});
const socket = createConnection({}, () => socket.write('ready'));
socket.on('end', () => process.exit(0));
setInterval(() => {{}}, 1000);
"#,
            serde_json::to_string(&socket_path).unwrap()
        ),
    )
    .await
    .unwrap();
    fs::write(
        repo.path().join(".gitattributes"),
        "new.txt filter=blocked\n",
    )
    .await
    .unwrap();
    fs::write(repo.path().join("new.txt"), "new content\n")
        .await
        .unwrap();
    repo.run(&[
        "config",
        "filter.blocked.clean",
        &format!("bun '{}'", filter.display()),
    ])
    .await;
    let project_path = repo.path().to_str().unwrap().to_owned();
    let git = GitRuntime::new(GitRuntimeOptions {
        protected_roots: Default::default(),
        scope: GitExecutorScope {
            executor_id: "local".into(),
            instance_id: "filter-fixture".into(),
        },
        project_base_path: project_path.clone(),
        child_environment: None,
        review_registry: None,
        assert_available: None,
    });
    let snapshot = git
        .get_workbench_snapshot(
            GitWorkbenchSnapshotOptions {
                project_path: project_path.clone(),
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
        panic!("expected a ready repository");
    };
    let dot_git = repo.path().join(".git");
    let before = fs::read(dot_git.join("index")).await.unwrap();
    let signal = CancellationToken::new();
    let pending = git.get_review_document_file_bodies(
        ExecutionGitReviewDocumentFileBodiesOptions {
            project_path: project_path.clone(),
            files: vec!["new.txt".into()],
            purpose: GitReviewBodyPurpose::Visible,
            document: GitReviewDocumentRef {
                executor_id: snapshot.scope.executor_id,
                instance_id: snapshot.scope.instance_id,
                document_id: ready.review_summary.document_id,
            },
        },
        Some(ExecutorCallOptions {
            signal: Some(signal.clone()),
            timeout_ms: Some(10_000.0),
            ..Default::default()
        }),
    );
    tokio::pin!(pending);
    let mut socket = timeout(Duration::from_secs(10), async {
        tokio::select! {
            peer = listener.accept() => peer.unwrap().0,
            result = &mut pending => panic!("read ended before the filter started: {result:?}"),
        }
    })
    .await
    .unwrap();
    let mut ready = [0; 5];
    timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready");
    let mut closed = [0; 1];
    let (result, stopped) = if by_deadline {
        let (stop, release) = std::sync::mpsc::channel::<()>();
        let (expired, watchdog) = oneshot::channel();
        let guard = spawn_blocking(move || {
            let _ = release.recv_timeout(Duration::from_secs(15));
            let _ = expired.send(());
        });
        pause();
        advance(Duration::from_secs(11)).await;
        advance(Duration::from_secs(1)).await;
        resume();
        tokio::select! {
            result = async {
                let result = (&mut pending).await;
                let stopped = socket.read(&mut closed).await;
                (result, stopped)
            } => {
                drop(stop);
                guard.await.unwrap();
                result
            }
            _ = watchdog => panic!("Git did not settle after its simulated deadline"),
        }
    } else {
        signal.cancel();
        timeout(Duration::from_secs(2), async {
            tokio::join!(pending, socket.read(&mut closed))
        })
        .await
        .unwrap()
    };
    let error = result.unwrap_err();
    assert_eq!(
        error.downcast_ref::<GitServiceError>().unwrap().code,
        GitServiceErrorCode::GIT_TIMEOUT
    );
    assert_eq!(stopped.unwrap(), 0);
    assert_eq!(fs::read(dot_git.join("index")).await.unwrap(), before);
    let mut files = fs::read_dir(dot_git).await.unwrap();
    while let Some(file) = files.next_entry().await.unwrap() {
        assert!(
            !file
                .file_name()
                .to_string_lossy()
                .starts_with(".garcon-index-")
        );
    }
    assert!(
        git.get_repo_info(ProjectOptions { project_path }, None)
            .await
            .unwrap()
            .result
            .is_git_repository
    );
    git.dispose();
}

#[tokio::test]
async fn untracked_filter_abort_terminates_descendants_before_scratch_cleanup() {
    LocalSet::new().run_until(interrupted_filter(false)).await;
}

#[tokio::test(start_paused = true)]
async fn untracked_filter_deadline_terminates_descendants_before_scratch_cleanup() {
    LocalSet::new().run_until(interrupted_filter(true)).await;
}
