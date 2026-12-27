use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

use super::*;

pub(super) const PROFILE_REVISION: i64 = 1;
pub(super) const PROFILE: &str = "fixture_profile";
pub(super) const ENDPOINT: &str = "fixture_endpoint";
pub(super) const ASTRA: &str = "gpt-6.3-astra";
pub(super) const LITERAL_ASTRA: &str = "fixture_endpoint:gpt-6.3-astra";
pub(super) const ASTRA_ALIAS: &str = "fixture_endpoint:astra-alias";
const ENDPOINT_MODEL: &str = "endpoint-model";

pub(super) fn seed_endpoint(config: &std::path::Path, workspace: &std::path::Path) {
    std::fs::create_dir_all(config).unwrap();
    std::fs::create_dir_all(workspace).unwrap();
    std::fs::write(
        workspace.join("workspace-version.json"),
        r#"{"version":10}"#,
    )
    .unwrap();
    std::fs::write(config.join("api-providers.json"),json!({
        "version":2,"legacyProviderIds":[],"apiProviders":[{
            "id":PROFILE,"revision":PROFILE_REVISION,"label":"Synthetic provider","templateId":"custom",
            "createdAt":AT,"updatedAt":AT,"endpoints":[{
                "id":ENDPOINT,"protocol":"openai-compatible","baseUrl":"https://fixture.example.invalid/v1",
                "apiKey":"synthetic-credential","defaultModel":ENDPOINT_MODEL,
                "models":[
                    {"value":ENDPOINT_MODEL,"label":"Synthetic endpoint model"},
                    {"value":LITERAL_ASTRA,"label":"Synthetic literal model"},
                    {"value":ASTRA,"label":"Synthetic Astra"},
                    {"value":ASTRA_ALIAS,"rawModel":ASTRA,"label":"Synthetic Astra alias"}
                ],"modelDiscovery":"none",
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

pub(super) fn persistent_provider() -> Rc<Provider> {
    let provider = Rc::new(Provider::default());
    provider.endpoint_fixture.set(true);
    provider.persistent_effort.set(true);
    provider
}

fn generation_provider() -> Rc<Provider> {
    let provider = persistent_provider();
    provider.single_query_enabled.set(true);
    provider
}

#[tokio::test]
async fn generation_settings_reject_a_literal_routed_model_with_persistent_effort() {
    use super::http_runs::request_json_at;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(false, generation_provider()).await;
            let route = "/app/settings";
            let mut selection = json!({
                "agentId":AGENT,"model":ASTRA,"apiProviderId":PROFILE,
                "modelEndpointId":ENDPOINT,"modelProtocol":"openai-compatible",
                "thinkingMode":"persistent","enabled":false,
            });
            let patch = |selection: &Value| json!({"ui":{"chatTitle":selection}});
            let (status, saved) =
                request_json_at(&f.controller, "PUT", route, &patch(&selection)).await;
            assert_eq!(status, 200, "{saved}");
            let file = f._root.path().join("workspace/project-settings.json");
            let before = tokio::fs::read(&file).await.unwrap();
            selection["model"] = json!(LITERAL_ASTRA);
            let (status, rejected) =
                request_json_at(&f.controller, "PUT", route, &patch(&selection)).await;
            assert_eq!(status, 422, "{rejected}");
            assert_eq!(rejected["errorCode"], "VALIDATION_FAILED");
            assert!(
                rejected["error"]
                    .as_str()
                    .unwrap()
                    .contains("Persistent reasoning requires")
            );
            assert_eq!(tokio::fs::read(file).await.unwrap(), before);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn generation_settings_answer_an_unexposed_model_with_the_selection_reply() {
    use super::http_runs::request_response_at;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(false, generation_provider()).await;
            let file = f._root.path().join("workspace/project-settings.json");
            let before = tokio::fs::read(&file).await.ok();
            let patch = json!({"ui":{"chatTitle":{
                "agentId":AGENT,"model":"unexposed-model","apiProviderId":PROFILE,
                "modelEndpointId":ENDPOINT,"modelProtocol":"openai-compatible",
                "thinkingMode":"persistent","enabled":false,
            }}});
            let (status, _, body) = request_response_at(
                &f.controller,
                "PUT",
                "/fixture/api/v1/app/settings",
                &patch.to_string(),
            )
            .await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            assert_eq!(tokio::fs::read(&file).await.ok(), before);
            f.close().await;
        })
        .await;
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
async fn a_permission_reset_waits_for_native_provider_admission() {
    LocalSet::new()
        .run_until(async {
            for saved in [PermissionMode::Default, PermissionMode::ManualBypass] {
                let f = Fixture::open(true).await;
                let registry = f.controller.chats().registry();
                registry
                    .update_chat(
                        CHAT,
                        garcon_chats::store::ChatRegistryPatch {
                            permission_mode: Some(saved),
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                let (admitting, before_started) = oneshot::channel();
                let (admit, hold_admission) = oneshot::channel();
                let (admitted, after_started) = oneshot::channel();
                let (finish, hold_terminal) = oneshot::channel();
                f.provider
                    .resume_admission_barrier
                    .set(Some((admitting, hold_admission)));
                f.provider
                    .resume_barrier
                    .set(Some((admitted, hold_terminal)));
                let (status, _, reply) = f.http("POST", "run", json!({
                "chatId":CHAT, "transcriptViewId":f.view.as_str(), "command":"Synthetic input",
                "clientRequestId":"reset-race", "clientMessageId":"reset-input",
            })).await;
                assert_eq!(status, 202, "{reply}");
                timeout(WAIT, before_started).await.unwrap().unwrap();
                let reset = || {
                    f.http(
                        "PATCH",
                        "execution-settings",
                        json!({
                            "chatId":CHAT, "permissionMode":"default",
                        }),
                    )
                };
                let (status, _, reply) = reset().await;
                assert_eq!(status, 409, "{reply}");
                assert_eq!(reply["errorCode"], "SESSION_BUSY");
                assert_eq!(reply["retryable"], true);
                assert_eq!(registry.get_chat(CHAT).unwrap().permission_mode, saved);
                assert!(f.provider.configuration_applies.borrow().is_empty());
                admit.send(()).unwrap();
                timeout(WAIT, after_started).await.unwrap().unwrap();
                let (status, _, reply) = reset().await;
                assert_eq!(status, 200, "{reply}");
                assert_eq!(
                    registry.get_chat(CHAT).unwrap().permission_mode,
                    PermissionMode::Default
                );
                assert_eq!(f.provider.configuration_applies.borrow().len(), 1);
                finish.send(()).unwrap();
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn patch_execution_settings_applies_widening_and_plan_exit_without_review() {
    use garcon_chats::store::ChatRegistryPatch;

    for initial in [PermissionMode::Default, PermissionMode::Plan] {
        with_native_chat(async |f| {
            let registry = f.controller.chats().registry();
            registry
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        permission_mode: Some(initial),
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            registry.flush().await.unwrap();
            let epoch = registry.get_chat(CHAT).unwrap().agent_ownership_epoch;
            let input = json!({
                "chatId":CHAT,"permissionMode":"manualBypass","expectedAgentOwnershipEpoch":epoch,
            });
            let (status, _, reply) = f.http("PATCH", "execution-settings", input).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["permissionMode"], "manualBypass");
            assert_eq!(reply.get("permissionReview"), None);
            let entry = registry.get_chat(CHAT).unwrap();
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
}

#[tokio::test]
async fn patch_execution_settings_refuses_stale_epoch_and_unsupported_modes() {
    with_native_chat(async |f| {
        let before = f.controller.chats().registry().get_chat(CHAT).unwrap();
        let (status, _, reply) = f
            .http(
                "PATCH",
                "execution-settings",
                json!({
                    "chatId":CHAT, "permissionMode":"manualBypass",
                    "expectedAgentOwnershipEpoch":"stale-epoch",
                }),
            )
            .await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["errorCode"], "STALE_CHAT_OWNERSHIP");
        assert_eq!(reply.get("permissionReview"), None);
        assert!(f.provider.configuration_applies.borrow().is_empty());

        let (status, _, reply) = f
            .http(
                "PATCH",
                "execution-settings",
                json!({"chatId":CHAT, "permissionMode":"bypassPermissions"}),
            )
            .await;
        assert_eq!(status, 422, "{reply}");
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply.get("permissionReview"), None);
        assert!(f.provider.configuration_applies.borrow().is_empty());
        assert_eq!(
            f.controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .permission_mode,
            before.permission_mode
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
async fn patch_model_repairs_a_fenced_session_with_requested_endpoint_and_permission() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.endpoint_fixture.set(true);
            let f = Fixture::open_using(true, provider).await;
            let registry = f.controller.chats().registry();
            let entry = registry.get_chat(CHAT).unwrap();
            let recovery = f
                .controller
                .chats()
                .execution
                .runtime
                .registry
                .settings_recovery()
                .clone();
            recovery.require_permission_refresh(CHAT, &registry, &entry, PermissionMode::Default);
            assert!(recovery.assert_dispatch_current(CHAT, &registry).is_err());
            let request = json!({
                "chatId":CHAT,
                "expectedAgentOwnershipEpoch":entry.agent_ownership_epoch,
                "model":format!("{ENDPOINT}:{ENDPOINT_MODEL}"),
                "apiProviderId":PROFILE,
                "modelEndpointId":ENDPOINT,
                "modelProtocol":"openai-compatible",
                "permissionMode":"manualBypass",
            });
            let (status, _, reply) = f.http("PATCH", "model", request).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["permissionMode"], "manualBypass");
            assert_eq!(reply.get("permissionReview"), None);
            let saved = registry.get_chat(CHAT).unwrap();
            assert_eq!(saved.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(saved.model_endpoint_id.as_deref(), Some(ENDPOINT));
            recovery.assert_dispatch_current(CHAT, &registry).unwrap();
            {
                let updates = f.provider.configuration_applies.borrow();
                assert_eq!(updates.len(), 1);
                assert!(updates[0].permission_mode_explicit);
                assert_eq!(
                    updates[0].configuration.permission_mode,
                    PermissionMode::ManualBypass
                );
                assert_eq!(
                    updates[0]
                        .configuration
                        .endpoint
                        .as_ref()
                        .unwrap()
                        .endpoint_id,
                    ENDPOINT
                );
            }

            recovery.require_permission_refresh(CHAT, &registry, &saved, PermissionMode::Default);
            assert!(recovery.assert_dispatch_current(CHAT, &registry).is_err());
            let (status, _, response) = f
                .http(
                    "PATCH",
                    "execution-settings",
                    json!({
                        "chatId":CHAT,
                        "expectedAgentOwnershipEpoch":saved.agent_ownership_epoch,
                        "permissionMode":"manualBypass",
                    }),
                )
                .await;
            assert_eq!(status, 200, "{response}");
            assert_eq!(response["permissionMode"], "manualBypass");
            assert_eq!(response.get("permissionReview"), None);
            assert_eq!(f.provider.configuration_applies.borrow().len(), 2);
            assert!(f.provider.configuration_applies.borrow()[1].permission_mode_explicit);
            recovery.assert_dispatch_current(CHAT, &registry).unwrap();

            use super::http_runs::request_json_at;
            const MODEL_B: &str = "replacement-model";
            let (status, created) = request_json_at(
                &f.controller,
                "POST",
                "/api-providers?executorId=local",
                &json!({
                    "templateId":"custom",
                    "label":"Replacement provider",
                    "endpoint":{
                        "protocol":"openai-compatible",
                        "baseUrl":"https://replacement.example.invalid/v1",
                        "capabilities":{"chatCompletions":true,"responses":false},
                        "defaultModel":MODEL_B,
                        "models":[],
                        "modelDiscovery":"none",
                        "apiKey":{"action":"replace","value":"synthetic-key"},
                    }
                }),
            )
            .await;
            assert_eq!(status, 201, "{created}");
            let provider_b = created["id"].as_str().unwrap().to_owned();
            let endpoint_b = created["endpoints"][0]["id"].as_str().unwrap().to_owned();

            let unassign_path =
                format!("/api-provider-assignments?apiProviderId={PROFILE}&executorId=local");
            let (status, unassigned) =
                request_json_at(&f.controller, "DELETE", &unassign_path, &Value::Null).await;
            assert_eq!(status, 200, "{unassigned}");

            let current_a = registry.get_chat(CHAT).unwrap();
            assert_eq!(current_a.api_provider_id.as_deref(), Some(PROFILE));
            recovery.require_permission_refresh(
                CHAT,
                &registry,
                &current_a,
                PermissionMode::Default,
            );
            assert!(recovery.assert_dispatch_current(CHAT, &registry).is_err());

            let (status, _, mode_only) = f
                .http(
                    "PATCH",
                    "execution-settings",
                    json!({"chatId":CHAT, "permissionMode":"manualBypass"}),
                )
                .await;
            assert_eq!(status, 409, "{mode_only}");
            assert_eq!(mode_only["errorCode"], "API_PROVIDER_UNAVAILABLE");
            assert_eq!(f.provider.configuration_applies.borrow().len(), 2);
            assert!(recovery.assert_dispatch_current(CHAT, &registry).is_err());

            let mut combined = json!({
                "chatId":CHAT,
                "expectedAgentOwnershipEpoch":current_a.agent_ownership_epoch,
                "model":MODEL_B,
                "apiProviderId":provider_b.as_str(),
                "modelEndpointId":endpoint_b.as_str(),
                "modelProtocol":"openai-compatible",
            });
            let (status, _, model_only) = f.http("PATCH", "model", combined.clone()).await;
            assert_eq!(status, 409, "{model_only}");
            assert_eq!(model_only["errorCode"], "SETTINGS_RECOVERY_REQUIRED");
            assert_eq!(model_only.get("permissionReview"), None);
            let still_a = registry.get_chat(CHAT).unwrap();
            assert_eq!(still_a.api_provider_id.as_deref(), Some(PROFILE));
            assert_eq!(still_a.model_endpoint_id.as_deref(), Some(ENDPOINT));
            assert_eq!(still_a.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(f.provider.configuration_applies.borrow().len(), 2);
            assert!(recovery.assert_dispatch_current(CHAT, &registry).is_err());

            combined["permissionMode"] = json!("manualBypass");
            combined["ifSettingsRecoveryPending"] = json!(true);
            let (status, _, repaired) = f.http("PATCH", "model", combined).await;
            assert_eq!(status, 200, "{repaired}");
            assert_eq!(repaired["permissionMode"], "manualBypass");
            assert_eq!(repaired["apiProviderId"], provider_b.as_str());
            assert_eq!(repaired["modelEndpointId"], endpoint_b.as_str());
            assert_eq!(repaired.get("permissionReview"), None);
            let saved_b = registry.get_chat(CHAT).unwrap();
            assert_eq!(
                saved_b.api_provider_id.as_deref(),
                Some(provider_b.as_str())
            );
            assert_eq!(
                saved_b.model_endpoint_id.as_deref(),
                Some(endpoint_b.as_str())
            );
            assert_eq!(saved_b.model, MODEL_B);
            assert_eq!(saved_b.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(
                saved_b.agent_ownership_epoch,
                current_a.agent_ownership_epoch
            );
            recovery.assert_dispatch_current(CHAT, &registry).unwrap();
            {
                let updates = f.provider.configuration_applies.borrow();
                assert_eq!(updates.len(), 3);
                assert!(updates[2].permission_mode_explicit);
                assert_eq!(
                    updates[2].configuration.permission_mode,
                    PermissionMode::ManualBypass
                );
                let applied_endpoint = updates[2].configuration.endpoint.as_ref().unwrap();
                assert_eq!(applied_endpoint.api_provider_id, provider_b.as_str());
                assert_eq!(applied_endpoint.endpoint_id, endpoint_b.as_str());
            }

            let stale_conditional = json!({
                "chatId":CHAT,
                "expectedAgentOwnershipEpoch":saved_b.agent_ownership_epoch,
                "model":MODEL_B,
                "apiProviderId":provider_b.as_str(),
                "modelEndpointId":endpoint_b.as_str(),
                "modelProtocol":"openai-compatible",
                "permissionMode":"default",
                "ifSettingsRecoveryPending":true,
            });
            let (status, _, stale_reply) = f.http("PATCH", "model", stale_conditional).await;
            assert_eq!(status, 409, "{stale_reply}");
            assert_eq!(stale_reply["errorCode"], "STALE_CHAT_OWNERSHIP");
            assert_eq!(stale_reply.get("permissionReview"), None);

            let missing_mode = json!({
                "chatId":CHAT,
                "model":MODEL_B,
                "apiProviderId":provider_b.as_str(),
                "modelEndpointId":endpoint_b.as_str(),
                "modelProtocol":"openai-compatible",
                "ifSettingsRecoveryPending":true,
            });
            let (status, _, invalid_model) = f.http("PATCH", "model", missing_mode).await;
            assert_eq!(status, 400, "{invalid_model}");
            assert_eq!(invalid_model["errorCode"], "VALIDATION_FAILED");
            let (status, _, invalid_execution) = f
                .http(
                    "PATCH",
                    "execution-settings",
                    json!({
                        "chatId":CHAT,
                        "permissionMode":"default",
                        "ifSettingsRecoveryPending":true,
                    }),
                )
                .await;
            assert_eq!(status, 400, "{invalid_execution}");
            assert_eq!(invalid_execution["errorCode"], "VALIDATION_FAILED");

            let unchanged = registry.get_chat(CHAT).unwrap();
            assert_eq!(
                unchanged.api_provider_id.as_deref(),
                Some(provider_b.as_str())
            );
            assert_eq!(
                unchanged.model_endpoint_id.as_deref(),
                Some(endpoint_b.as_str())
            );
            assert_eq!(unchanged.model, MODEL_B);
            assert_eq!(unchanged.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(
                unchanged.agent_ownership_epoch,
                current_a.agent_ownership_epoch
            );
            assert_eq!(f.provider.configuration_applies.borrow().len(), 3);
            recovery.assert_dispatch_current(CHAT, &registry).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn patch_model_in_manual_bypass_applies_route_directly_and_keeps_mode() {
    use garcon_chats::store::ChatRegistryPatch;

    LocalSet::new().run_until(async {
        let provider = Rc::new(Provider::default());
        provider.endpoint_fixture.set(true);
        let f = Fixture::open_using(true, provider).await;
        let registry = f.controller.chats().registry();
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    permission_mode: Some(PermissionMode::ManualBypass),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        registry.flush().await.unwrap();
        let epoch = registry.get_chat(CHAT).unwrap().agent_ownership_epoch;
        let selected = format!("{ENDPOINT}:{ENDPOINT_MODEL}");
        let (status, _, reply) = f.http("PATCH", "model", json!({
            "chatId":CHAT,"model":selected,"apiProviderId":PROFILE,"modelEndpointId":ENDPOINT,
            "modelProtocol":"openai-compatible","expectedAgentOwnershipEpoch":epoch,
        })).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(reply, json!({
            "success":true,"chatId":CHAT,"model":selected,
            "apiProviderId":PROFILE,"modelEndpointId":ENDPOINT,"modelProtocol":"openai-compatible",
        }));
        assert!(reply.get("permissionMode").is_none());
        assert!(reply.get("permissionReview").is_none());
        let entry = registry.get_chat(CHAT).unwrap();
        assert_eq!(entry.model, ENDPOINT_MODEL);
        assert_eq!(entry.model_endpoint_id.as_deref(), Some(ENDPOINT));
        assert_eq!(entry.permission_mode, PermissionMode::ManualBypass);
        f.close().await;
    }).await;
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
