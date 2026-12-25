use std::cell::RefCell;

use super::*;

const ROUTE: &str = "/api/v1/app/settings/project-path";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

struct SnapshotHost(Rc<SettingsStore>);

#[async_trait(?Send)]
impl RemoteSettingsSource for SnapshotHost {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        Ok(workspace_patch::saved_settings_snapshot(&self.0))
    }
}

#[async_trait(?Send)]
impl AppSettingsHost for SnapshotHost {
    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        panic!("a project path removal does not resolve a generation projection")
    }

    async fn assert_generation_selections_supported(
        &self,
        _: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        panic!("a project path removal does not change a generation selection")
    }

    async fn set_search_enabled(&self, _: bool) -> Result<(), SearchSettingsError> {
        panic!("a project path removal does not change transcript search")
    }
}

async fn save_paths(store: &SettingsStore, paths: Value) {
    store
        .set_path_settings(paths.as_object().unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn rejects_an_invalid_identity_before_changing_settings() {
    let fixture = Fixture::new().await;
    let routes = create_app_settings_routes(fixture.store.clone(), Rc::new(Host::default()));
    for request in [
        Value::Null,
        json!([]),
        json!({}),
        json!({"projectPath":"/project"}),
        json!({"executorId":null,"projectPath":"/project"}),
        json!({"executorId":"invalid","projectPath":"/project"}),
        json!({"executorId":"local","projectPath":""}),
        json!({"executorId":"local","projectPath":"/project","pinnedPaths":[]}),
    ] {
        let (status, body) = call(&routes, Method::DELETE, ROUTE, request.to_string().into()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{request}: {body}");
        assert_eq!(body["success"], false, "{request}");
        assert_eq!(
            body["errorCode"], "INVALID_PROJECT_PATH_REMOVAL",
            "{request}"
        );
    }
    assert!(!fixture.root.path().join("project-settings.json").exists());
}

#[tokio::test]
async fn removal_keeps_changes_made_after_a_stale_client_snapshot() {
    for executor in ["local", REMOTE] {
        let fixture = Fixture::new().await;
        let store = &fixture.store;
        let owner = |pins: Value| match executor {
            "local" => json!({"pinnedProjectPaths":pins}),
            _ => json!({"byExecutor":{(executor):{"pinnedPaths":pins}}}),
        };
        save_paths(store, owner(json!(["D:\\projects\\atlas", "/keep"]))).await;
        for path in ["D:/projects/atlas", "/new/recent"] {
            store
                .record_chat_startup(&json!({
                    "executorId":executor,"agentId":"test","model":"synthetic","projectPath":path,
                }))
                .await;
        }
        save_paths(
            store,
            owner(json!(["D:\\projects\\atlas", "/keep", "/new/pin"])),
        )
        .await;
        let events = Rc::new(RefCell::new(Vec::new()));
        let _subscription = store.on_change({
            let events = events.clone();
            Rc::new(move |change| {
                events.borrow_mut().push(change.clone());
                Ok(())
            })
        });
        let routes =
            create_app_settings_routes(store.clone(), Rc::new(SnapshotHost(store.clone())));
        let request = json!({"executorId":executor,"projectPath":"D:/projects/atlas"});
        let (status, body) = call(&routes, Method::DELETE, ROUTE, request.to_string().into()).await;
        assert_eq!(status, StatusCode::OK, "{executor}: {body}");
        assert_eq!(body["success"], true);
        let paths = &body["settings"]["paths"];
        let (pinned, recent) = match executor {
            "local" => (&paths["pinnedProjectPaths"], &paths["recentProjectPaths"]),
            _ => {
                let owner = &paths["byExecutor"][executor];
                (&owner["pinnedPaths"], &owner["recentPaths"])
            }
        };
        assert_eq!(pinned, &json!(["/keep", "/new/pin"]), "{executor}");
        assert_eq!(recent, &json!(["/new/recent"]), "{executor}");
        assert_eq!(events.borrow().len(), 1, "{executor}");

        let version = store.snapshot().remote_settings_version;
        assert_eq!(body["settings"]["version"], version);
        let (status, repeated) =
            call(&routes, Method::DELETE, ROUTE, request.to_string().into()).await;
        assert_eq!(status, StatusCode::OK, "{executor}");
        assert_eq!(repeated["settings"]["version"], version, "{executor}");
        assert_eq!(events.borrow().len(), 1, "{executor}");
    }
}

#[tokio::test]
async fn reports_a_failed_save_instead_of_success() {
    let fixture = Fixture::new().await;
    save_paths(&fixture.store, json!({"pinnedProjectPaths":["/project"]})).await;
    let file = fixture.root.path().join("project-settings.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let routes = create_app_settings_routes(fixture.store.clone(), Rc::new(Host::default()));
    let (status, body) = call(
        &routes,
        Method::DELETE,
        ROUTE,
        json!({"executorId":"local","projectPath":"/project"})
            .to_string()
            .into(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["success"], false);
    assert_eq!(
        fixture.store.snapshot().paths["pinnedProjectPaths"],
        json!(["/project"])
    );
}
