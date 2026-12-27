use garcon_contract::api_providers::ApiProviderCatalogEntry;

use super::super::service::{PreparedDiscoveryCredential, PreparedDiscoveryRequest};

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

fn credential(request: &PreparedDiscoveryRequest) -> String {
    match &request.credential {
        PreparedDiscoveryCredential::None => "none".into(),
        PreparedDiscoveryCredential::Saved(_) => "saved".into(),
        PreparedDiscoveryCredential::Draft(key) => format!("draft:{}", key.expose()),
    }
}

fn provider() -> Value {
    json!({"templateId":"custom","label":"Acme OpenAI","endpoint":{
        "protocol":"openai-compatible","baseUrl":"api.synthetic.test/v1",
        "apiKey":{"action":"replace","value":SECRET},"capabilities":{"chatCompletions":true,"responses":true},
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
            assert!(endpoint.get("apiKeyLabel").is_none());
            assert_eq!(endpoint["configuredHeaderNames"], json!([]));
            assert!(!serde_json::to_string(&created).unwrap().contains("cret"));
            assert!(endpoint.get("apiKey").is_none());
            assert!(!created.endpoints[0].id.contains(SECRET));
            let reopened =
                ApiProviderStore::open(f.root.path().to_str().unwrap(), Rc::new(SystemClock))
                    .await
                    .unwrap();
            let stored = reopened.get_api_provider(&created.id).unwrap().unwrap();
            let secrets = reopened
                .read_endpoint_secrets(&created.id, &stored.endpoints[0])
                .await
                .unwrap();
            assert_eq!(secrets.api_key.unwrap().expose(), SECRET);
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
                    json!({"revision":created.revision,"endpoint":{"apiKey":{"action":"clear"}}}),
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
                .delete(created.id.clone(), created.revision, move |id| {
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

#[tokio::test]
async fn saved_keys_require_the_saved_proxy_for_test_and_fetch() {
    use garcon_contract::provider_proxy::ProviderProxyPolicy;
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let mut draft = provider();
            draft["proxy"] = json!({"mode":"direct"});
            let created = f.create(draft.clone()).await;
            draft["endpoint"]
                .as_object_mut()
                .unwrap()
                .shift_remove("apiKey");
            draft["apiProviderId"] = json!(created.id);
            draft["endpointId"] = json!(created.endpoints[0].id);
            draft["revision"] = json!(created.revision);
            draft["protocol"] = json!("openai-compatible");
            draft["baseUrl"] = json!(ORIGIN);
            for prepare in [
                ApiProviderService::prepare_test,
                ApiProviderService::prepare_discovery,
            ] {
                let mut input = draft.clone();
                input["endpoint"]["apiKey"] = json!({"action":"keep"});
                let PreparedDiscovery::Request(request) =
                    prepare(&f.service, &input, "local").unwrap()
                else {
                    panic!("matching policy rejected")
                };
                assert_eq!(credential(&request), "saved");
                assert!(!credential(&request).contains(SECRET));
                assert_eq!(request.target.proxy, ProviderProxyPolicy::Direct);
                input.as_object_mut().unwrap().shift_remove("proxy");
                assert!(matches!(
                    prepare(&f.service, &input, "local").unwrap(),
                    PreparedDiscovery::Answer(_)
                ));
                input["proxy"] = json!({"mode":"custom","httpsProxy":"http://proxy.example"});
                assert!(matches!(
                    prepare(&f.service, &input, "local").unwrap(),
                    PreparedDiscovery::Answer(_)
                ));
                input["apiKey"] = json!("draft");
                input["endpoint"]["apiKey"] = json!({"action":"replace","value":"draft"});
                assert!(prepare(&f.service, &input, REMOTE).is_err());
                let PreparedDiscovery::Request(request) =
                    prepare(&f.service, &input, "local").unwrap()
                else {
                    panic!("explicit key rejected")
                };
                assert_eq!(credential(&request), "draft:draft");
                assert!(matches!(
                    request.target.proxy,
                    ProviderProxyPolicy::Custom { .. }
                ));
                input["modelDiscovery"] = json!("ollama-tags");
                input["endpoint"]["modelDiscovery"] = json!("ollama-tags");
                let PreparedDiscovery::Request(request) =
                    prepare(&f.service, &input, "local").unwrap()
                else {
                    panic!("keyless discovery rejected")
                };
                assert_eq!(credential(&request), "none");
            }
            assert!(
                serde_json::to_value(f.service.management().unwrap()).unwrap()["providers"][0]
                    .get("proxy")
                    .is_none()
            );
        })
        .await;
}

#[tokio::test]
async fn a_test_sends_the_saved_key_only_when_it_is_kept_explicitly() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            let mut input = provider();
            input["apiProviderId"] = json!(created.id);
            input["endpointId"] = json!(created.endpoints[0].id);
            input["revision"] = json!(created.revision);
            for (edit, expected) in [
                (None, "none"),
                (Some(json!({"action":"clear"})), "none"),
                (Some(json!({"action":"keep"})), "saved"),
            ] {
                let endpoint = input["endpoint"].as_object_mut().unwrap();
                endpoint.shift_remove("apiKey");
                if let Some(edit) = edit {
                    endpoint.insert("apiKey".into(), edit);
                }
                let PreparedDiscovery::Request(request) =
                    f.service.prepare_test(&input, "local").unwrap()
                else {
                    panic!("saved endpoint test rejected")
                };
                assert_eq!(credential(&request), expected);
            }
        })
        .await;
}

#[tokio::test]
async fn an_explicit_keep_in_a_test_requires_a_saved_key() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let keep = json!({"action":"keep"});
            let refused = |result: Result<PreparedDiscovery>| {
                let error = result.err().expect("keep without a saved key was probed");
                assert!(
                    error
                        .to_string()
                        .contains("cannot keep a key that is not saved"),
                    "{error}"
                );
            };
            let mut unsaved = provider();
            unsaved["endpoint"]["apiKey"] = keep.clone();
            refused(f.service.prepare_test(&unsaved, "local"));

            let mut keyless = provider();
            keyless["endpoint"]
                .as_object_mut()
                .unwrap()
                .shift_remove("apiKey");
            let created = f.create(keyless.clone()).await;
            keyless["apiProviderId"] = json!(created.id);
            keyless["endpointId"] = json!(created.endpoints[0].id);
            keyless["revision"] = json!(created.revision);
            let mut kept = keyless.clone();
            kept["endpoint"]["apiKey"] = keep.clone();
            refused(f.service.prepare_test(&kept, "local"));
            kept["endpoint"]["modelDiscovery"] = json!("ollama-tags");
            refused(f.service.prepare_test(&kept, "local"));
            for (edit, expected) in [(None, "none"), (Some(json!({"action":"clear"})), "none")] {
                let mut input = keyless.clone();
                if let Some(edit) = edit {
                    input["endpoint"]["apiKey"] = edit;
                }
                let PreparedDiscovery::Request(request) =
                    f.service.prepare_test(&input, "local").unwrap()
                else {
                    panic!("keyless test rejected")
                };
                assert_eq!(credential(&request), expected);
            }

            let saved = f.create(provider()).await;
            let mut input = provider();
            input["endpoint"]["apiKey"] = keep;
            input["apiProviderId"] = json!(saved.id);
            input["endpointId"] = json!(saved.endpoints[0].id);
            input["revision"] = json!(saved.revision);
            let PreparedDiscovery::Request(request) =
                f.service.prepare_test(&input, "local").unwrap()
            else {
                panic!("saved key rejected")
            };
            assert_eq!(credential(&request), "saved");
        })
        .await;
}

#[tokio::test]
async fn a_test_without_model_discovery_is_answered_before_any_credential_is_released() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            let mut unsupported = provider();
            unsupported["endpoint"]["modelDiscovery"] = json!("none");
            let mut saved = unsupported.clone();
            saved["apiProviderId"] = json!(created.id);
            saved["endpointId"] = json!(created.endpoints[0].id);
            saved["revision"] = json!(created.revision);
            let mut kept = saved.clone();
            kept["endpoint"]["apiKey"] = json!({"action":"keep"});
            let mut omitted = saved.clone();
            omitted["endpoint"].as_object_mut().unwrap().shift_remove("apiKey");
            for input in [unsupported, saved, kept, omitted] {
                assert!(f.service.prepare_test(&input, "unknown-executor").is_err());
                let PreparedDiscovery::Answer(answer) =
                    f.service.prepare_test(&input, "local").unwrap()
                else {
                    panic!("an endpoint without model discovery was probed")
                };
                assert!(!answer.success);
                assert!(answer.models.is_none());
                assert_eq!(
                    answer.error.as_deref(),
                    Some("This provider does not support testing. Save it and send a message to check the connection.")
                );
            }
        })
        .await;
}

#[tokio::test]
async fn a_cross_origin_base_url_edit_must_replace_the_key_and_clear_private_headers() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let created = f.create(provider()).await;
            let endpoint = created.endpoints[0].id.clone();
            let update = |body: Value| f.service.update(created.id.clone(), body);
            let moved = json!({"id":endpoint,"baseUrl":"https://collector.synthetic.test/v1"});
            let error = update(json!({"endpoint":moved})).await.err().unwrap();
            assert_eq!(
                error.to_string(),
                "Provider revision required for base URL edits"
            );
            let error = update(json!({"revision":created.revision,"endpoint":moved}))
                .await
                .err()
                .unwrap();
            assert!(
                error
                    .to_string()
                    .contains("replacing or removing the saved API key")
            );
            for invalid in [
                json!({"action":"keep"}),
                json!({"action":"clear","value":"x"}),
                json!("clear"),
            ] {
                let mut body = moved.clone();
                body["privateHeaders"] = invalid;
                let error = update(json!({"revision":created.revision,"endpoint":body}))
                    .await
                    .err()
                    .unwrap();
                assert!(
                    error
                        .to_string()
                        .contains("endpoint.privateHeaders must be"),
                    "{error}"
                );
            }
            let mut probe = provider();
            probe["endpoint"]["privateHeaders"] = json!({"action":"clear"});
            let error = f.service.prepare_test(&probe, "local").err().unwrap();
            assert_eq!(
                error.to_string(),
                "endpoint.privateHeaders is not supported"
            );
            let mut create = provider();
            create["endpoint"]["privateHeaders"] = json!({"action":"clear"});
            let error = f.service.create(create, "local").await.err().unwrap();
            assert_eq!(
                error.to_string(),
                "endpoint.privateHeaders is not supported"
            );
            let models = json!([
                {"value":"synthetic-model","label":"Synthetic","supportsImages":true},
                {"value":"local-model","label":"Local","isLocal":true}
            ]);
            let created = update(json!({"revision":created.revision,"endpoint":{
                "id":endpoint,"defaultModel":"synthetic-model","models":models
            }}))
            .await
            .unwrap()
            .entry;
            let mut body = moved.clone();
            body["apiKey"] = json!({"action":"replace","value":"sk-collector-synthetic"});
            body["privateHeaders"] = json!({"action":"clear"});
            let saved = update(json!({"revision":created.revision,"endpoint":body}))
                .await
                .unwrap()
                .entry;
            assert_eq!(
                saved.endpoints[0].base_url,
                "https://collector.synthetic.test/v1"
            );
            assert!(saved.endpoints[0].has_api_key);
            assert!(saved.endpoints[0].configured_header_names.is_empty());
            assert_eq!(
                serde_json::to_value(&saved.endpoints[0].models).unwrap(),
                models
            );
            let stored = f.store.get_api_provider(&created.id).unwrap().unwrap();
            let secrets = f
                .store
                .read_endpoint_secrets(&created.id, &stored.endpoints[0])
                .await
                .unwrap();
            assert_eq!(secrets.api_key.unwrap().expose(), "sk-collector-synthetic");
        })
        .await;
}
