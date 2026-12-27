use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    error_codes::ErrorCode,
    execution_defaults::is_thinking_mode_supported,
    executors::parse_executor_id,
    handoff_sizing::{
        DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS, parse_agent_switch_context_window_tokens,
    },
    settings::{
        EffectiveGenerationProjection, EffectiveGenerationSettingsWireResponse,
        GENERATION_UI_SETTING_KEYS, RemotePathSettings, parse_executor_project_preferences,
    },
};
use garcon_execution::{
    generation_config_source::{
        AgentGenerationSource, GenerationContext, SettingsGenerationDiscovery,
        resolve_generation_contexts_for_selections, resolve_settings_generation_contexts,
    },
    generation_effective::{resolve_effective_generation_config, resolve_generation_ui_snapshot},
};
use garcon_http::routes::app_settings::{
    AppSettingsHost, AppSettingsSnapshot, RemoteSettingsSource, SearchSettingsError,
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::{
    api_providers::endpoint_resolver::{ApiProviderEndpointResolver, ModelSelectionInput},
    persistence::WriteAdmission,
    settings::{SettingsStore, sorted_pinned_project_paths},
    telegram_settings_store::TelegramSettingsStore,
};
use serde_json::{Map, Value, json};

#[cfg(test)]
mod tests;

use crate::search::settings_coordinator::{
    TranscriptSearchSettingsCoordinator, TranscriptSearchSettingsError,
};

pub(crate) struct WorkspaceSettings {
    pub settings: Rc<SettingsStore>,
    pub telegram: Rc<TelegramSettingsStore>,
    pub project_base_path: String,
    pub discovery: Rc<AgentGenerationSource>,
    pub directory: Rc<AgentDirectory>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub search: Rc<TranscriptSearchSettingsCoordinator>,
}

#[async_trait(?Send)]
impl RemoteSettingsSource for WorkspaceSettings {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        let snapshot = self.settings.snapshot();
        let ui = snapshot.ui.as_value();
        let paths = snapshot.paths.as_value();
        Ok(AppSettingsSnapshot {
            version: snapshot.remote_settings_version,
            features: self.settings.feature_settings(),
            ui: ui.as_object().cloned().unwrap_or_default(),
            ui_effective: effective_settings(ui, self.discovery.as_ref()).await?,
            paths: RemotePathSettings {
                pinned_project_paths: sorted_pinned_project_paths(&paths["pinnedProjectPaths"]),
                browse_start_path: paths["browseStartPath"].as_str().unwrap_or_default().into(),
                recent_project_paths: paths["recentProjectPaths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                by_executor: paths
                    .get("byExecutor")
                    .map(|raw| parse_executor_project_preferences(raw).unwrap_or_default()),
            },
            pinned_chat_ids: snapshot.pinned_chat_ids.clone(),
            recent_agent_settings: snapshot.recent_agent_settings.clone(),
            execution_defaults: snapshot.execution_defaults.clone(),
            project_base_path: self.project_base_path.clone(),
            telegram: self.telegram.public_status(),
        })
    }
}

async fn effective_settings(
    ui: &Value,
    discovery: &dyn SettingsGenerationDiscovery,
) -> ExecutorResult<EffectiveGenerationProjection> {
    let contexts = resolve_settings_generation_contexts(discovery, ui).await?;
    effective_settings_from_context(ui, &contexts)
}

async fn read_effective_generation_settings(
    settings: &SettingsStore,
    discovery: &dyn SettingsGenerationDiscovery,
) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
    let snapshot = settings.snapshot();
    Ok(EffectiveGenerationSettingsWireResponse {
        settings_version: snapshot.remote_settings_version,
        effective: effective_settings(snapshot.ui.as_value(), discovery).await?,
    })
}

fn effective_settings_from_context(
    ui: &Value,
    contexts: &[GenerationContext; GENERATION_UI_SETTING_KEYS.len()],
) -> ExecutorResult<EffectiveGenerationProjection> {
    let selections = GENERATION_UI_SETTING_KEYS.map(|key| &ui[key]);
    let [title, compaction, commit, refinement] = contexts;
    let mut effective_compaction = resolve_generation_ui_snapshot(selections[1], compaction)?;
    if let Some(Value::Object(fields)) = &mut effective_compaction {
        fields.insert(
            "enabled".into(),
            json!(selections[1]["enabled"].as_bool() == Some(true)),
        );
        let window = fields
            .get("contextWindowTokens")
            .and_then(parse_agent_switch_context_window_tokens)
            .unwrap_or(DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS);
        fields.insert("contextWindowTokens".into(), json!(window));
    }
    let mut commit = resolve_generation_ui_snapshot(selections[2], commit)?;
    let mut refinement = resolve_generation_ui_snapshot(selections[3], refinement)?;
    for value in [&mut commit, &mut refinement] {
        if let Some(Value::Object(fields)) = value {
            fields.shift_remove("enabled");
        }
    }
    Ok(EffectiveGenerationProjection {
        chat_title: resolve_generation_ui_snapshot(selections[0], title)?,
        agent_switch_compaction: effective_compaction,
        commit_message: commit,
        prompt_refinement: refinement,
    })
}

#[async_trait(?Send)]
impl AppSettingsHost for WorkspaceSettings {
    fn admit_telegram_change(&self) -> WriteAdmission {
        self.telegram.admit_change()
    }

    async fn telegram_changes_settled(&self) {
        self.telegram.changes_settled().await;
    }

    async fn enable_telegram(
        &self,
        expected_revision: u64,
        ui: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        let save = async {
            self.settings.set_ui_settings(ui).await?;
            Ok(())
        };
        Ok(self
            .telegram
            .while_deliverable(expected_revision, save)
            .await?)
    }

    async fn effective_generation_settings(
        &self,
    ) -> ExecutorResult<EffectiveGenerationSettingsWireResponse> {
        read_effective_generation_settings(&self.settings, self.discovery.as_ref()).await
    }

    async fn assert_generation_selections_supported(
        &self,
        patch: &Map<String, Value>,
    ) -> ExecutorResult<()> {
        for key in GENERATION_UI_SETTING_KEYS {
            let Some(selection) = patch.get(key) else {
                continue;
            };
            let Some(agent_id) = selection["agentId"].as_str() else {
                continue;
            };
            let executor_id = parse_executor_id(&selection["executorId"])
                .ok_or_else(|| DomainError::new_validation("Invalid executor ID"))?;
            if self
                .directory
                .get(agent_id, Some(&executor_id))
                .is_some_and(|integration| integration.single_query.is_none())
            {
                return Err(DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    format!("{agent_id} does not support one-shot generation"),
                    422,
                    false,
                )
                .into());
            }
        }
        let saved = self.settings.ui_settings();
        let selections: Vec<_> = GENERATION_UI_SETTING_KEYS
            .iter()
            .filter_map(|&key| {
                let selection = patch.get(key)?;
                let mode = selection.get("thinkingMode")?;
                let previous = &saved[key];
                let unchanged = selection["agentId"].as_str().is_some()
                    && selection["agentId"] == previous["agentId"]
                    && ["model", "apiProviderId", "modelEndpointId", "modelProtocol"]
                        .iter()
                        .all(|key| selection[*key] == previous[*key])
                    && parse_executor_id(&selection["executorId"])
                        == parse_executor_id(&previous["executorId"])
                    && mode == previous.get("thinkingMode").unwrap_or(&json!("none"));
                (!unchanged).then_some(selection)
            })
            .collect();
        if selections.is_empty() {
            return Ok(());
        }
        let contexts =
            resolve_generation_contexts_for_selections(self.discovery.clone(), &selections, None)
                .await?;
        for (selection, context) in selections.into_iter().zip(contexts) {
            let resolved = resolve_effective_generation_config(selection, &context)?;
            let agent_id = &resolved.agent_id;
            if agent_id.is_empty() {
                continue;
            }
            let integration = self
                .directory
                .get(agent_id, Some(&resolved.executor_id))
                .ok_or_else(|| {
                    DomainError::new(
                        ErrorCode::UNSUPPORTED_AGENT,
                        format!("Unsupported agent: {agent_id}"),
                        422,
                        false,
                    )
                })?;
            if !is_thinking_mode_supported(
                resolved.thinking_mode,
                &integration.descriptor.supported_thinking_modes,
            ) {
                return Err(DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    format!(
                        "Thinking mode {} is not supported by {agent_id}",
                        resolved.thinking_mode.as_str()
                    ),
                    422,
                    false,
                )
                .into());
            }
            garcon_execution::session_settings_service::validate_selection_effort(
                &self.endpoints,
                ModelSelectionInput {
                    executor_id: Some(&resolved.executor_id),
                    agent_id: Some(agent_id),
                    model: &resolved.model,
                    api_provider_id: resolved.api_provider_id.as_deref(),
                    model_endpoint_id: resolved.model_endpoint_id.as_deref(),
                },
                resolved.thinking_mode,
            )?;
        }
        Ok(())
    }

    async fn set_search_enabled(&self, enabled: bool) -> Result<(), SearchSettingsError> {
        self.search
            .set_enabled(enabled)
            .await
            .map_err(
                |error| match error.downcast::<TranscriptSearchSettingsError>() {
                    Ok(error) => SearchSettingsError::Lifecycle {
                        code: error.code.as_str(),
                        message: error.message,
                    },
                    Err(error) => SearchSettingsError::Other(error),
                },
            )
    }
}
