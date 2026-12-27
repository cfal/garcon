use std::rc::Rc;

use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{api_providers::ApiProviderModelDiscoveryResponse, error_codes::ErrorCode};
use garcon_execution::api_provider_discovery::ApiProviderDiscoveryService;
use garcon_interface::{domain_error::as_domain_error, execution_runtime::ExecutorAvailability};
use garcon_js::SystemClock;
use garcon_remote_client::executor_manager_fixture::{ID, Runtime, fixture_with_local};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    service::ApiProviderService, store::ApiProviderStore,
};

use serde_json::{Value, json};
use tokio::{
    sync::oneshot,
    task::{LocalSet, yield_now},
};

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
        "apiKey":{"action":"replace","value":"synthetic-stored-key"},"defaultModel":"synthetic/model","models":[],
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
        let mut saved = input.clone();
        saved["endpoint"].as_object_mut().unwrap().shift_remove("apiKey");
        saved["apiProviderId"] = json!(created.id);
        saved["endpointId"] = json!(created.endpoints[0].id);
        saved["revision"] = json!(created.revision);
        assert!(service.test(&saved, ID).await.unwrap().success);

        assert!(local.discovery_requests.borrow().as_ref().unwrap().is_empty());
        let requests = remote.discovery_requests.borrow();
        let requests = requests.as_ref().unwrap();
        let request = json!({
            "target":{"proxy":{"mode":"inherit"},"protocol":"openai-compatible",
                "baseUrl":"https://api.synthetic.test/v1","modelDiscovery":"openai-models"},
            "credential":{"kind":"saved","reference":{"kind":"api-provider-endpoint",
                "apiProviderId":created.id,"endpointId":created.endpoints[0].id,"revision":created.revision}},
        });
        assert_eq!(json!(requests), json!([request, request]));
        assert!(!json!(requests).to_string().contains("synthetic-stored-key"));
        assert_eq!(store.redacted_list().unwrap().len(), 1);
    }).await;
}

#[tokio::test]
async fn never_dispatches_unassigned_mismatched_or_stale_stored_key_probes_or_unbound_draft_keys() {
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
            .update(
                first.id.clone(),
                json!({"revision":first.revision,"endpoint":{"apiKey":{"action":"replace","value":"rotated"}}}),
            )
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
        refused(
            service.discover_models(&draft, ID).await,
            ErrorCode::EXECUTOR_UNAVAILABLE,
        );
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

#[tokio::test]
async fn a_saved_probe_that_outlives_its_configuration_reports_the_change_instead_of_its_result() {
    live(async |service, _, _, remote| {
        for (unassigned, reassigned) in [(false, false), (true, false), (true, true)] {
            let created = service
                .providers
                .create(profile(&format!("Synthetic {unassigned} {reassigned}")), "local")
                .await
                .unwrap()
                .entry;
            service
                .providers
                .assign(ID.into(), created.id.clone(), None)
                .await
                .unwrap();
            let before = remote.discovery_requests.borrow().as_ref().unwrap().len();
            let (release, held) = oneshot::channel();
            remote.hold_discovery.replace(Some(held));
            let input = probe(&created);
            let change = async {
                while remote.discovery_requests.borrow().as_ref().unwrap().len() == before {
                    yield_now().await;
                }
                if unassigned {
                    service
                        .providers
                        .unassign(ID.into(), created.id.clone(), None)
                        .await
                        .unwrap();
                    if reassigned {
                        service
                            .providers
                            .assign(ID.into(), created.id.clone(), None)
                            .await
                            .unwrap();
                    }
                } else {
                    service
                        .providers
                        .update(
                            created.id.clone(),
                            json!({"revision":created.revision,"endpoint":{"apiKey":{"action":"replace","value":"synthetic-rotated-key"}}}),
                        )
                        .await
                        .unwrap();
                }
                release.send(()).unwrap();
            };
            let (reply, ()) = tokio::join!(service.discover_models(&input, ID), change);
            assert_eq!(
                as_domain_error(reply.unwrap_err().as_ref()).unwrap().code,
                if unassigned && !reassigned {
                    ErrorCode::API_PROVIDER_UNAVAILABLE
                } else {
                    ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
                }
            );
        }
    })
    .await;
}
