use garcon_agent_amp::AmpAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_modes::PermissionMode};
use garcon_interface::{
    integration::AgentIntegrationClass,
    services::{AgentCatalogRequest, AgentLegacyModelScope, AgentTranslateLegacyModelRequest},
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use serde_json::json;
use tokio::task::LocalSet;

#[tokio::test]
async fn amp_conforms_to_the_integration_contract_and_marks_unrestricted_one_shots() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let class = AmpAgentIntegration;
            let integration = class.create(conformance_host("amp", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: class.integration_id(),
                api_version: class.api_version(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(
                integration
                    .single_query
                    .as_ref()
                    .unwrap()
                    .runs_tools_without_permission()
            );
            assert!(integration.steering.is_some());
            assert!(integration.forking.is_none());
        })
        .await;
}

#[tokio::test]
async fn exposes_current_amp_modes_without_a_duplicate_mode_setting() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let integration =
                AmpAgentIntegration.create(conformance_host("amp", root.path()).unwrap());
            let catalog = integration
                .catalog
                .snapshot(AgentCatalogRequest {
                    strict: false,
                    require_native_discovery: None,
                    signal: Default::default(),
                    timeout_ms: None,
                    dispatch_deadline: None,
                })
                .await
                .unwrap();
            assert_eq!(catalog.default_model, "medium");
            assert_eq!(
                catalog
                    .models
                    .iter()
                    .map(|model| (
                        model.value.as_str(),
                        model.label.as_str(),
                        model.supports_images,
                    ))
                    .collect::<Vec<_>>(),
                [
                    ("low", "Amp Low", Some(true)),
                    ("medium", "Amp Medium", Some(true)),
                    ("high", "Amp High", Some(true)),
                    ("ultra", "Amp Ultra", Some(true)),
                ]
            );
            assert!(integration.settings.describe().is_empty());
            let defaults = integration.settings.defaults().unwrap();
            assert_eq!(
                serde_json::to_value(&defaults).unwrap(),
                json!({
                    "ownerId":"amp", "schemaVersion":2, "values":{},
                })
            );
            let migrated = integration
                .settings
                .migrate(AgentSettingsEnvelope {
                    owner_id: "amp".into(),
                    schema_version: 1,
                    values: garcon_js::json::Opaque::from_value(json!({"ampAgentMode":"deep"})),
                })
                .await
                .unwrap();
            assert_eq!(migrated, defaults);
            assert!(integration.descriptor.supports_images);
            assert!(integration.steering.is_some());
            assert_eq!(
                integration.descriptor.supported_permission_modes,
                [PermissionMode::BypassPermissions]
            );
            assert!(integration.descriptor.supported_thinking_modes.is_empty());
            assert_eq!(
                serde_json::to_value(&integration.attachments.unwrap().file_mime_types).unwrap(),
                json!(["image/jpeg", "image/png", "image/gif", "image/webp"]),
            );
            let model = integration
                .migration
                .translate_legacy_model(AgentTranslateLegacyModelRequest {
                    scope: AgentLegacyModelScope::Chat {
                        record_id: "chat-1".into(),
                        selected_agent_id: "amp".into(),
                    },
                    model: "deep".into(),
                    signal: Default::default(),
                })
                .await
                .unwrap();
            assert_eq!(model, "medium");
        })
        .await;
}
