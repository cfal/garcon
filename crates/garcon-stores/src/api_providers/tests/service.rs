use garcon_contract::api_providers::ApiProviderCatalogEntry;

use super::*;

const SECRET: &str = "sk-acme-synthetic-secret";
const ORIGIN: &str = "https://api.synthetic.test/v1";

struct Fixture {
    root: tempfile::TempDir,
    store: Rc<ApiProviderStore>,
    service: Rc<ApiProviderService>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        seed_assignments(root.path()).await;
        let store = ApiProviderStore::open(dir, Rc::new(SystemClock))
            .await
            .unwrap();
        let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
        assignments
            .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
            .unwrap();
        let access = ApiProviderAccess::new(
            store.clone(),
            assignments,
            Rc::new(|id| matches!(id, "local" | REMOTE)),
        );
        let service = ApiProviderService::new(access);
        Self {
            root,
            store,
            service,
        }
    }

    async fn create(&self, input: Value) -> ApiProviderCatalogEntry {
        self.service.create(input, "local").await.unwrap().entry
    }
}

fn provider() -> Value {
    json!({"templateId":"custom","label":"Acme OpenAI","endpoint":{
        "protocol":"openai-compatible","baseUrl":"api.synthetic.test/v1",
        "apiKey":SECRET,"capabilities":{"chatCompletions":true,"responses":true},
        "defaultModel":"acme/default","models":[{"value":"acme/default","label":"Acme Default"}],
        "supportsImages":true,"modelDiscovery":"openai-models",
    }})
}

#[tokio::test]
async fn creates_api_providers_and_returns_a_redacted_catalog_entry() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            assert_eq!(created.label, "Acme OpenAI");
            let endpoint = &serde_json::to_value(&created).unwrap()["endpoints"][0];
            assert_eq!(endpoint["baseUrl"], ORIGIN);
            assert_eq!(endpoint["hasApiKey"], true);
            assert_eq!(endpoint["apiKeyLabel"], "sk-a...cret");
            assert!(endpoint.get("apiKey").is_none());
            assert!(!created.endpoints[0].id.contains(SECRET));
            let reopened =
                ApiProviderStore::open(f.root.path().to_str().unwrap(), Rc::new(SystemClock))
                    .await
                    .unwrap();
            let stored = reopened.get_api_provider(&created.id).unwrap().unwrap();
            assert_eq!(stored.endpoints[0].api_key, SECRET);
        })
        .await;
}

#[tokio::test]
async fn endpoint_revision_guard_rejects_provider_edits_and_assignment_loss() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            let endpoint = &created.endpoints[0].id;
            let current = |revision| {
                f.service
                    .endpoint_revision_is_current("local", &created.id, endpoint, revision)
            };
            assert!(current(created.revision));
            assert!(!f.service.endpoint_revision_is_current(
                REMOTE,
                &created.id,
                endpoint,
                created.revision,
            ));
            assert!(!f.service.endpoint_revision_is_current(
                "local",
                &created.id,
                "",
                created.revision,
            ));
            let updated = f
                .service
                .update(
                    created.id.clone(),
                    json!({"revision":created.revision,"endpoint":{"clearApiKey":true}}),
                )
                .await
                .unwrap();
            assert!(!current(created.revision));
            assert!(current(updated.entry.revision));
            f.service
                .unassign("local".into(), created.id.clone(), None)
                .await
                .unwrap();
            assert!(!current(updated.entry.revision));
        })
        .await;
}

#[tokio::test]
async fn blocks_deletion_through_the_injected_reference_check() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            let target = created.id.clone();
            let error: Box<dyn std::error::Error> = f
                .service
                .delete(created.id.clone(), move |id| {
                    assert_eq!(id, target);
                    Ok(true)
                })
                .await
                .unwrap_err()
                .into();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::API_PROVIDER_IN_USE
            );
            assert!(f.store.get_api_provider(&created.id).unwrap().is_some());
        })
        .await;
}

#[tokio::test]
async fn validates_api_provider_input_before_persistence() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let persisted = f.root.path().join("api-providers.json");
            let before = tokio::fs::read(&persisted).await.unwrap();
            let mut input = provider();
            input["endpoint"]["capabilities"] = json!({"chatCompletions":false,"responses":false});
            let failure = match f.service.create(input, "local").await {
                Ok(_) => panic!("invalid capabilities persisted"),
                Err(failure) => failure,
            };
            assert_eq!(
                failure.to_string(),
                "OpenAI-compatible endpoints must support Chat Completions or Responses."
            );
            assert!(f.store.redacted_list().unwrap().is_empty());
            assert_eq!(tokio::fs::read(persisted).await.unwrap(), before);
        })
        .await;
}
