mod active_turn;
mod auth;
mod auth_login;
mod cli;
mod cli_control;
mod cli_environment;
mod cli_invocation;
mod cli_process_transport;
pub mod cli_protocol;
mod cli_session_state;
mod cli_updates;
mod cli_version;
mod compaction;
mod config;
mod context_window_control;
mod disk_attachments;
mod endpoint_runtime;
mod execution;
mod fork_transcript;
mod history_loader;
mod integration;
mod interrupt_receipt;
pub mod model_context;
mod native_activity;
mod native_fork;
pub mod native_path;
mod permission_response;
pub mod permission_tool_converter;
mod process_retirements;
mod progress_update;
mod runtime_state;
mod runtime_types;
mod session_model;
mod session_options;
mod single_query_process;
pub mod slash_command_discovery;
mod steering;
mod tool_result_converter;
pub mod tool_use_converter;
mod turn_publisher;
mod usage_format;
mod user_input;

pub use integration::ClaudeAgentIntegration;

use std::rc::Rc;

use garcon_agents_common::catalog::model_catalog::ModelCatalog;
use garcon_base::log::AgentLogger;
use garcon_contract::{
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor, AgentOption,
        AgentSettingDescriptor, AgentSettingKind, AgentSettingLabelKey,
        AgentSettingOptionDescriptionKey, AgentSettingOptionLabelKey, AgentSettingsEnvelope,
    },
    agents::AgentModelOption,
    api_providers::ApiProtocol,
    chat_modes::{PERMISSION_MODE_VALUES, standard_thinking_modes},
    models::CLAUDE_MODELS,
};
use garcon_interface::services::AgentGenerationModel;
use garcon_interface::versioned_settings::VersionedSettings;
use garcon_js::Number;
use serde_json::json;

pub fn claude_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: "claude".into(),
        label: "Claude".into(),
        icon: None,
        supported_permission_modes: PERMISSION_MODE_VALUES.to_vec(),
        supported_thinking_modes: standard_thinking_modes(),
        supports_images: true,
        supports_project_path_update: true,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: vec![ApiProtocol::AnthropicMessages],
        configuration: [
            ("CLAUDE_BINARY", "Claude CLI binary."),
            ("ANTHROPIC_API_KEY", "Anthropic API key."),
            ("ANTHROPIC_BASE_URL", "Anthropic API base URL."),
            ("CLAUDE_CONFIG_DIR", "Claude configuration directory."),
        ]
        .into_iter()
        .map(|(key, description)| AgentConfigurationDescriptor {
            key: key.into(),
            source: AgentConfigurationSource::Environment,
            description: description.into(),
        })
        .collect(),
    }
}

pub fn claude_settings() -> VersionedSettings {
    use AgentSettingOptionDescriptionKey::{ThinkingAutomatic, ThinkingDisabled, ThinkingEnabled};
    use AgentSettingOptionLabelKey::{Automatic, Disabled, Enabled};

    let options = [
        (
            "auto",
            "Auto",
            Automatic,
            "Lets Claude decide when extended thinking is useful.",
            ThinkingAutomatic,
        ),
        (
            "on",
            "On",
            Enabled,
            "Uses extended thinking for every response.",
            ThinkingEnabled,
        ),
        (
            "off",
            "Off",
            Disabled,
            "Answers without extended thinking.",
            ThinkingDisabled,
        ),
    ]
    .into_iter()
    .map(
        |(value, label, label_key, description, description_key)| AgentOption {
            value: value.into(),
            label: label.into(),
            label_key: Some(label_key),
            description: Some(description.into()),
            description_key: Some(description_key),
        },
    )
    .collect();
    VersionedSettings::new(
        AgentSettingsEnvelope {
            owner_id: "claude".into(),
            schema_version: 1,
            values: json!({"claudeThinkingMode":"auto"}).into(),
        },
        vec![AgentSettingDescriptor {
            key: "claudeThinkingMode".into(),
            label: "Thinking".into(),
            label_key: Some(AgentSettingLabelKey::Thinking),
            kind: AgentSettingKind::Enum { options },
        }],
        None,
    )
}

pub fn claude_catalog(logger: Rc<dyn AgentLogger>) -> ModelCatalog {
    ModelCatalog {
        logger,
        default_model: CLAUDE_MODELS.default.into(),
        fallback_models: CLAUDE_MODELS
            .options
            .iter()
            .map(|model| AgentModelOption {
                value: model.value.into(),
                label: model.label.into(),
                supports_images: model.supports_images,
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            })
            .collect(),
        requires_strict_model_discovery: false,
        generation: Some(AgentGenerationModel {
            priority: Number(10.0),
            model: "haiku".into(),
        }),
        discover: None,
    }
}
