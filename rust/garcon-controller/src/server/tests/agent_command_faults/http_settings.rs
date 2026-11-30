use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

use super::*;

const PROFILE: &str = "fixture_profile";
const ENDPOINT: &str = "fixture_endpoint";
const ENDPOINT_MODEL: &str = "endpoint-model";

pub(super) fn seed_endpoint(config: &str, workspace: &str) {
    let config = std::path::Path::new(config);
    let workspace = std::path::Path::new(workspace);
    std::fs::create_dir_all(config).unwrap();
    std::fs::create_dir_all(workspace).unwrap();
    std::fs::write(
        workspace.join("workspace-version.json"),
        r#"{"version":10}"#,
    )
    .unwrap();
    std::fs::write(config.join("api-providers.json"),json!({
        "version":2,"legacyProviderIds":[],"apiProviders":[{
            "id":PROFILE,"revision":1,"label":"Synthetic provider","templateId":"custom",
            "createdAt":AT,"updatedAt":AT,"endpoints":[{
                "id":ENDPOINT,"protocol":"openai-compatible","baseUrl":"https://fixture.example.invalid/v1",
                "apiKey":"synthetic-credential","defaultModel":ENDPOINT_MODEL,
                "models":[{"value":ENDPOINT_MODEL,"label":"Synthetic endpoint model"}],"modelDiscovery":"none",
                "capabilities":{"chatCompletions":true,"responses":false},
            }],
        }],
    }).to_string()).unwrap();
    std::fs::write(
        workspace.join("api-provider-assignments.json"),
        json!({
            "version":1,"revision":1,"assignments":{"local":[PROFILE]},
        })
        .to_string(),
    )
    .unwrap();
}

async fn with_native_chat(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

async fn missing(f: &Fixture, suffix: &str, body: Value, field: &str) {
    f.provider.before_configuration.set(Some(Box::new(|_| {
        panic!("invalid input reached the provider")
    })));
    let (status, _, reply) = f.http("PATCH", suffix, body).await;
    assert_eq!(status, 400, "{reply}");
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    assert_eq!(reply["error"], format!("{field} is required"));
    assert!(f.provider.configuration_applies.borrow().is_empty());
}

#[tokio::test]
async fn patch_execution_settings_returns_400_when_chat_id_is_missing() {
    with_native_chat(async |f| {
        missing(
            f,
            "execution-settings",
            json!({"permissionMode":"default"}),
            "chatId",
        )
        .await
    })
    .await;
}

#[tokio::test]
async fn patch_model_returns_400_when_model_is_missing() {
    with_native_chat(async |f| missing(f, "model", json!({"chatId":CHAT}), "model").await).await;
}

#[tokio::test]
async fn patch_execution_settings_normalizes_modes_and_patches_agent_and_registry() {
    with_native_chat(async |f| {
        let (status, _, reply) = f.http("PATCH","execution-settings",json!({
            "chatId":CHAT,"permissionMode":"bogus","thinkingMode":"ultra",
            "expectedAgentOwnershipEpoch":"synthetic-epoch",
            "agentSettingsPatch":{"vendorOption":"focused"},
        })).await;
        assert_eq!(status,200,"{reply}");
        assert_eq!(reply,json!({"success":true,"chatId":CHAT,"permissionMode":"default","thinkingMode":"ultra",
            "agentSettings":{"ownerId":AGENT,"schemaVersion":1,"values":{"vendorOption":"focused"}},
        }));
        let registry = f.controller.chats().registry();
        let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap()).await.unwrap();
        let entry = disk.get_chat(CHAT).unwrap();
        assert_eq!(entry.permission_mode,PermissionMode::Default);
        assert_eq!(entry.thinking_mode,ThinkingMode::Ultra);
        let applies = f.provider.configuration_applies.borrow();
        assert_eq!(applies.len(),1);
        assert!(applies[0].permission_mode_explicit);
        assert_eq!(applies[0].configuration.permission_mode,entry.permission_mode);
        assert_eq!(applies[0].configuration.thinking_mode,entry.thinking_mode);
        assert_eq!(applies[0].configuration.settings,entry.agent_settings_by_id[AGENT]);
    }).await;
}

#[tokio::test]
async fn patch_execution_settings_preserves_manual_bypass_mode() {
    with_native_chat(async |f| {
        let (status, _, reply) = f
            .http(
                "PATCH",
                "execution-settings",
                json!({
                    "chatId":CHAT,"permissionMode":"manualBypass",
                }),
            )
            .await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(reply["permissionMode"], "manualBypass");
        let entry = f.controller.chats().registry().get_chat(CHAT).unwrap();
        assert_eq!(entry.permission_mode, PermissionMode::ManualBypass);
        let applies = f.provider.configuration_applies.borrow();
        assert_eq!(applies.len(), 1);
        assert!(applies[0].permission_mode_explicit);
        assert_eq!(
            applies[0].configuration.permission_mode,
            PermissionMode::ManualBypass
        );
    })
    .await;
}

#[tokio::test]
async fn patch_s_preserves_typed_provider_validation_refusals() {
    with_native_chat(async |f| {
        let registry = f.controller.chats().registry();
        let before = tokio::fs::read(registry.path()).await.unwrap();
        for route in ["model", "execution-settings"] {
            for code in [
                AgentIntegrationErrorCode::INVALID_SETTINGS,
                AgentIntegrationErrorCode::INVALID_ENDPOINT,
            ] {
                f.provider.before_configuration.set(Some(Box::new(move |_| {
                    Err(AgentIntegrationError::new(
                        code,
                        "Synthetic configuration refusal",
                        false,
                        None,
                    )
                    .into())
                })));
                let (status, _, reply) = f
                    .http(
                        "PATCH",
                        route,
                        json!({"chatId":CHAT,
                            "model":MODEL,"thinkingMode":"medium",
                        }),
                    )
                    .await;
                assert_eq!(status, 422, "{reply}");
                assert_eq!(
                    reply,
                    json!({"success":false,"errorCode":code.as_str(),
                    "error":"Synthetic configuration refusal","retryable":false})
                );
                assert_eq!(tokio::fs::read(registry.path()).await.unwrap(), before);
                assert!(f.provider.configuration_applies.borrow().is_empty());
            }
        }
    })
    .await;
}

#[tokio::test]
async fn patch_model_patches_model_selection_metadata() {
    use garcon_contract::api_providers::ApiProtocol;

    LocalSet::new().run_until(async {
        let provider = Rc::new(Provider::default());
        provider.endpoint_fixture.set(true);
        let f = Fixture::open_using(true,provider).await;
        let selected = format!("{ENDPOINT}:{ENDPOINT_MODEL}");
        let (status, _, reply) = f.http("PATCH","model",json!({
            "chatId":CHAT,"model":selected,"apiProviderId":PROFILE,"modelEndpointId":ENDPOINT,
            "modelProtocol":"openai-compatible","expectedAgentOwnershipEpoch":"synthetic-epoch",
        })).await;
        assert_eq!(status,200,"{reply}");
        assert_eq!(reply,json!({"success":true,"chatId":CHAT,"model":selected,
            "apiProviderId":PROFILE,"modelEndpointId":ENDPOINT,"modelProtocol":"openai-compatible",
        }));
        let registry = f.controller.chats().registry();
        let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap()).await.unwrap();
        let entry = disk.get_chat(CHAT).unwrap();
        assert_eq!(entry.model,ENDPOINT_MODEL);
        assert_eq!(entry.api_provider_id.as_deref(),Some(PROFILE));
        assert_eq!(entry.model_endpoint_id.as_deref(),Some(ENDPOINT));
        assert_eq!(entry.model_protocol,Some(ApiProtocol::OpenAiCompatible));
        {
            let validated = f.provider.validated_endpoints.borrow();
            assert_eq!(validated.len(),1);
            let (endpoint, deadline) = &validated[0];
            assert!(deadline.is_some());
            assert_eq!(endpoint.api_provider_id,PROFILE);
            assert_eq!(endpoint.endpoint_id,ENDPOINT);
            assert_eq!(endpoint.model,ENDPOINT_MODEL);
            let applied = f.provider.configuration_applies.borrow();
            assert_eq!(applied.len(),1);
            assert_eq!(applied[0].configuration.endpoint.as_ref(),Some(endpoint));
        }
        f.close().await;
    }).await;
}
