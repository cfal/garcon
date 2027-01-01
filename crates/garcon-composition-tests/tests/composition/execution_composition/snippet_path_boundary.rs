use std::rc::Rc;

use garcon_contract::{preambles::PreambleErrorCode, project_resolution::ProjectResolution};
use garcon_interface::execution_runtime::{
    ExecutionProjectInspectRequest, ExecutionProjectService,
};
use garcon_js::clock::ManualClock;
use garcon_runtime::projects::project_service::ProjectService;
use garcon_stores::preambles::{
    errors::PreambleDomainError,
    project_path_service::{ProjectInspectOptions, ProjectInspector},
    service::PreambleService,
    store::PreambleStore,
};

struct Inspector(ProjectService);

#[async_trait::async_trait(?Send)]
impl ProjectInspector for Inspector {
    async fn inspect(
        &self,
        project_path: String,
        executor: garcon_js::OptionalNullable<String>,
        _: Option<ProjectInspectOptions>,
    ) -> Result<ProjectResolution, Box<dyn std::error::Error>> {
        assert!(executor.as_option().is_none());
        Ok(self
            .0
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path,
                    include_git_repository: None,
                },
                None,
            )
            .await?
            .resolution)
    }
}

use serde_json::json;
use tokio::task::LocalSet;

#[tokio::test]
async fn maps_real_path_boundary_failures_to_prompt_path_errors() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let projects = root.path().join("projects");
        std::fs::create_dir(&projects).unwrap();
        std::os::unix::fs::symlink("loop", projects.join("loop")).unwrap();
        let service = Rc::new(PreambleService {
            store: PreambleStore::open(root.path()).await.unwrap(),
            inspect_project: Rc::new(Inspector(ProjectService::new(projects.to_str().unwrap(),Rc::new(|_| Ok(()))).unwrap())),
            retain: Rc::new(|_, _| Ok(garcon_base::reference_retention::ReferenceLease::new(|| {}))),
            clock: Rc::new(ManualClock::new(0)), new_id: Rc::new(|| "11111111-1111-4111-8111-111111111111".into()),
            on_invalidated: Rc::new(|_| {}),
        });
        service.create(0,&json!({"title":"Path","snippetShortName":"path","content":"{{project_path}}","enabled":false,"scope":{"type":"global"}})).await.unwrap();
        for (path, code, status) in [
            (projects.join("loop"), PreambleErrorCode::PROJECT_PATH_NOT_FOUND, 404),
            (projects.join("missing"), PreambleErrorCode::PROJECT_PATH_NOT_FOUND, 404),
            (root.path().to_owned(), PreambleErrorCode::PROJECT_PATH_OUTSIDE_BASE, 403),
        ] {
            let error = service.expand(json!({"id":"path","arguments":{"type":"default"},
                "context":{"type":"new-chat","chatId":"1787471053739200","projectPath":path.to_str().unwrap()},
            }), None, |_| None).await.unwrap_err();
            let error: Box<dyn std::error::Error> = error.into();
            let error = error.downcast_ref::<PreambleDomainError>().unwrap();
            assert_eq!((error.code, error.status), (code, status), "{path:?}");
        }
    }).await;
}
