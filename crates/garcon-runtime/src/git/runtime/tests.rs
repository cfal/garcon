use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    git::{GitReviewMode, GitWorkbenchSnapshotOptions, ProjectOptions},
};
use garcon_interface::git::ExecutionGitService;
use tokio::task::LocalSet;

use super::*;
use crate::git::git_fixture::GitFixture;

#[tokio::test]
async fn a_missing_project_cannot_become_an_unchecked_repository_during_s() {
    LocalSet::new()
        .run_until(async {
            let fixture = GitFixture::with_commit().await;
            let base = fixture.path().canonicalize().unwrap().join("base");
            fs::create_dir(&base).await.unwrap();
            let appearing = base.join("appearing");
            let project_path = appearing.to_str().unwrap().to_owned();

            for method in [
                GitMethod::GetQuickSummary,
                GitMethod::GetWorkingTreeFingerprint,
                GitMethod::GetWorkbenchSnapshot,
            ] {
                let observations = Rc::new(Cell::new(0));
                let runtime = GitRuntime::with_observers(
                    Default::default(),
                    GitRuntimeOptions {
                        protected_roots: Default::default(),
                        scope: GitExecutorScope {
                            executor_id: LOCAL_EXECUTOR_ID.into(),
                            instance_id: "synthetic-appearing-project".into(),
                        },
                        project_base_path: base.to_str().unwrap().into(),
                        child_environment: None,
                        review_registry: None,
                        assert_available: None,
                    },
                    GitRuntimeObservers {
                        project_metadata: Some(Box::new({
                            let observations = observations.clone();
                            let appearing = appearing.clone();
                            move |path, metadata| {
                                assert_eq!(std::path::Path::new(path), appearing);
                                assert_eq!(observations.replace(observations.get() + 1), 0);
                                assert_eq!(
                                    metadata.as_ref().unwrap_err().kind(),
                                    ErrorKind::NotFound
                                );
                                std::fs::create_dir(&appearing).unwrap();
                            }
                        })),
                        ..Default::default()
                    },
                );
                let request = ProjectOptions {
                    project_path: project_path.clone(),
                };
                let result = match method {
                    GitMethod::GetQuickSummary => {
                        wire_value(&runtime.get_quick_summary(request, None).await.unwrap())
                    }
                    GitMethod::GetWorkingTreeFingerprint => wire_value(
                        &runtime
                            .get_working_tree_fingerprint(request, None)
                            .await
                            .unwrap(),
                    ),
                    GitMethod::GetWorkbenchSnapshot => wire_value(
                        &runtime
                            .get_workbench_snapshot(
                                GitWorkbenchSnapshotOptions {
                                    project_path: request.project_path,
                                    mode: GitReviewMode::Working,
                                    context: 2,
                                    selected_file: Default::default(),
                                    body_candidate_count: None,
                                },
                                None,
                            )
                            .await
                            .unwrap(),
                    ),
                    _ => unreachable!(),
                }
                .unwrap();
                assert_eq!(result["status"], "not-git-repository", "{method:?}");
                assert_eq!(result["executorId"], LOCAL_EXECUTOR_ID, "{method:?}");
                assert_eq!(observations.get(), 1, "{method:?}");
                assert!(appearing.is_dir());
                fs::remove_dir(&appearing).await.unwrap();
                runtime.dispose();
            }
        })
        .await;
}
