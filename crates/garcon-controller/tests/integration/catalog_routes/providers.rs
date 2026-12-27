use std::cell::{Cell, RefCell};

use garcon_base::subscription::Subscription;
use garcon_contract::api_providers::{ApiProtocol, ApiProviderModelDiscoveryResponse};
use garcon_interface::{
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};

use super::*;

const PROVIDERS: &str = "/api/v1/api-providers";
const MODELS: &str = "/api/v1/models";

#[derive(Default)]
struct Local {
    probes: RefCell<Vec<ApiProviderDiscoveryRequest>>,
    readiness_reads: Cell<usize>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for Local {
    fn id(&self) -> &str {
        "local"
    }
    fn availability(&self) -> ExecutorAvailability {
        self.readiness_reads.set(self.readiness_reads.get() + 1);
        ExecutorAvailability::Ready
    }
    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Ok(ExecutorInfo {
            executor_id: self.id().into(),
            instance_id: "synthetic-instance".into(),
            project_base_path: "/synthetic".into(),
            integration_ids: vec![],
            services: ExecutorServices {
                files: false,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                browser: false,
                script_evaluation: false,
            },
        })
    }
    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        Err("No fixture agent".into())
    }
    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Err("No fixture service".into())
    }
    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        let models = (request.target.protocol == ApiProtocol::OpenAiCompatible).then(|| {
            vec![
                garcon_js::json::from_str(
                    r#"{"value":"synthetic-model","label":"Synthetic model"}"#,
                )
                .unwrap(),
            ]
        });
        self.probes.borrow_mut().push(request);
        Ok(ApiProviderModelDiscoveryResponse {
            success: true,
            models,
            error: None,
        })
    }
    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Err("No fixture service".into())
    }
    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        Err("No fixture service".into())
    }
    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        Err("No fixture service".into())
    }
    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        Err("No fixture service".into())
    }
    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }
    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }
    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

fn provider(label: &str) -> Value {
    json!({
        "templateId": "custom", "label": label,
        "endpoint": {"protocol": "openai-compatible", "baseUrl": "https://example.test/v1", "defaultModel": "synthetic-model", "models": []},
    })
}

async fn live(check: impl AsyncFnOnce(&Path, SocketAddr, &Local)) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let local = Rc::new(Local::default());
            let controller = start_controller(root.path(), local.clone()).await;
            timeout(
                Duration::from_secs(10),
                check(root.path(), client_addr(&controller), &local),
            )
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn catalog(address: SocketAddr) -> (String, Value) {
    let (status, headers, body) =
        request_with_headers(address, "GET", MODELS, Value::Null, "").await;
    assert_eq!(status, 200, "{body}");
    let etag = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
        .unwrap()
        .1
        .trim()
        .to_owned();
    (etag, body["catalog"]["apiProviders"].clone())
}

async fn create(address: SocketAddr) -> String {
    let (status, body) = request(address, "POST", PROVIDERS, provider("Before")).await;
    assert_eq!(status, 201, "{body}");
    body["id"].as_str().unwrap().to_owned()
}

async fn profile_changes(
    root: &Path,
    address: SocketAddr,
    method: &str,
    path: &str,
    input: Value,
    expected_label: Option<&str>,
) {
    let (before, _) = catalog(address).await;
    let mut socket = subscription(address).await;
    let (status, body) = request(address, method, path, input).await;
    assert_eq!(status, if method == "POST" { 201 } else { 200 }, "{body}");
    assert!(matches!(
        next_event(&mut socket, &[EventKey::ApiProvidersInvalidated]).await,
        ServerWsMessage::ApiProvidersInvalidated(_)
    ));
    let (after, profiles) = catalog(address).await;
    assert_ne!(before, after);
    let disk = read_json(&root.join("config/api-providers.json")).await;
    if let Some(label) = expected_label {
        assert_eq!(profiles[0]["label"], label);
        assert_eq!(disk["apiProviders"][0]["label"], label);
    } else {
        assert_eq!(profiles, json!([]));
        assert_eq!(disk["apiProviders"], json!([]));
    }
}

#[tokio::test]
async fn clears_the_model_catalog_response_cache_after_creating_a_provider() {
    live(async |root, address, _| {
        profile_changes(
            root,
            address,
            "POST",
            PROVIDERS,
            provider("After"),
            Some("After"),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn clears_the_model_catalog_response_cache_after_updating_a_provider() {
    live(async |root, address, _| {
        let id = create(address).await;
        profile_changes(
            root,
            address,
            "PUT",
            &format!("{PROVIDERS}?id={id}"),
            json!({"label":"After"}),
            Some("After"),
        )
        .await;
    })
    .await;
}

#[tokio::test]
async fn clears_the_model_catalog_response_cache_after_deleting_a_provider() {
    live(async |root, address, _| {
        let id = create(address).await;
        profile_changes(
            root,
            address,
            "DELETE",
            &format!("{PROVIDERS}?id={id}&acknowledgeSharedImpact=true&revision=1"),
            Value::Null,
            None,
        )
        .await;
    })
    .await;
}

async fn probe(address: SocketAddr, discover: bool) {
    let (operation, input, expected) = if discover {
        (
            "models",
            json!({"protocol":"openai-compatible","baseUrl":"https://example.test/v1","modelDiscovery":"openai-models"}),
            json!({"success":true,"models":[{"value":"synthetic-model","label":"Synthetic model"}]}),
        )
    } else {
        (
            "test",
            json!({"templateId":"custom","label":"Probe","endpoint":{"protocol":"anthropic-messages","baseUrl":"https://example.test/anthropic","defaultModel":"synthetic-model","modelDiscovery":"anthropic-models","models":[]}}),
            json!({"success":true}),
        )
    };
    assert_eq!(
        request(address, "POST", &format!("{PROVIDERS}/{operation}"), input).await,
        (200, expected)
    );
}

async fn does_not_persist_probe(root: &Path, address: SocketAddr, local: &Local, discover: bool) {
    let id = create(address).await;
    let profiles = root.join("config/api-providers.json");
    let assignments = root.join("workspace/api-provider-assignments.json");
    let before = (
        fs::read(&profiles).await.unwrap(),
        fs::read(&assignments).await.unwrap(),
    );
    probe(address, discover).await;
    assert_eq!(
        before,
        (
            fs::read(profiles).await.unwrap(),
            fs::read(assignments).await.unwrap()
        )
    );
    let (status, management) = request(address, "GET", PROVIDERS, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(management["providers"].as_array().unwrap().len(), 1);
    assert_eq!(management["providers"][0]["id"], id);
    let calls = local.probes.borrow();
    assert_eq!(calls.len(), 1);
    if discover {
        assert_eq!(calls[0].target.base_url, "https://example.test/v1");
    } else {
        assert_eq!(calls[0].target.base_url, "https://example.test/anthropic");
    }
    assert_eq!(
        calls[0].credential,
        garcon_interface::execution_runtime::ApiProviderDiscoveryCredential::None
    );
}

#[tokio::test]
async fn tests_api_providers_without_persisting_them() {
    live(async |root, address, local| does_not_persist_probe(root, address, local, false).await)
        .await;
}

#[tokio::test]
async fn discovers_api_provider_models_without_persisting_them() {
    live(async |root, address, local| does_not_persist_probe(root, address, local, true).await)
        .await;
}

#[tokio::test]
async fn does_not_clear_the_cache_when_testing_or_discovering_provider_models() {
    live(async |_, address, local| {
        let catalog_reads = async || {
            let before = local.readiness_reads.get();
            let result = catalog(address).await;
            (result, local.readiness_reads.get() - before)
        };
        let (expected, miss) = catalog_reads().await;
        let (cached, hit) = catalog_reads().await;
        assert_eq!(cached, expected);
        assert!(
            miss > hit,
            "fixture cannot distinguish catalog rebuilds from hits"
        );
        for discover in [false, true] {
            probe(address, discover).await;
            assert_eq!(catalog_reads().await, (expected.clone(), hit));
        }
        assert_eq!(local.probes.borrow().len(), 2);
    })
    .await;
}
