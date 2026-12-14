use std::cell::RefCell;

use garcon_base::json_file_store::{QUARANTINE_INFIX, ReadJsonStateError};
use garcon_contract::api_providers::{
    ApiProtocol, ApiProviderTemplateId, ModelDiscoveryKind, OpenAiEndpointCapabilities,
};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use tokio::fs;

use crate::api_providers::store::{CreateApiProviderInput, UpdateApiProviderEndpointInput};

use super::*;

const FILE: &str = "api-providers.json";
const KEY: &str = "synthetic-original-key";

async fn open(root: &Path) -> Result<Rc<ApiProviderStore>> {
    ApiProviderStore::open(root.to_str().unwrap(), Rc::new(SystemClock)).await
}

fn profile_input() -> CreateApiProviderInput {
    CreateApiProviderInput {
        proxy: Default::default(),
        template_id: ApiProviderTemplateId::Custom,
        label: "Fixture".into(),
        protocol: ApiProtocol::OpenAiCompatible,
        base_url: "https://api.example.test/v1".into(),
        api_key: Some(KEY.into()),
        capabilities: Some(OpenAiEndpointCapabilities {
            chat_completions: true,
            responses: true,
        }),
        default_model: "example-model".into(),
        models: vec![],
        supports_images: false,
        model_discovery: ModelDiscoveryKind::OpenAiModels,
    }
}

fn observe_redacted(
    store: &Rc<ApiProviderStore>,
) -> (
    Rc<RefCell<Vec<Value>>>,
    garcon_base::subscription::Subscription,
) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observe = Rc::downgrade(store);
    let subscription = store.on_changed(Rc::new({
        let seen = seen.clone();
        move || {
            let snapshot = observe.upgrade().unwrap().redacted_list().unwrap();
            seen.borrow_mut()
                .push(serde_json::to_value(snapshot).unwrap());
            Ok(())
        }
    }));
    (seen, subscription)
}

#[tokio::test]
async fn starts_with_no_api_providers_and_ignores_environment_api_keys() {
    const CHILD: &str = "GARCON_TEST_PROVIDER_STARTUP_ENV";
    if std::env::var_os(CHILD).is_none() {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::starts_with_no_api_providers_and_ignores_environment_api_keys"
                )
                .split_once("::")
                .unwrap()
                .1,
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("OPENROUTER_API_KEY", "synthetic-openrouter")
            .env("ZAI_API_KEY", "synthetic-zai");
        garcon_cases::child_test::run_passing_child_test(child).await;
        return;
    }
    assert_eq!(
        std::env::var("OPENROUTER_API_KEY").unwrap(),
        "synthetic-openrouter"
    );
    assert_eq!(std::env::var("ZAI_API_KEY").unwrap(), "synthetic-zai");
    let config = tempfile::tempdir().unwrap();
    assert!(
        open(config.path())
            .await
            .unwrap()
            .redacted_list()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn loads_external_edits_only_at_startup() {
    let config = tempfile::tempdir().unwrap();
    let store = open(config.path()).await.unwrap();
    let path = config.path().join(FILE);
    let mut file: Value = garcon_js::json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
    file["legacyProviderIds"] = json!(["synthetic_profile"]);
    let (observed, _subscription) = observe_redacted(&store);
    fs::write(&path, serde_json::to_vec(&file).unwrap())
        .await
        .unwrap();
    assert!(store.list().unwrap().is_empty());
    assert!(store.legacy_provider_ids().unwrap().is_empty());
    assert!(observed.borrow().is_empty());
    assert_eq!(
        open(config.path())
            .await
            .unwrap()
            .legacy_provider_ids()
            .unwrap(),
        ["synthetic_profile"]
    );
}

async fn quarantine(root: &Path, bytes: &[u8]) -> std::path::PathBuf {
    let path = root.join(FILE);
    {
        use tokio::io::AsyncWriteExt;
        let mut file = garcon_base::private_file::async_file_options()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                file.metadata().await.unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        file.write_all(bytes).await.unwrap();
        file.flush().await.unwrap();
    }
    let failure: Box<dyn std::error::Error> = open(root)
        .await
        .err()
        .expect("corrupt provider state must fail")
        .into();
    let Some(ReadJsonStateError::Corrupt(error)) = failure.downcast_ref::<ReadJsonStateError>()
    else {
        panic!("expected quarantine error, got {failure}");
    };
    let quarantined = Path::new(error.quarantine_path.as_deref().unwrap()).to_owned();
    assert_eq!(quarantined.parent(), Some(root));
    assert!(
        quarantined
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(&format!("{FILE}{QUARANTINE_INFIX}"))
    );
    assert_eq!(fs::read(&quarantined).await.unwrap(), bytes);
    assert_eq!(
        fs::metadata(path).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    quarantined
}

#[tokio::test]
async fn quarantines_corrupt_provider_state_without_overwriting_stored_secrets() {
    let config = tempfile::tempdir().unwrap();
    quarantine(
        config.path(),
        br#"{"version":2,"apiProviders":[{"apiKey":"synthetic-secret"}]}"#,
    )
    .await;
}

#[tokio::test]
async fn preserves_every_profile_and_key_when_a_v_endpoint_id_is_invalid() {
    for version in [1, 2] {
        let config = tempfile::tempdir().unwrap();
        let profile = |id: &str| {
            json!({"id":id,"revision":1,"label":"Synthetic profile","endpoints":[{
                "id":format!("{id}_openai"),"protocol":"openai-compatible","baseUrl":"http://127.0.0.1:1/v1",
                "defaultModel":"synthetic-model","apiKey":format!("synthetic-key-{id}")
            }]})
        };
        let source = json!({"version":version,"legacyProviderIds":[],"apiProviders":[
            profile("valid_profile"),profile(&format!("{}_abcdef", "a".repeat(51)))
        ]});
        let bytes = serde_json::to_vec(&source).unwrap();
        let path = quarantine(config.path(), &bytes).await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).await.unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let error: Box<dyn std::error::Error> = open(config.path())
            .await
            .err()
            .expect("quarantine must keep restart fenced")
            .into();
        assert!(matches!(
            error.downcast_ref::<ReadJsonStateError>(),
            Some(ReadJsonStateError::Corrupt(_))
        ));
        assert!(!config.path().join(FILE).exists());
        assert_eq!(fs::read(path).await.unwrap(), bytes);
    }
}

#[tokio::test]
async fn creates_user_managed_providers_from_templates_without_exposing_api_keys() {
    LocalSet::new().run_until(async {
        let config = tempfile::tempdir().unwrap();
        let store = open(config.path()).await.unwrap();
        let (observed, _subscription) = observe_redacted(&store);
        let provider = store.create_api_provider(CreateApiProviderInput {
            template_id: ApiProviderTemplateId::Openrouter,
            label: "OpenRouter".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            supports_images: true,
            model_discovery: ModelDiscoveryKind::OpenRouterModels,
            ..profile_input()
        }).await.unwrap();
        let endpoint = &provider.endpoints[0];
        assert_eq!(provider.template_id, Some(ApiProviderTemplateId::Openrouter));
        assert_eq!(serde_json::to_value(endpoint.capabilities).unwrap(), json!({"chatCompletions":true,"responses":true}));
        assert_eq!(serde_json::to_value(&endpoint.headers).unwrap(), json!({"HTTP-Referer":"https://github.com/cfal/garcon","X-OpenRouter-Title":"Garcon"}));
        let redacted = serde_json::to_value(store.redacted_list().unwrap()).unwrap();
        let public = &redacted[0]["endpoints"][0];
        assert_eq!(public["hasApiKey"], true);
        assert!(public.get("apiKey").is_none());
        assert!(public.get("headers").is_none());
        assert_eq!(observed.borrow().as_slice(), [redacted]);
    }).await;
}

#[tokio::test]
async fn does_not_publish_provider_mutations_that_fail_to_persist() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let writer = Rc::new(FaultWriter::default());
            let store = ApiProviderStore::open_with_writer(
                config.path().to_str().unwrap(),
                Rc::new(SystemClock),
                writer.clone(),
            )
            .await
            .unwrap();
            let (observed, _subscription) = observe_redacted(&store);
            let path = config.path().join(FILE);
            let bytes = fs::read(&path).await.unwrap();
            writer.fail.set(Some(false));
            let error = store
                .create_api_provider(profile_input())
                .await
                .err()
                .expect("refused write must fail");
            assert_eq!(error.to_string(), "synthetic provider disk failure");
            assert!(store.list().unwrap().is_empty());
            assert!(store.redacted_list().unwrap().is_empty());
            assert_eq!(observed.borrow().as_slice(), [json!([])]);
            assert_eq!(fs::read(path).await.unwrap(), bytes);
            assert!(
                open(config.path())
                    .await
                    .unwrap()
                    .list()
                    .unwrap()
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn allows_blank_api_keys_for_local_ollama_templates() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store
                .create_api_provider(CreateApiProviderInput {
                    template_id: ApiProviderTemplateId::Ollama,
                    label: "Ollama".into(),
                    base_url: "http://localhost:11434/v1".into(),
                    api_key: None,
                    capabilities: Some(OpenAiEndpointCapabilities {
                        chat_completions: true,
                        responses: false,
                    }),
                    model_discovery: ModelDiscoveryKind::OllamaTags,
                    ..profile_input()
                })
                .await
                .unwrap();
            assert!(provider.endpoints[0].api_key.is_empty());
            assert!(!store.redacted_list().unwrap()[0].endpoints[0].has_api_key);
        })
        .await;
}

#[tokio::test]
async fn stores_anthropic_compatible_endpoints_without_open_ai_capabilities() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store
                .create_api_provider(CreateApiProviderInput {
                    protocol: ApiProtocol::AnthropicMessages,
                    capabilities: None,
                    model_discovery: ModelDiscoveryKind::AnthropicModels,
                    ..profile_input()
                })
                .await
                .unwrap();
            assert!(provider.endpoints[0].capabilities.is_none());
            let saved = open(config.path())
                .await
                .unwrap()
                .get_api_provider(&provider.id)
                .unwrap()
                .unwrap();
            assert!(saved.endpoints[0].capabilities.is_none());
        })
        .await;
}

#[tokio::test]
async fn proxy_only_edits_round_trip_and_reject_stale_resets() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let profile = store.create_api_provider(profile_input()).await.unwrap();
            let disk = || async {
                let bytes = fs::read(config.path().join(FILE)).await.unwrap();
                garcon_js::json::from_slice::<Value>(&bytes).unwrap()
            };
            assert!(disk().await["apiProviders"][0].get("proxy").is_none());
            let patch = |revision, proxy| UpdateApiProviderInput {
                revision: Some(revision),
                proxy: Some(proxy),
                ..Default::default()
            };
            let custom = ProviderProxyPolicy::Custom {
                http_proxy: None,
                https_proxy: Some("http://proxy.example:3128".into()),
                no_proxy: String::new(),
            };
            let updated = store
                .update_api_provider(profile.id.clone(), patch(1, custom.clone()))
                .await
                .unwrap();
            assert_eq!(updated.revision, 2);
            let stale = store
                .update_api_provider(profile.id.clone(), patch(1, ProviderProxyPolicy::Inherit))
                .await
                .err()
                .unwrap();
            assert_eq!(
                stale.domain_error().unwrap().code,
                ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
            );
            let reopened = open(config.path()).await.unwrap();
            let saved = reopened.get_api_provider(&profile.id).unwrap().unwrap();
            assert_eq!(saved.proxy, custom);
            assert_eq!(saved.endpoints[0].api_key, KEY);
            let reset = reopened
                .update_api_provider(profile.id, patch(2, ProviderProxyPolicy::Inherit))
                .await
                .unwrap();
            assert_eq!(reset.revision, 3);
            assert!(disk().await["apiProviders"][0].get("proxy").is_none());
            assert_eq!(
                open(config.path()).await.unwrap().list().unwrap()[0].proxy,
                ProviderProxyPolicy::Inherit
            );
        })
        .await;
}

#[tokio::test]
async fn quarantines_malformed_stored_proxy_policies() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let profile = store.create_api_provider(profile_input()).await.unwrap();
            let mut file = json!({"version":2,"legacyProviderIds":[],"apiProviders":[profile]});
            for invalid in [
                Value::Null,
                json!(["direct"]),
                json!(["custom", "http://proxy.example"]),
                json!({"mode":"custom"}),
            ] {
                let root = tempfile::tempdir().unwrap();
                file["apiProviders"][0]["proxy"] = invalid;
                quarantine(root.path(), &serde_json::to_vec(&file).unwrap()).await;
            }
        })
        .await;
}

async fn assert_key_patch(patch: UpdateApiProviderEndpointInput, expected: &str) {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let updated = store
                .update_api_provider(
                    provider.id.clone(),
                    UpdateApiProviderInput {
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            id: Some(provider.endpoints[0].id.clone()),
                            ..patch
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let endpoint = &updated.endpoints[0];
            assert_eq!(endpoint.api_key, expected);
            if expected.is_empty() {
                assert!(endpoint.api_key_label.is_empty());
            }
            let saved = open(config.path())
                .await
                .unwrap()
                .get_api_provider(&provider.id)
                .unwrap()
                .unwrap();
            assert_eq!(saved.endpoints[0].api_key, expected);
        })
        .await;
}

#[tokio::test]
async fn keeps_existing_api_key_when_an_edit_sends_a_blank_key() {
    assert_key_patch(
        UpdateApiProviderEndpointInput {
            api_key: Some(String::new()),
            ..Default::default()
        },
        KEY,
    )
    .await;
}

#[tokio::test]
async fn clears_api_key_only_when_clear_api_key_is_explicit() {
    assert_key_patch(
        UpdateApiProviderEndpointInput {
            clear_api_key: Some(true),
            ..Default::default()
        },
        "",
    )
    .await;
}

#[tokio::test]
async fn rejects_open_ai_compatible_endpoints_with_no_supported_api_surface() {
    let config = tempfile::tempdir().unwrap();
    let store = open(config.path()).await.unwrap();
    let error = store
        .create_api_provider(CreateApiProviderInput {
            capabilities: Some(OpenAiEndpointCapabilities {
                chat_completions: false,
                responses: false,
            }),
            api_key: None,
            ..profile_input()
        })
        .await
        .err()
        .expect("no supported API surface must fail");
    assert_eq!(
        error.to_string(),
        "OpenAI-compatible endpoints must support Chat Completions or Responses."
    );
    assert!(store.list().unwrap().is_empty());
}
