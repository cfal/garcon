use std::rc::Rc;

use garcon_base::domain_error::as_domain_error;
use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{api_providers::ApiProviderModelDiscoveryResponse, error_codes::ErrorCode};
use garcon_execution::api_provider_discovery::ApiProviderDiscoveryService;
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_js::SystemClock;
use garcon_remote_client::executor_manager_fixture::{ID, Runtime, fixture_with_local};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    service::ApiProviderService, store::ApiProviderStore,
};

use serde_json::{Value, json};
use tokio::task::{LocalSet, yield_now};

async fn live(
    check: impl AsyncFnOnce(&ApiProviderDiscoveryService, &ApiProviderStore, &Runtime, &Runtime),
) {
    LocalSet::new()
        .run_until(async {
            let local = Rc::new(Runtime::new("local", ExecutorAvailability::Ready));
            local.discovery_requests.replace(Some(Vec::new()));
            let (root, manager, remote) = fixture_with_local(local.clone()).await;
            remote.discovery_requests.replace(Some(Vec::new()));
            remote.set_availability(ExecutorAvailability::Ready);
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !manager.is_ready(ID) {
                    yield_now().await;
                }
            })
            .await
            .unwrap();
            let dir = root.path().to_str().unwrap();
            ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
                .await
                .unwrap();
            let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
            assignments
                .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
                .unwrap();
            let store = ApiProviderStore::open(dir, Rc::new(SystemClock))
                .await
                .unwrap();
            let service = ApiProviderDiscoveryService {
                providers: ApiProviderService::new(ApiProviderAccess::new(
                    store.clone(),
                    assignments,
                    Rc::new(|id| matches!(id, "local" | ID)),
                )),
                executors: manager.clone(),
            };
            check(&service, &store, &local, &remote).await;
            manager.dispose().await.unwrap();
        })
        .await;
}

fn profile(label: &str) -> Value {
    json!({"templateId":"custom","label":label,"endpoint":{
        "protocol":"openai-compatible","baseUrl":"https://api.synthetic.test/v1",
        "apiKey":"synthetic-stored-key","defaultModel":"synthetic/model","models":[],
        "modelDiscovery":"openai-models",
    }})
}

fn probe(entry: &garcon_contract::api_providers::ApiProviderCatalogEntry) -> Value {
    json!({"protocol":"openai-compatible","baseUrl":"api.synthetic.test/v1/",
        "apiProviderId":entry.id,"endpointId":entry.endpoints[0].id,"revision":entry.revision})
}

#[tokio::test]
async fn sends_only_normalized_discovery_inputs_and_resolved_credentials_to_the_selected_executor()
{
    live(async |service, store, local, remote| {
        let input = profile("Synthetic");
        let created = service.providers.create(input.clone(), "local").await.unwrap().entry;
        service.providers.assign(ID.into(), created.id.clone(), None).await.unwrap();
        assert!(service.discover_models(&probe(&created), ID).await.unwrap().success);
        assert!(service.test(&input, ID).await.unwrap().success);

        assert!(local.discovery_requests.borrow().as_ref().unwrap().is_empty());
        let requests = remote.discovery_requests.borrow();
        let requests = requests.as_ref().unwrap();
        let request = json!({"proxy":{"mode":"inherit"},"protocol":"openai-compatible","baseUrl":"https://api.synthetic.test/v1",
            "apiKey":"synthetic-stored-key","modelDiscovery":"openai-models"});
        assert_eq!(json!(requests), json!([request, request]));
        assert_eq!(store.redacted_list().unwrap().len(), 1);
    }).await;
}

#[tokio::test]
async fn never_dispatches_unassigned_mismatched_or_stale_stored_key_probes_but_permits_an_entered_key()
 {
    live(async |service, _, local, remote| {
        let first = service
            .providers
            .create(profile("First"), "local")
            .await
            .unwrap()
            .entry;
        let second = service
            .providers
            .create(profile("Second"), "local")
            .await
            .unwrap()
            .entry;
        let mut input = probe(&first);
        let refused =
            |result: Result<ApiProviderModelDiscoveryResponse, Box<dyn std::error::Error>>,
             code| {
                assert_eq!(
                    as_domain_error(result.unwrap_err().as_ref()).unwrap().code,
                    code
                );
                assert!(
                    remote
                        .discovery_requests
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .is_empty()
                );
            };
        refused(
            service.discover_models(&input, ID).await,
            ErrorCode::API_PROVIDER_UNAVAILABLE,
        );
        service
            .providers
            .assign(ID.into(), first.id.clone(), None)
            .await
            .unwrap();
        let mut mismatch = input.clone();
        mismatch["endpointId"] = json!(second.endpoints[0].id);
        refused(
            service.discover_models(&mismatch, ID).await,
            ErrorCode::API_PROVIDER_UNAVAILABLE,
        );
        service
            .providers
            .update(first.id.clone(), json!({"endpoint":{"apiKey":"rotated"}}))
            .await
            .unwrap();
        refused(
            service.discover_models(&input, ID).await,
            ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
        );
        service
            .providers
            .unassign(ID.into(), first.id.clone(), None)
            .await
            .unwrap();

        input["apiKey"] = json!("explicit-draft-key");
        refused(
            service.discover_models(&input, ID).await,
            ErrorCode::API_PROVIDER_UNAVAILABLE,
        );
        let draft = json!({
            "protocol":input["protocol"], "baseUrl":input["baseUrl"], "apiKey":input["apiKey"],
            "proxy":{"mode":"direct"},
        });
        assert!(service.discover_models(&draft, ID).await.unwrap().success);
        let calls = remote.discovery_requests.borrow();
        let calls = calls.as_ref().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(json!(calls[0].proxy), json!({"mode":"direct"}));
        assert_eq!(calls[0].api_key.as_deref(), Some("explicit-draft-key"));
        assert!(
            local
                .discovery_requests
                .borrow()
                .as_ref()
                .unwrap()
                .is_empty()
        );
    })
    .await;
}
