use std::rc::Rc;

use garcon_contract::snippets::SnippetErrorCode;
use garcon_interface::execution_runtime::{
    ExecutionProjectInspectRequest, ExecutionProjectService,
};
use garcon_js::clock::ManualClock;
use garcon_runtime::projects::project_service::ProjectService;
use garcon_stores::{
    preambles::store::PreambleStore,
    snippets::{
        errors::SnippetDomainError, service::SnippetService,
        short_name_coordinator::SnippetShortNameCoordinator, store::SnippetStore,
    },
};
use serde_json::json;
use tokio::task::LocalSet;

#[tokio::test]
async fn maps_real_path_boundary_failures_to_snippet_path_errors() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let projects = root.path().join("projects");
        std::fs::create_dir(&projects).unwrap();
        std::os::unix::fs::symlink("loop", projects.join("loop")).unwrap();
        let store = SnippetStore::open(root.path().to_str().unwrap()).await.unwrap();
        let preambles = PreambleStore::open(root.path().to_str().unwrap()).await.unwrap();
        let snippets = Rc::new(SnippetService {
            short_names: Rc::new(SnippetShortNameCoordinator::new(store.clone(), preambles.clone())),
            store, preambles,
            get_chat: Rc::new(|_| panic!("prospective expansion does not use the registry")),
            inspect_project: Rc::new({
                let service = Rc::new(ProjectService::new(projects.to_str().unwrap(), Rc::new(|_| Ok(()))).unwrap());
                move |path, executor| {
                    assert!(executor.is_none());
                    let service = service.clone();
                    Box::pin(async move {
                        Ok(service.inspect(ExecutionProjectInspectRequest {
                            project_path: path, include_git_repository: None,
                        }, None).await?.resolution)
                    })
                }
            }),
            clock: Rc::new(ManualClock::new(0)), new_id: Rc::new(|| "path-snippet".into()),
            on_invalidated: Rc::new(|_| {}),
        });
        snippets.create(0, &json!({"shortName":"path","template":"{{project_path}}","defaultArguments":""})).await.unwrap();
        for (path, code, status) in [
            (projects.join("loop"), SnippetErrorCode::PROJECT_PATH_NOT_FOUND, 404),
            (projects.join("missing"), SnippetErrorCode::PROJECT_PATH_NOT_FOUND, 404),
            (root.path().to_owned(), SnippetErrorCode::PROJECT_PATH_OUTSIDE_BASE, 403),
        ] {
            let error = snippets.expand(&json!({"shortName":"path","arguments":{"type":"default"},
                "context":{"type":"new-chat","chatId":"1787471053739200","projectPath":path.to_str().unwrap()},
            })).await.unwrap_err();
            let error: Box<dyn std::error::Error> = error.into();
            let error = error.downcast_ref::<SnippetDomainError>().unwrap();
            assert_eq!((error.code, error.status), (code, status), "{path:?}");
        }
    }).await;
}
