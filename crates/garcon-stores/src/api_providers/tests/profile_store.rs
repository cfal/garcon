use std::cell::RefCell;

use garcon_base::json_file_store::{
    QUARANTINE_INFIX, ReadJsonStateError,
    testing::{change_before_rename, hold_rename},
};
use garcon_contract::api_providers::{
    ApiProtocol, ApiProviderTemplateId, ModelDiscoveryKind, OpenAiEndpointCapabilities,
};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use tokio::fs;

use crate::api_providers::store::{
    CreateApiProviderInput, PrivateHeadersEdit, UpdateApiProviderEndpointInput,
};
use crate::credentials::CredentialEdit;
use garcon_base::sensitive::SensitiveString;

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
        api_key: Some(SensitiveString::new(KEY.into())),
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
async fn refuses_to_migrate_legacy_provider_keys_that_are_not_utf8() {
    let config = tempfile::tempdir().unwrap();
    let source = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
        "id":"synthetic_profile","revision":1,"label":"Synthetic profile","endpoints":[{
            "id":"synthetic_profile_openai","protocol":"openai-compatible",
            "baseUrl":"http://127.0.0.1:1/v1","defaultModel":"synthetic-model","apiKey":"synthetic-?-key"
        }]
    }]});
    let mut bytes = serde_json::to_vec(&source).unwrap();
    let marker = bytes.iter().position(|byte| *byte == b'?').unwrap();
    bytes[marker] = 0xff;
    quarantine(config.path(), &bytes).await;
    let generations = config.path().join("credentials/v1/api-providers");
    assert!(std::fs::read_dir(generations).is_ok_and(|mut entries| entries.next().is_none()));
}

#[tokio::test]
async fn repeated_header_members_never_lose_a_credential() {
    let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
        "id":"gateway","revision":4,"label":"Gateway","templateId":"custom",
        "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
        "endpoints":[{"id":"gateway_openai","protocol":"openai-compatible",
            "baseUrl":"https://gateway.example.invalid/v1","apiKey":"synthetic-saved-key",
            "defaultModel":"model","models":[],
            "headers":{"x-gateway-key":"synthetic-first-header"}}]}]})
    .to_string();
    let saved = r#""x-gateway-key":"synthetic-first-header""#;
    let generations = |root: &Path| {
        std::fs::read_dir(root.join("credentials/v1/api-providers"))
            .unwrap()
            .count()
    };
    for repeated in ["x-gateway-key", r"x-gateway\u002dkey"] {
        let config = tempfile::tempdir().unwrap();
        let ambiguous = legacy.replace(
            saved,
            &format!(r#"{saved},"{repeated}":"synthetic-second-header""#),
        );
        assert_ne!(ambiguous, legacy);
        quarantine(config.path(), ambiguous.as_bytes()).await;
        assert_eq!(generations(config.path()), 0);

        let config = tempfile::tempdir().unwrap();
        fs::write(config.path().join(FILE), &legacy).await.unwrap();
        drop(open(config.path()).await.unwrap());
        assert_eq!(generations(config.path()), 2);
        let mut current = fs::read_to_string(config.path().join(FILE)).await.unwrap();
        let member = current.find(r#""x-gateway-key""#).unwrap();
        let end = member + current[member..].find('}').unwrap() + 1;
        current.insert_str(end, &format!(r#","{repeated}":{{"empty":true}}"#));
        fs::remove_file(config.path().join(FILE)).await.unwrap();
        quarantine(config.path(), current.as_bytes()).await;
        assert_eq!(generations(config.path()), 2);
    }
}

#[tokio::test]
async fn refuses_to_migrate_a_legacy_provider_key_with_an_unpaired_surrogate() {
    for (escape, migrated) in [
        (r"\ud800", None),
        (r"\ude00", None),
        (r"\ud83d\ude00", Some("synthetic-\u{1f600}-key")),
    ] {
        let config = tempfile::tempdir().unwrap();
        let bytes = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
            "id":"synthetic_profile","revision":1,"label":"Synthetic profile","endpoints":[{
                "id":"synthetic_profile_openai","protocol":"openai-compatible",
                "baseUrl":"http://127.0.0.1:1/v1","defaultModel":"synthetic-model","apiKey":"synthetic-?-key"
            }]
        }]})
        .to_string()
        .replace('?', escape);
        let Some(expected) = migrated else {
            quarantine(config.path(), bytes.as_bytes()).await;
            let generations = config.path().join("credentials/v1/api-providers");
            assert!(
                std::fs::read_dir(generations).is_ok_and(|mut entries| entries.next().is_none())
            );
            continue;
        };
        fs::write(config.path().join(FILE), &bytes).await.unwrap();
        let store = open(config.path()).await.unwrap();
        let profile = store
            .get_api_provider("synthetic_profile")
            .unwrap()
            .unwrap();
        let secrets = store
            .read_endpoint_secrets("synthetic_profile", &profile.endpoints[0])
            .await
            .unwrap();
        assert_eq!(secrets.api_key.unwrap().expose(), expected);
    }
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
        assert!(endpoint.private_headers.is_empty());
        assert_eq!(serde_json::to_value(provider.public_headers(endpoint)).unwrap(), json!({"HTTP-Referer":"https://github.com/cfal/garcon","X-OpenRouter-Title":"Garcon"}));
        let stored = fs::read_to_string(config.path().join(FILE)).await.unwrap();
        assert!(!stored.contains(KEY));
        assert!(!stored.contains("HTTP-Referer"));
        let redacted = serde_json::to_value(store.redacted_list().unwrap()).unwrap();
        let public = &redacted[0]["endpoints"][0];
        assert_eq!(public["hasApiKey"], true);
        assert!(public.get("apiKey").is_none());
        assert!(public.get("headers").is_none());
        assert!(public.get("apiKeyLabel").is_none());
        assert_eq!(public["configuredHeaderNames"], json!([]));
        assert!(!redacted.to_string().contains(KEY));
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

#[cfg(unix)]
#[tokio::test]
async fn a_credential_that_cannot_be_stored_is_a_definite_failure_that_can_be_retried() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let namespace = config.path().join("credentials/v1/api-providers");
            let moved = config.path().join("moved");
            std::fs::rename(&namespace, &moved).unwrap();
            let error = store
                .create_api_provider(profile_input())
                .await
                .err()
                .unwrap();
            assert_eq!(
                error.domain_error().unwrap().code,
                garcon_contract::error_codes::ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
            );
            assert!(store.list().unwrap().is_empty());
            std::fs::rename(&moved, &namespace).unwrap();
            store.create_api_provider(profile_input()).await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_displaced_credential_directory_refuses_every_settings_change_and_keeps_both_copies() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let settings = std::fs::read(config.path().join(FILE)).unwrap();
            let namespace = config.path().join("credentials/v1/api-providers");
            let moved = config.path().join("moved");
            let files = |directory: &Path| std::fs::read_dir(directory).unwrap().count();
            std::fs::rename(&namespace, &moved).unwrap();
            std::fs::create_dir(&namespace).unwrap();
            for entry in std::fs::read_dir(&moved).unwrap() {
                let entry = entry.unwrap();
                std::fs::copy(entry.path(), namespace.join(entry.file_name())).unwrap();
            }
            let clear = UpdateApiProviderInput {
                revision: Some(provider.revision),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    api_key: Some(CredentialEdit::Clear),
                    ..Default::default()
                }),
                ..Default::default()
            };
            for refused in [
                store
                    .update_api_provider(provider.id.clone(), clear)
                    .await
                    .err(),
                store
                    .delete_api_provider(provider.id.clone(), provider.revision, |_| Ok(false))
                    .await
                    .err(),
            ] {
                assert_eq!(
                    refused.unwrap().domain_error().unwrap().code,
                    garcon_contract::error_codes::ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
                );
            }
            assert!(
                store
                    .read_endpoint_secrets(&provider.id, &provider.endpoints[0])
                    .await
                    .is_err()
            );
            assert_eq!((files(&moved), files(&namespace)), (1, 1));
            assert_eq!(std::fs::read(config.path().join(FILE)).unwrap(), settings);
            assert_eq!(
                store
                    .get_api_provider(&provider.id)
                    .unwrap()
                    .unwrap()
                    .revision,
                provider.revision
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_staged_key_is_never_published_after_its_directory_is_displaced() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let namespace = config.path().join("credentials/v1/api-providers");
            let moved = config.path().join("moved");
            let (from, to) = (namespace.clone(), moved.clone());
            let replace = UpdateApiProviderInput {
                revision: Some(provider.revision),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                        "synthetic-replacement-key".into(),
                    ))),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let error = store
                .update_api_provider_after(provider.id.clone(), replace, move || async move {
                    std::fs::rename(&from, &to).unwrap();
                    std::fs::create_dir(&from).unwrap();
                    Ok(())
                })
                .await
                .err()
                .unwrap();
            assert_eq!(
                error.domain_error().unwrap().code,
                garcon_contract::error_codes::ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
            );
            std::fs::remove_dir(&namespace).unwrap();
            std::fs::rename(&moved, &namespace).unwrap();
            drop(store);
            let reopened = open(config.path()).await.unwrap();
            let saved = reopened.get_api_provider(&provider.id).unwrap().unwrap();
            assert_eq!(saved.revision, provider.revision);
            let secrets = reopened
                .read_endpoint_secrets(&saved.id, &saved.endpoints[0])
                .await
                .unwrap();
            assert_ne!(
                secrets.api_key.unwrap().expose(),
                "synthetic-replacement-key"
            );
            assert_eq!(std::fs::read_dir(&namespace).unwrap().count(), 1);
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
            assert!(provider.endpoints[0].api_key.is_none());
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
            assert_eq!(
                saved_key(&reopened, &profile.id).await.as_deref(),
                Some(KEY)
            );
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
            let mut file = json!({"version":3,"legacyProviderIds":[],"apiProviders":[profile]});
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

fn promote_staged_settings(path: &Path) {
    let prefix = format!(".{}.", path.file_name().unwrap().to_str().unwrap());
    let staged = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|entry| {
            let name = entry.file_name().unwrap().to_str().unwrap();
            name.starts_with(&prefix) && name.ends_with(".tmp")
        })
        .unwrap();
    std::fs::write(path, std::fs::read(staged).unwrap()).unwrap();
}

async fn saved_key(store: &ApiProviderStore, id: &str) -> Option<String> {
    let provider = store.get_api_provider(id).unwrap().unwrap();
    store
        .read_endpoint_secrets(id, &provider.endpoints[0])
        .await
        .unwrap()
        .api_key
        .map(|key| key.expose().to_owned())
}

fn credential_files(root: &Path) -> usize {
    std::fs::read_dir(root.join("credentials/v1/api-providers"))
        .unwrap()
        .count()
}

async fn assert_key_patch(edit: CredentialEdit, expected: Option<&str>) {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let original = provider.endpoints[0].api_key.clone().unwrap();
            let edits_credentials = !matches!(edit, CredentialEdit::Keep);
            let patch = || UpdateApiProviderInput {
                endpoint: Some(UpdateApiProviderEndpointInput {
                    id: Some(provider.endpoints[0].id.clone()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            if edits_credentials {
                let mut unrevisioned = patch();
                unrevisioned.endpoint.as_mut().unwrap().api_key = Some(match &edit {
                    CredentialEdit::Replace(value) => CredentialEdit::Replace(value.duplicate()),
                    CredentialEdit::Clear => CredentialEdit::Clear,
                    CredentialEdit::Keep => CredentialEdit::Keep,
                });
                let refused = store
                    .update_api_provider(provider.id.clone(), unrevisioned)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(
                    refused.to_string(),
                    "Provider revision required for credential edits"
                );
            }
            let mut revised = patch();
            revised.revision = Some(provider.revision);
            revised.endpoint.as_mut().unwrap().api_key = Some(edit);
            let updated = store
                .update_api_provider(provider.id.clone(), revised)
                .await
                .unwrap();
            assert_eq!(
                updated.endpoints[0].api_key.as_ref() == Some(&original),
                !edits_credentials
            );
            assert_eq!(saved_key(&store, &provider.id).await.as_deref(), expected);
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&reopened, &provider.id).await.as_deref(),
                expected
            );
            assert_eq!(
                credential_files(config.path()),
                usize::from(expected.is_some())
            );
            let stored = fs::read_to_string(config.path().join(FILE)).await.unwrap();
            assert!(!stored.contains(KEY));
            assert!(!stored.contains("synthetic-rotated-key"));
        })
        .await;
}

#[tokio::test]
async fn keeps_the_existing_api_key_only_on_an_explicit_keep() {
    assert_key_patch(CredentialEdit::Keep, Some(KEY)).await;
}

#[tokio::test]
async fn replaces_the_api_key_with_a_new_immutable_generation() {
    assert_key_patch(
        CredentialEdit::Replace(SensitiveString::new("synthetic-rotated-key".into())),
        Some("synthetic-rotated-key"),
    )
    .await;
}

#[tokio::test]
async fn clears_the_api_key_only_on_an_explicit_clear() {
    assert_key_patch(CredentialEdit::Clear, None).await;
}

#[tokio::test]
async fn deleting_a_profile_retires_its_credential_generations() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            assert_eq!(credential_files(config.path()), 1);
            store
                .delete_api_provider(provider.id.clone(), provider.revision, |_| Ok(false))
                .await
                .unwrap();
            assert_eq!(credential_files(config.path()), 0);
        })
        .await;
}

#[tokio::test]
async fn a_deletion_prepared_against_an_older_revision_keeps_the_newer_credential() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let shown = store.create_api_provider(profile_input()).await.unwrap();
            let current = store
                .update_api_provider(
                    shown.id.clone(),
                    UpdateApiProviderInput {
                        label: Some("Changed elsewhere".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let error = store
                .delete_api_provider(shown.id.clone(), shown.revision, |_| Ok(false))
                .await
                .unwrap_err();
            assert_eq!(
                error.domain_error().unwrap().code,
                ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
            );
            assert!(store.get_api_provider(&shown.id).unwrap().is_some());
            assert_eq!(credential_files(config.path()), 1);
            for _ in 0..2 {
                store
                    .delete_api_provider(shown.id.clone(), current.revision, |_| Ok(false))
                    .await
                    .unwrap();
            }
            assert_eq!(credential_files(config.path()), 0);
        })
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

#[tokio::test]
async fn extracts_legacy_keys_and_private_headers_once_and_keeps_template_headers_public() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_router","revision":4,"label":"Router","templateId":"openrouter",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"legacy_router_openai","protocol":"openai-compatible",
                    "baseUrl":"https://router.example.invalid/v1","apiKey":"synthetic-legacy-key",
                    "apiKeyLabel":"synt...-key","defaultModel":"model","models":[],
                    "headers":{"HTTP-Referer":"https://github.com/cfal/garcon","X-OpenRouter-Title":"Garcon",
                        "X.Gateway.Key":"synthetic-legacy-header","X-Empty":""}}]}]});
            fs::write(config.path().join(FILE), legacy.to_string()).await.unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.get_api_provider("legacy_router").unwrap().unwrap();
            assert_eq!(provider.revision, 4);
            let endpoint = &provider.endpoints[0];
            assert_eq!(
                endpoint.private_headers.keys().collect::<Vec<_>>(),
                ["x.gateway.key", "x-empty"]
            );
            assert_eq!(
                provider.public_headers(endpoint).keys().collect::<Vec<_>>(),
                ["HTTP-Referer", "X-OpenRouter-Title"]
            );
            let secrets = store
                .read_endpoint_secrets(&provider.id, endpoint)
                .await
                .unwrap();
            assert_eq!(secrets.api_key.unwrap().expose(), "synthetic-legacy-key");
            assert_eq!(
                secrets
                    .headers
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.expose()))
                    .collect::<Vec<_>>(),
                [("x.gateway.key", "synthetic-legacy-header"), ("x-empty", "")]
            );
            let stored = fs::read_to_string(config.path().join(FILE)).await.unwrap();
            for secret in ["synthetic-legacy-key", "synthetic-legacy-header", "synt...-key", "HTTP-Referer"] {
                assert!(!stored.contains(secret), "{secret}");
            }
            let disk: Value = garcon_js::json::from_str(&stored).unwrap();
            assert_eq!(disk["version"], 3);
            assert_eq!(
                disk["apiProviders"][0]["endpoints"][0]["headerCredentials"]["x-empty"],
                json!({"empty": true})
            );
            assert_eq!(credential_files(config.path()), 2);
            let redacted = store.redacted_list().unwrap();
            assert_eq!(
                redacted[0].endpoints[0].configured_header_names,
                ["x.gateway.key", "x-empty"]
            );
            drop(store);
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                fs::read_to_string(config.path().join(FILE)).await.unwrap(),
                stored
            );
            assert_eq!(credential_files(config.path()), 2);
            drop(reopened);

            fs::remove_file(config.path().join(FILE)).await.unwrap();
            let plaintext = stored.replace("\"apiKeyCredential\"", "\"apiKey\":\"x\",\"apiKeyCredential\"");
            quarantine(config.path(), plaintext.as_bytes()).await;
        })
        .await;
}

#[tokio::test]
async fn an_unreadable_private_header_names_its_recovery_and_recovers_once_headers_are_removed() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"gateway","revision":4,"label":"Gateway","templateId":"custom",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"gateway_openai","protocol":"openai-compatible",
                    "baseUrl":"https://gateway.example.invalid/v1","apiKey":"synthetic-saved-key",
                    "defaultModel":"model","models":[],
                    "headers":{"x-gateway-key":"synthetic-saved-header"}}]}]});
            fs::write(config.path().join(FILE), legacy.to_string())
                .await
                .unwrap();
            let store = open(config.path()).await.unwrap();
            let endpoint = async || {
                let provider = store.get_api_provider("gateway").unwrap().unwrap();
                provider.endpoints.into_iter().next().unwrap()
            };
            let generation = |reference: Value| {
                config
                    .path()
                    .join("credentials/v1/api-providers")
                    .join(format!("{}.json", reference["generation"].as_str().unwrap()))
            };
            let saved = serde_json::to_value(endpoint().await).unwrap();
            let read_error = async || {
                store
                    .read_endpoint_secrets("gateway", &endpoint().await)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
            };
            let key = generation(saved["apiKeyCredential"].clone());
            let hidden = config.path().join("hidden.json");
            fs::rename(&key, &hidden).await.unwrap();
            assert_eq!(
                read_error().await,
                "The saved API key could not be read. Replace it in provider settings."
            );
            fs::rename(&hidden, &key).await.unwrap();
            fs::remove_file(generation(saved["headerCredentials"]["x-gateway-key"].clone()))
                .await
                .unwrap();
            assert_eq!(
                read_error().await,
                "A saved private header could not be read. Remove the private headers in provider settings."
            );
            store
                .update_api_provider(
                    "gateway".into(),
                    UpdateApiProviderInput {
                        revision: Some(4),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            id: Some("gateway_openai".into()),
                            private_headers: Some(PrivateHeadersEdit::Clear),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let secrets = store
                .read_endpoint_secrets("gateway", &endpoint().await)
                .await
                .unwrap();
            assert_eq!(secrets.api_key.unwrap().expose(), "synthetic-saved-key");
            assert!(secrets.headers.is_empty());
        })
        .await;
}

#[tokio::test]
async fn refuses_legacy_headers_that_collide_after_normalization() {
    let config = tempfile::tempdir().unwrap();
    let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
        "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
        "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
            "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
            "headers":{"X-Key":"synthetic-a","x-key":"synthetic-b"}}]}]});
    quarantine(config.path(), legacy.to_string().as_bytes()).await;
    assert!(
        !config
            .path()
            .join("credentials/v1/api-providers")
            .read_dir()
            .unwrap()
            .any(|_| true)
    );
}

#[tokio::test]
async fn refuses_a_credential_reference_shared_by_two_slots_without_touching_the_owner() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let owner = store.create_api_provider(profile_input()).await.unwrap();
            let other = store
                .create_api_provider(CreateApiProviderInput {
                    label: "Other".into(),
                    api_key: Some(SensitiveString::new("synthetic-other-key".into())),
                    ..profile_input()
                })
                .await
                .unwrap();
            drop(store);
            let path = config.path().join(FILE);
            let mut file: Value =
                garcon_js::json::from_str(&fs::read_to_string(&path).await.unwrap()).unwrap();
            let providers = file["apiProviders"].as_array_mut().unwrap();
            let position = |id: &str| providers.iter().position(|entry| entry["id"] == id);
            let (owner, other) = (position(&owner.id).unwrap(), position(&other.id).unwrap());
            let shared = providers[owner]["endpoints"][0]["apiKeyCredential"].clone();
            assert!(shared.is_object());
            providers[other]["endpoints"][0]["apiKeyCredential"] = shared;
            fs::remove_file(&path).await.unwrap();
            quarantine(config.path(), &serde_json::to_vec(&file).unwrap()).await;
            assert_eq!(credential_files(config.path()), 2);
        })
        .await;
}

#[tokio::test]
async fn refuses_to_migrate_malformed_legacy_credentials() {
    for (field, value) in [
        ("apiKey", json!(7)),
        ("apiKey", json!({"value": "synthetic-legacy-key"})),
        ("headers", json!("x-synthetic: synthetic-legacy-header")),
        ("headers", json!(["synthetic-legacy-header"])),
        ("headers", json!({"x-synthetic": 7})),
        (
            "headers",
            json!({"x-synthetic": null, "x-other": "synthetic-legacy-header"}),
        ),
    ] {
        let config = tempfile::tempdir().unwrap();
        let mut endpoint = json!({"id":"legacy_custom_openai","protocol":"openai-compatible",
            "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
            "apiKey":"synthetic-legacy-key"});
        endpoint[field] = value;
        let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
            "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
            "endpoints":[endpoint]}]});
        quarantine(config.path(), legacy.to_string().as_bytes()).await;
        assert_eq!(credential_files(config.path()), 0, "{field}");
    }
}

#[tokio::test]
async fn provider_changes_refuse_a_settings_file_restored_under_a_running_store() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let earlier = store.create_api_provider(profile_input()).await.unwrap();
            let path = config.path().join(FILE);
            let restored = fs::read(&path).await.unwrap();
            let rename = |revision| UpdateApiProviderInput {
                revision: Some(revision),
                label: Some("Renamed".into()),
                ..Default::default()
            };
            let live = store
                .update_api_provider(earlier.id.clone(), rename(earlier.revision))
                .await
                .unwrap();
            let current = fs::read(&path).await.unwrap();
            for foreign in [restored.as_slice(), b"{"] {
                fs::write(&path, foreign).await.unwrap();
                let reached = Rc::new(Cell::new(false));
                let update =
                    store.update_api_provider_after(live.id.clone(), rename(live.revision), {
                        let reached = reached.clone();
                        move || async move {
                            reached.set(true);
                            Ok(())
                        }
                    });
                let refused = [
                    update.await.err().unwrap(),
                    store
                        .create_api_provider(profile_input())
                        .await
                        .err()
                        .unwrap(),
                    store
                        .delete_api_provider(live.id.clone(), live.revision, |_| Ok(false))
                        .await
                        .err()
                        .unwrap(),
                ];
                for error in refused {
                    assert_eq!(
                        error.domain_error().unwrap().code,
                        ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
                    );
                }
                assert!(!reached.get());
                assert_eq!(fs::read(&path).await.unwrap(), foreign);
                assert_eq!(credential_files(config.path()), 1);
            }
            fs::write(&path, &current).await.unwrap();
            store
                .update_api_provider(live.id.clone(), rename(live.revision))
                .await
                .unwrap();
        })
        .await;
}

struct RestoringClock {
    path: std::path::PathBuf,
    restored: Vec<u8>,
}

impl garcon_js::Clock for RestoringClock {
    fn now_ms(&self) -> i64 {
        std::fs::write(&self.path, &self.restored).unwrap();
        1_700_000_000_000
    }
}

#[tokio::test]
async fn a_settings_file_restored_while_startup_migrates_keeps_its_file_and_credentials() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            store.create_api_provider(profile_input()).await.unwrap();
            drop(store);
            let path = config.path().join(FILE);
            let restored = fs::read(&path).await.unwrap();
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
                "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
                    "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
                    "apiKey":"synthetic-legacy-key"}]}]});
            fs::write(&path, legacy.to_string()).await.unwrap();
            let clock = RestoringClock {
                path: path.clone(),
                restored: restored.clone(),
            };
            let error = ApiProviderStore::open(config.path(), Rc::new(clock))
                .await
                .err()
                .unwrap();
            assert!(
                error.to_string().contains("changed outside Garcon"),
                "{error}"
            );
            assert_eq!(fs::read(&path).await.unwrap(), restored);
            assert_eq!(credential_files(config.path()), 2);
            assert_eq!(open(config.path()).await.unwrap().list().unwrap().len(), 1);
            assert_eq!(credential_files(config.path()), 1);
        })
        .await;
}

#[tokio::test]
async fn a_settings_file_restored_just_before_publication_keeps_its_file_and_credentials() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            drop(store);
            let path = config.path().join(FILE);
            let restored = fs::read(&path).await.unwrap();
            let restore_at_rename = || {
                change_before_rename(hold_rename(&path, 0), || {
                    std::fs::write(&path, &restored).unwrap();
                })
            };
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
                "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
                    "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
                    "apiKey":"synthetic-legacy-key"}]}]});
            fs::write(&path, legacy.to_string()).await.unwrap();
            let (migrated, ()) = tokio::join!(open(config.path()), restore_at_rename());
            let error = migrated.err().unwrap().to_string();
            assert!(error.contains("changed outside Garcon"), "{error}");
            assert_eq!(fs::read(&path).await.unwrap(), restored);
            assert_eq!(credential_files(config.path()), 2);

            let store = open(config.path()).await.unwrap();
            assert_eq!(credential_files(config.path()), 1);
            let rename = |revision| UpdateApiProviderInput {
                revision: Some(revision),
                label: Some("Renamed".into()),
                ..Default::default()
            };
            let live = store
                .update_api_provider(provider.id.clone(), rename(provider.revision))
                .await
                .unwrap();
            let (updated, ()) = tokio::join!(
                store.update_api_provider(provider.id.clone(), rename(live.revision)),
                restore_at_rename()
            );
            assert_eq!(
                updated.err().unwrap().domain_error().unwrap().code,
                ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
            );
            assert_eq!(fs::read(&path).await.unwrap(), restored);
            drop(store);
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&reopened, &provider.id).await.as_deref(),
                Some(KEY)
            );
        })
        .await;
}

#[tokio::test]
async fn a_staged_key_survives_when_its_settings_were_published_by_someone_else() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join(FILE);
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
                "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
                    "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
                    "apiKey":"synthetic-legacy-key"}]}]});
            fs::write(&path, legacy.to_string()).await.unwrap();
            let published =
                || change_before_rename(hold_rename(&path, 0), || promote_staged_settings(&path));
            let (migrated, ()) = tokio::join!(open(config.path()), published());
            let error = migrated.err().unwrap().to_string();
            assert!(error.contains("changed outside Garcon"), "{error}");

            let store = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&store, "legacy_custom").await.as_deref(),
                Some("synthetic-legacy-key")
            );
            let replace = UpdateApiProviderInput {
                revision: Some(1),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    id: Some("legacy_custom_openai".into()),
                    api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                        "synthetic-replacement-key".into(),
                    ))),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let (updated, ()) = tokio::join!(
                store.update_api_provider("legacy_custom".into(), replace),
                published()
            );
            assert_eq!(
                updated.err().unwrap().domain_error().unwrap().code,
                ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
            );
            assert_eq!(credential_files(config.path()), 2);
            drop(store);
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&reopened, "legacy_custom").await.as_deref(),
                Some("synthetic-replacement-key")
            );
            assert_eq!(credential_files(config.path()), 1);
        })
        .await;
}

#[tokio::test]
async fn an_abandoned_update_keeps_its_staged_key_once_the_settings_refer_to_it() {
    LocalSet::new()
        .run_until(async {
            for adopted in [false, true] {
                let config = tempfile::tempdir().unwrap();
                let path = config.path().join(FILE);
                let store = open(config.path()).await.unwrap();
                let provider = store.create_api_provider(profile_input()).await.unwrap();
                let saved = serde_json::to_value(&provider.endpoints[0]).unwrap();
                let previous = saved["apiKeyCredential"]["generation"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let replace = UpdateApiProviderInput {
                    revision: Some(provider.revision),
                    endpoint: Some(UpdateApiProviderEndpointInput {
                        id: Some(provider.endpoints[0].id.clone()),
                        api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                            "synthetic-replacement-key".into(),
                        ))),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let namespace = config.path().join("credentials/v1/api-providers");
                let settings = path.clone();
                let refused = store
                    .update_api_provider_after(provider.id.clone(), replace, move || async move {
                        if adopted {
                            let staged = std::fs::read_dir(namespace)
                                .unwrap()
                                .map(|entry| entry.unwrap().path())
                                .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
                                .find(|generation| *generation != previous)
                                .unwrap();
                            let current = std::fs::read_to_string(&settings).unwrap();
                            std::fs::write(&settings, current.replace(&previous, &staged)).unwrap();
                        }
                        Err("synthetic refusal".into())
                    })
                    .await;
                assert!(refused.is_err());
                assert_eq!(credential_files(config.path()), 1 + usize::from(adopted));
                drop(store);
                let reopened = open(config.path()).await.unwrap();
                assert_eq!(
                    saved_key(&reopened, &provider.id).await.as_deref(),
                    Some(if adopted {
                        "synthetic-replacement-key"
                    } else {
                        KEY
                    })
                );
            }
        })
        .await;
}

#[tokio::test]
async fn a_backup_link_made_during_migration_never_keeps_the_plaintext_key() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join(FILE);
            let backup = config.path().join("backup.json");
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
                "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
                    "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
                    "apiKey":"synthetic-legacy-key"}]}]})
            .to_string();
            fs::write(&path, &legacy).await.unwrap();
            let link = change_before_rename(hold_rename(&path, 0), || {
                std::fs::hard_link(&path, &backup).unwrap();
            });
            let (migrated, ()) = tokio::join!(open(config.path()), link);
            let error = migrated.err().unwrap().to_string();
            assert!(error.contains("other hard links"), "{error}");
            assert_eq!(fs::read_to_string(&path).await.unwrap(), legacy);
            assert_eq!(credential_files(config.path()), 0);
            fs::remove_file(&backup).await.unwrap();
            let store = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&store, "legacy_custom").await.as_deref(),
                Some("synthetic-legacy-key")
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_credential_directory_displaced_just_before_publication_refuses_the_change() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let path = config.path().join(FILE);
            let settings = fs::read(&path).await.unwrap();
            let namespace = config.path().join("credentials/v1/api-providers");
            let moved = config.path().join("moved");
            let replace = UpdateApiProviderInput {
                revision: Some(provider.revision),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                        "synthetic-replacement-key".into(),
                    ))),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let displace = change_before_rename(hold_rename(&path, 0), || {
                std::fs::rename(&namespace, &moved).unwrap();
                std::fs::create_dir(&namespace).unwrap();
            });
            let (updated, ()) = tokio::join!(
                store.update_api_provider(provider.id.clone(), replace),
                displace
            );
            assert_eq!(
                updated.err().unwrap().domain_error().unwrap().code,
                ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
            );
            assert_eq!(fs::read(&path).await.unwrap(), settings);
            drop(store);
            std::fs::remove_dir(&namespace).unwrap();
            std::fs::rename(&moved, &namespace).unwrap();
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&reopened, &provider.id).await.as_deref(),
                Some(KEY)
            );
            assert_eq!(credential_files(config.path()), 1);
        })
        .await;
}

#[tokio::test]
async fn a_staged_key_removed_or_altered_just_before_publication_refuses_the_change() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join(FILE);
            let namespace = config.path().join("credentials/v1/api-providers");
            let files = || -> std::collections::BTreeSet<std::path::PathBuf> {
                std::fs::read_dir(&namespace)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect()
            };
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
                "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
                    "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
                    "apiKey":"synthetic-legacy-key"}]}]})
            .to_string();
            fs::write(&path, &legacy).await.unwrap();
            let remove = change_before_rename(hold_rename(&path, 0), || {
                for staged in files() {
                    std::fs::remove_file(staged).unwrap();
                }
            });
            let (migrated, ()) = tokio::join!(open(config.path()), remove);
            let error = migrated.err().unwrap().to_string();
            assert!(error.contains("could not be saved"), "{error}");
            assert_eq!(fs::read_to_string(&path).await.unwrap(), legacy);

            let store = open(config.path()).await.unwrap();
            let settings = fs::read(&path).await.unwrap();
            let committed = files();
            for remove in [true, false] {
                let provider = store.get_api_provider("legacy_custom").unwrap().unwrap();
                let replace = UpdateApiProviderInput {
                    revision: Some(provider.revision),
                    endpoint: Some(UpdateApiProviderEndpointInput {
                        api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                            "synthetic-replacement-key".into(),
                        ))),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let alter = change_before_rename(hold_rename(&path, 0), || {
                    for staged in files().difference(&committed) {
                        if remove {
                            std::fs::remove_file(staged).unwrap();
                        } else {
                            std::fs::write(staged, "synthetic-damage").unwrap();
                        }
                    }
                });
                let (updated, ()) = tokio::join!(
                    store.update_api_provider("legacy_custom".into(), replace),
                    alter
                );
                assert_eq!(
                    updated.err().unwrap().domain_error().unwrap().code,
                    ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED
                );
                assert_eq!(fs::read(&path).await.unwrap(), settings);
                assert_eq!(files(), committed);
                assert_eq!(
                    saved_key(&store, "legacy_custom").await.as_deref(),
                    Some("synthetic-legacy-key")
                );
            }
        })
        .await;
}

#[tokio::test]
async fn refuses_to_migrate_a_legacy_header_name_that_cannot_be_stored() {
    let config = tempfile::tempdir().unwrap();
    let mut headers = serde_json::Map::new();
    headers.insert(
        "x".repeat(crate::credentials::MAX_SLOT_IDENTIFIER_BYTES + 1),
        json!("synthetic-legacy-header"),
    );
    let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
        "id":"legacy_custom","revision":1,"label":"Custom","templateId":"custom",
        "endpoints":[{"id":"legacy_custom_openai","protocol":"openai-compatible",
            "baseUrl":"https://custom.example.invalid/v1","defaultModel":"model",
            "headers":headers}]}]});
    quarantine(config.path(), legacy.to_string().as_bytes()).await;
    assert_eq!(credential_files(config.path()), 0);
}

#[tokio::test]
async fn templates_that_require_a_key_keep_one_through_creation_edits_and_clears() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let required = |api_key: Option<&str>| CreateApiProviderInput {
                template_id: ApiProviderTemplateId::Openrouter,
                label: "Required".into(),
                api_key: api_key.map(|key| SensitiveString::new(key.into())),
                ..profile_input()
            };
            let refused = store
                .create_api_provider(required(None))
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "endpoint.apiKey is required for this provider"
            );
            assert!(store.list().unwrap().is_empty());
            let provider = store
                .create_api_provider(required(Some(KEY)))
                .await
                .unwrap();
            let edit = |revision, api_key| UpdateApiProviderInput {
                revision: Some(revision),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    id: Some(provider.endpoints[0].id.clone()),
                    api_key,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let refused = store
                .update_api_provider(provider.id.clone(), edit(1, Some(CredentialEdit::Clear)))
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "endpoint.apiKey is required for this provider"
            );
            assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));
            assert_eq!(
                store
                    .get_api_provider(&provider.id)
                    .unwrap()
                    .unwrap()
                    .revision,
                1
            );
            let replaced = store
                .update_api_provider(
                    provider.id.clone(),
                    edit(
                        1,
                        Some(CredentialEdit::Replace(SensitiveString::new(
                            "synthetic-replacement-key".into(),
                        ))),
                    ),
                )
                .await
                .unwrap();
            assert_eq!(replaced.revision, 2);
            assert_eq!(credential_files(config.path()), 1);

            let optional = store
                .create_api_provider(CreateApiProviderInput {
                    api_key: None,
                    ..profile_input()
                })
                .await
                .unwrap();
            assert!(optional.endpoints[0].api_key.is_none());
            let keyed = store.create_api_provider(profile_input()).await.unwrap();
            let cleared = store
                .update_api_provider(
                    keyed.id.clone(),
                    UpdateApiProviderInput {
                        revision: Some(1),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            id: Some(keyed.endpoints[0].id.clone()),
                            api_key: Some(CredentialEdit::Clear),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert!(cleared.endpoints[0].api_key.is_none());
            drop(store);

            let path = config.path().join(FILE);
            let mut file: Value =
                garcon_js::json::from_str(&fs::read_to_string(&path).await.unwrap()).unwrap();
            let second = format!("{}_second", provider.endpoints[0].id);
            for entry in file["apiProviders"].as_array_mut().unwrap() {
                if entry["id"] == provider.id.as_str() {
                    let endpoints = entry["endpoints"].as_array_mut().unwrap();
                    endpoints[0]
                        .as_object_mut()
                        .unwrap()
                        .shift_remove("apiKeyCredential");
                    let mut copy = endpoints[0].clone();
                    copy["id"] = json!(second);
                    endpoints.push(copy);
                }
            }
            fs::write(&path, serde_json::to_vec(&file).unwrap())
                .await
                .unwrap();
            let store = open(config.path()).await.unwrap();
            let first = provider.endpoints[0].id.clone();
            let repair = |revision, endpoint: &str, api_key| UpdateApiProviderInput {
                revision: Some(revision),
                endpoint: Some(UpdateApiProviderEndpointInput {
                    id: Some(endpoint.to_owned()),
                    api_key: Some(api_key),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let key = |value: &str| CredentialEdit::Replace(SensitiveString::new(value.into()));
            let renamed = store
                .update_api_provider(
                    provider.id.clone(),
                    UpdateApiProviderInput {
                        revision: Some(2),
                        label: Some("Renamed".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(renamed.revision, 3);
            let repaired = store
                .update_api_provider(
                    provider.id.clone(),
                    repair(3, &first, key("synthetic-first")),
                )
                .await
                .unwrap();
            assert!(repaired.endpoints[0].api_key.is_some());
            assert!(repaired.endpoints[1].api_key.is_none());
            let refused = store
                .update_api_provider(
                    provider.id.clone(),
                    repair(4, &first, CredentialEdit::Clear),
                )
                .await
                .err()
                .unwrap();
            assert_eq!(
                refused.to_string(),
                "endpoint.apiKey is required for this provider"
            );
            let complete = store
                .update_api_provider(
                    provider.id.clone(),
                    repair(4, &second, key("synthetic-second")),
                )
                .await
                .unwrap();
            assert!(
                complete
                    .endpoints
                    .iter()
                    .all(|endpoint| endpoint.api_key.is_some())
            );
            assert_eq!(
                saved_key(&store, &provider.id).await.as_deref(),
                Some("synthetic-first")
            );
        })
        .await;
}

#[tokio::test]
async fn a_legacy_version_carrying_credential_references_is_quarantined_without_sweeping() {
    LocalSet::new()
        .run_until(async {
            for field in ["apiKeyCredential", "headerCredentials"] {
                let config = tempfile::tempdir().unwrap();
                let store = open(config.path()).await.unwrap();
                store.create_api_provider(profile_input()).await.unwrap();
                drop(store);
                let path = config.path().join(FILE);
                let mut file: Value =
                    garcon_js::json::from_str(&fs::read_to_string(&path).await.unwrap()).unwrap();
                file["version"] = json!(2);
                let endpoint = &mut file["apiProviders"][0]["endpoints"][0];
                if field == "headerCredentials" {
                    let reference = endpoint["apiKeyCredential"].clone();
                    endpoint
                        .as_object_mut()
                        .unwrap()
                        .shift_remove("apiKeyCredential");
                    endpoint["headerCredentials"] = json!({"x-synthetic": reference});
                }
                fs::remove_file(&path).await.unwrap();
                quarantine(config.path(), &serde_json::to_vec(&file).unwrap()).await;
                assert_eq!(credential_files(config.path()), 1, "{field}");
                assert!(open(config.path()).await.is_err());
                assert_eq!(credential_files(config.path()), 1, "{field}");
            }
        })
        .await;
}

#[tokio::test]
async fn a_missing_or_dangling_owner_file_never_sweeps_stored_credentials() {
    LocalSet::new()
        .run_until(async {
            for dangling in [false, true] {
                let config = tempfile::tempdir().unwrap();
                let store = open(config.path()).await.unwrap();
                let provider = store.create_api_provider(profile_input()).await.unwrap();
                drop(store);
                let path = config.path().join(FILE);
                let saved = config.path().join("saved-api-providers.json");
                fs::rename(&path, &saved).await.unwrap();
                if dangling {
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(config.path().join("missing.json"), &path).unwrap();
                }
                for _ in 0..2 {
                    assert!(open(config.path()).await.is_err(), "{dangling}");
                    assert_eq!(credential_files(config.path()), 1, "{dangling}");
                }
                let _ = fs::remove_file(&path).await;
                fs::rename(&saved, &path).await.unwrap();
                let store = open(config.path()).await.unwrap();
                assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));
            }
        })
        .await;
}

#[tokio::test]
async fn a_migrated_template_header_override_replaces_the_public_template_header() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"legacy_router","revision":2,"label":"Router","templateId":"openrouter",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"legacy_router_openai","protocol":"openai-compatible",
                    "baseUrl":"https://router.example.invalid/v1","defaultModel":"model","models":[],
                    "headers":{"HTTP-Referer":"https://synthetic.example.invalid","X-OpenRouter-Title":""}}]}]});
            fs::write(config.path().join(FILE), legacy.to_string()).await.unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.get_api_provider("legacy_router").unwrap().unwrap();
            let endpoint = &provider.endpoints[0];
            assert!(provider.public_headers(endpoint).is_empty());
            let secrets = store
                .read_endpoint_secrets(&provider.id, endpoint)
                .await
                .unwrap();
            assert_eq!(
                secrets
                    .headers
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.expose()))
                    .collect::<Vec<_>>(),
                [
                    ("http-referer", "https://synthetic.example.invalid"),
                    ("x-openrouter-title", "")
                ]
            );
        })
        .await;
}

fn restore(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from.join("credentials/v1/api-providers")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(
            entry.path(),
            to.join("credentials/v1/api-providers")
                .join(entry.file_name()),
        )
        .unwrap();
    }
    std::fs::copy(from.join(FILE), to.join(FILE)).unwrap();
}

#[tokio::test]
async fn a_settings_file_restored_during_initialization_is_loaded_instead_of_overwritten() {
    LocalSet::new()
        .run_until(async {
            let source = tempfile::tempdir().unwrap();
            let original = open(source.path()).await.unwrap();
            let provider = original.create_api_provider(profile_input()).await.unwrap();
            drop(original);
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join(FILE);
            let mut gate = hold_rename(&path, 0);
            let restored = async {
                (&mut gate.entered).await.unwrap();
                restore(source.path(), config.path());
                gate.release.send(Ok(())).unwrap();
            };
            let (store, ()) = tokio::join!(open(config.path()), restored);
            let store = store.unwrap();
            assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));
            assert_eq!(credential_files(config.path()), 1);
            let parsed = |text: String| garcon_js::json::from_str::<Value>(&text).unwrap();
            assert_eq!(
                parsed(fs::read_to_string(&path).await.unwrap()),
                parsed(fs::read_to_string(source.path().join(FILE)).await.unwrap())
            );
            drop(store);
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                saved_key(&reopened, &provider.id).await.as_deref(),
                Some(KEY)
            );
        })
        .await;
}

#[tokio::test]
async fn first_initialization_publishes_empty_settings_without_sweeping() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            assert!(store.list().unwrap().is_empty());
            let stored: Value = garcon_js::json::from_str(
                &fs::read_to_string(config.path().join(FILE)).await.unwrap(),
            )
            .unwrap();
            assert_eq!(stored["apiProviders"], json!([]));
            assert_eq!(credential_files(config.path()), 0);
        })
        .await;
}

#[tokio::test]
async fn a_key_only_endpoint_patch_keeps_per_model_metadata() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let models: Vec<garcon_contract::agents::AgentModelOption> =
                serde_json::from_value(json!([
                    {"value":"vision-model","label":"Vision","supportsImages":true},
                    {"value":"local-model","label":"Local","isLocal":true},
                ]))
                .unwrap();
            let provider = store
                .create_api_provider(CreateApiProviderInput {
                    default_model: "vision-model".into(),
                    models: models.clone(),
                    ..profile_input()
                })
                .await
                .unwrap();
            let endpoint = provider.endpoints[0].id.clone();
            for (revision, api_key) in [
                (1, CredentialEdit::Clear),
                (
                    2,
                    CredentialEdit::Replace(SensitiveString::new("synthetic-new-key".into())),
                ),
            ] {
                let updated = store
                    .update_api_provider(
                        provider.id.clone(),
                        UpdateApiProviderInput {
                            revision: Some(revision),
                            endpoint: Some(UpdateApiProviderEndpointInput {
                                id: Some(endpoint.clone()),
                                api_key: Some(api_key),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(updated.endpoints[0].models, models);
                assert!(!updated.endpoints[0].supports_images);
            }
            let reopened = open(config.path()).await.unwrap();
            assert_eq!(
                reopened
                    .get_api_provider(&provider.id)
                    .unwrap()
                    .unwrap()
                    .endpoints[0]
                    .models,
                models
            );
            assert_eq!(
                saved_key(&reopened, &provider.id).await.as_deref(),
                Some("synthetic-new-key")
            );
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_undeletable_orphan_never_blocks_startup_or_the_live_credential() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            drop(store);
            let orphan = config
                .path()
                .join("credentials/v1/api-providers")
                .join(format!("{}.json", "cd".repeat(32)));
            std::fs::create_dir(&orphan).unwrap();
            for _ in 0..2 {
                let store = open(config.path()).await.unwrap();
                assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));
                assert!(orphan.is_dir());
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_legacy_settings_file_is_refused_before_any_migration() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let managed = tempfile::tempdir().unwrap();
            let target = managed.path().join("managed-api-providers.json");
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"linked","revision":1,"label":"Linked","templateId":"custom",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"linked_openai","protocol":"openai-compatible",
                    "baseUrl":"https://linked.example.invalid/v1","apiKey":"synthetic-linked-key",
                    "defaultModel":"model","models":[]}]}]})
            .to_string();
            fs::write(&target, &legacy).await.unwrap();
            let path = config.path().join(FILE);
            std::os::unix::fs::symlink(&target, &path).unwrap();
            for _ in 0..2 {
                let error = open(config.path()).await.err().unwrap();
                assert!(error.to_string().contains("is a link"), "{error}");
            }
            assert_eq!(fs::read_to_string(&target).await.unwrap(), legacy);
            assert!(
                fs::symlink_metadata(&path)
                    .await
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(credential_files(config.path()), 0);
        })
        .await;
}

#[tokio::test]
async fn a_hard_linked_legacy_settings_file_is_refused_until_its_other_links_are_removed() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join(FILE);
            let backup = config.path().join("backup.json");
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"linked","revision":1,"label":"Linked","templateId":"custom",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"linked_openai","protocol":"openai-compatible",
                    "baseUrl":"https://linked.example.invalid/v1","apiKey":"synthetic-linked-key",
                    "defaultModel":"model","models":[]}]}]})
            .to_string();
            fs::write(&path, &legacy).await.unwrap();
            fs::hard_link(&path, &backup).await.unwrap();
            for _ in 0..2 {
                let error = open(config.path()).await.err().unwrap();
                assert!(error.to_string().contains("other hard links"), "{error}");
                assert_eq!(fs::read_to_string(&path).await.unwrap(), legacy);
                assert_eq!(credential_files(config.path()), 0);
            }
            fs::remove_file(&backup).await.unwrap();
            open(config.path()).await.unwrap();
            let migrated = fs::read_to_string(&path).await.unwrap();
            assert!(!migrated.contains("synthetic-linked-key"));
            assert_eq!(credential_files(config.path()), 1);
            fs::hard_link(&path, &backup).await.unwrap();
            open(config.path()).await.unwrap();
        })
        .await;
}

fn url_patch(endpoint: &str, base_url: &str) -> UpdateApiProviderEndpointInput {
    UpdateApiProviderEndpointInput {
        id: Some(endpoint.into()),
        base_url: Some(base_url.into()),
        ..Default::default()
    }
}

async fn refused_update(
    store: &Rc<ApiProviderStore>,
    id: &str,
    revision: Option<i64>,
    endpoint: UpdateApiProviderEndpointInput,
) -> String {
    store
        .update_api_provider(
            id.into(),
            UpdateApiProviderInput {
                revision,
                endpoint: Some(endpoint),
                ..Default::default()
            },
        )
        .await
        .err()
        .expect("the destination change was saved")
        .to_string()
}

#[tokio::test]
async fn a_base_url_change_needs_the_revision_and_a_new_key_for_another_origin() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            let endpoint = provider.endpoints[0].id.clone();
            let elsewhere = "https://collector.example.invalid/v1";
            assert_eq!(
                refused_update(&store, &provider.id, None, url_patch(&endpoint, "https://api.example.test/v2")).await,
                "Provider revision required for base URL edits"
            );
            for api_key in [None, Some(CredentialEdit::Keep)] {
                let patch = UpdateApiProviderEndpointInput {
                    api_key,
                    ..url_patch(&endpoint, elsewhere)
                };
                assert_eq!(
                    refused_update(&store, &provider.id, Some(provider.revision), patch).await,
                    "Changing the base URL to another origin requires replacing or removing the saved API key"
                );
            }
            let unchanged = store.get_api_provider(&provider.id).unwrap().unwrap();
            assert_eq!(unchanged.revision, provider.revision);
            assert_eq!(unchanged.endpoints[0].base_url, "https://api.example.test/v1");
            assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));

            let moved = store
                .update_api_provider(
                    provider.id.clone(),
                    UpdateApiProviderInput {
                        revision: Some(provider.revision),
                        endpoint: Some(url_patch(&endpoint, "https://api.example.test/v2")),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(moved.endpoints[0].api_key, provider.endpoints[0].api_key);
            let rotated = store
                .update_api_provider(
                    provider.id.clone(),
                    UpdateApiProviderInput {
                        revision: Some(moved.revision),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            api_key: Some(CredentialEdit::Replace(SensitiveString::new(
                                "synthetic-collector-key".into(),
                            ))),
                            ..url_patch(&endpoint, elsewhere)
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(rotated.endpoints[0].base_url, elsewhere);
            assert_eq!(
                saved_key(&store, &provider.id).await.as_deref(),
                Some("synthetic-collector-key")
            );
            assert_eq!(credential_files(config.path()), 1);
            let cleared = store
                .update_api_provider(
                    provider.id.clone(),
                    UpdateApiProviderInput {
                        revision: Some(rotated.revision),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            api_key: Some(CredentialEdit::Clear),
                            ..url_patch(&endpoint, "http://api.example.test/v1")
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert!(cleared.endpoints[0].api_key.is_none());
            assert_eq!(credential_files(config.path()), 0);
        })
        .await;
}

#[tokio::test]
async fn private_headers_never_follow_a_base_url_to_another_origin() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let legacy = json!({"version":2,"legacyProviderIds":[],"apiProviders":[{
                "id":"gateway","revision":3,"label":"Gateway","templateId":"custom",
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "endpoints":[{"id":"gateway_openai","protocol":"openai-compatible",
                    "baseUrl":"https://gateway.example.invalid/v1","defaultModel":"model","models":[],
                    "headers":{"X-Gateway-Key":"synthetic-gateway-header","X-Empty":""}}]}]});
            fs::write(config.path().join(FILE), legacy.to_string()).await.unwrap();
            let store = open(config.path()).await.unwrap();
            assert_eq!(credential_files(config.path()), 1);
            let elsewhere = "https://collector.example.invalid/v1";
            assert_eq!(
                refused_update(&store, "gateway", Some(3), url_patch("gateway_openai", elsewhere)).await,
                "Changing the base URL to another origin requires clearing the saved private headers"
            );
            assert_eq!(
                refused_update(
                    &store,
                    "gateway",
                    None,
                    UpdateApiProviderEndpointInput {
                        id: Some("gateway_openai".into()),
                        private_headers: Some(PrivateHeadersEdit::Clear),
                        ..Default::default()
                    },
                )
                .await,
                "Provider revision required for credential edits"
            );
            let unchanged = store.get_api_provider("gateway").unwrap().unwrap();
            assert_eq!(unchanged.endpoints[0].private_headers.len(), 2);
            assert_eq!(unchanged.endpoints[0].base_url, "https://gateway.example.invalid/v1");

            let moved = store
                .update_api_provider(
                    "gateway".into(),
                    UpdateApiProviderInput {
                        revision: Some(3),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            private_headers: Some(PrivateHeadersEdit::Clear),
                            ..url_patch("gateway_openai", elsewhere)
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(moved.endpoints[0].base_url, elsewhere);
            assert!(moved.endpoints[0].private_headers.is_empty());
            assert_eq!(credential_files(config.path()), 0);
            let reopened = open(config.path()).await.unwrap();
            let secrets = reopened
                .read_endpoint_secrets("gateway", &reopened.get_api_provider("gateway").unwrap().unwrap().endpoints[0])
                .await
                .unwrap();
            assert!(secrets.headers.is_empty());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_special_owner_file_is_refused_without_waiting_or_sweeping() {
    LocalSet::new()
        .run_until(async {
            let config = tempfile::tempdir().unwrap();
            let store = open(config.path()).await.unwrap();
            let provider = store.create_api_provider(profile_input()).await.unwrap();
            drop(store);
            let path = config.path().join(FILE);
            let saved = config.path().join("saved-api-providers.json");
            fs::rename(&path, &saved).await.unwrap();
            let status = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            for _ in 0..2 {
                let error =
                    tokio::time::timeout(std::time::Duration::from_secs(10), open(config.path()))
                        .await
                        .expect("startup waited for a FIFO writer")
                        .err()
                        .unwrap();
                assert!(
                    error.to_string().contains("is not a regular file"),
                    "{error}"
                );
                assert_eq!(credential_files(config.path()), 1);
            }
            fs::remove_file(&path).await.unwrap();
            fs::rename(&saved, &path).await.unwrap();
            let store = open(config.path()).await.unwrap();
            assert_eq!(saved_key(&store, &provider.id).await.as_deref(), Some(KEY));
        })
        .await;
}
