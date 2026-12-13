use garcon_contract::{
    agent_integration::parse_agent_settings_envelope,
    agent_settings::normalize_agent_settings,
    chat_command_contracts::AgentHandoffTarget,
    chat_modes::is_thinking_mode,
    execution_defaults::{execution_defaults_for_agent, normalize_supported_thinking_mode},
    settings::RemoteSettingsSnapshot,
    start_selection::{
        self, CatalogAgent, ExplicitModes, StartSelectionError, StartSelectionErrorCode,
    },
};
use garcon_js::OptionalNullable;
use serde_json::{Value, json};

pub use garcon_contract::start_selection::{
    RequestedModelSelection, RequestedStartSelection, ResolvedModelSelection,
    ResolvedStartSelection,
};

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

fn as_cli_catalog_error(error: StartSelectionError) -> CliError {
    let exit_code = if error.code == StartSelectionErrorCode::InvalidCatalog {
        CliExitCode::ConnectionFailure
    } else {
        CliExitCode::InvalidArguments
    };
    CliError::new(
        CliErrorPhase::CatalogResolution,
        error.message.clone(),
        exit_code,
    )
    .with_cause(error)
}

pub fn require_catalog_agent(catalog: &Value, agent_id: &str) -> Result<CatalogAgent, CliError> {
    start_selection::require_catalog_agent(catalog, agent_id).map_err(as_cli_catalog_error)
}

pub fn require_catalog_models(agent: &Value) -> Result<&[Value], CliError> {
    start_selection::require_catalog_models(agent).map_err(as_cli_catalog_error)
}

pub fn require_catalog_provider<'a>(
    providers: &'a [Value],
    selector: &str,
) -> Result<&'a Value, CliError> {
    start_selection::require_catalog_provider(providers, selector).map_err(as_cli_catalog_error)
}

pub fn resolve_catalog_model_selection(
    catalog: &Value,
    agent: &Value,
    model: &Value,
) -> Result<ResolvedModelSelection, CliError> {
    start_selection::resolve_catalog_model_selection(catalog, agent, model)
        .map_err(as_cli_catalog_error)
}

pub fn resolve_model_selection(
    catalog: &Value,
    agent_id: &str,
    request: &RequestedModelSelection,
) -> Result<ResolvedModelSelection, CliError> {
    start_selection::resolve_model_selection(catalog, agent_id, request)
        .map_err(as_cli_catalog_error)
}

pub fn validate_explicit_modes(
    catalog: &Value,
    agent_id: &str,
    request: &ExplicitModes,
) -> Result<(), CliError> {
    start_selection::validate_explicit_modes(catalog, agent_id, request)
        .map_err(as_cli_catalog_error)
}

pub fn resolve_start_selection(
    catalog: &Value,
    settings: &RemoteSettingsSnapshot,
    request: &RequestedStartSelection,
) -> Result<ResolvedStartSelection, CliError> {
    start_selection::resolve_start_selection(catalog, Some(&settings.execution_defaults), request)
        .map_err(as_cli_catalog_error)
}

pub fn resolve_handoff_selection(
    catalog: &Value,
    settings: &RemoteSettingsSnapshot,
    agent_id: &str,
    model: Option<&str>,
    provider_id: OptionalNullable<String>,
    endpoint_id: Option<String>,
    modes: &ExplicitModes,
) -> Result<AgentHandoffTarget, CliError> {
    let agent = require_catalog_agent(catalog, agent_id)?;
    let agent = agent.as_value();
    let model = model
        .or_else(|| agent["defaultModel"].as_str())
        .filter(|model| !model.is_empty())
        .ok_or_else(|| {
            CliError::new(
                CliErrorPhase::CatalogResolution,
                format!("agent {agent_id} has no default model; specify --model"),
                CliExitCode::InvalidArguments,
            )
        })?;
    validate_explicit_modes(catalog, agent_id, modes)?;
    let resolved = resolve_model_selection(
        catalog,
        agent_id,
        &RequestedModelSelection {
            model: model.into(),
            provider_id,
            endpoint_id,
        },
    )?;
    let defaults = execution_defaults_for_agent(Some(&settings.execution_defaults), agent_id);
    let supported = agent["supportedThinkingModes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(is_thinking_mode)
        .collect::<Vec<_>>();
    let thinking_mode = modes
        .thinking_mode
        .as_deref()
        .and_then(|mode| is_thinking_mode(&json!(mode)))
        .unwrap_or_else(|| {
            resolved.compatible_inherited_effort(normalize_supported_thinking_mode(
                &json!(defaults.thinking_mode),
                &supported,
            ))
        });
    let default_settings =
        parse_agent_settings_envelope(&agent["defaultSettings"]).ok_or_else(|| {
            as_cli_catalog_error(StartSelectionError::new(
                StartSelectionErrorCode::InvalidCatalog,
                format!("catalog entry for {agent_id} is invalid"),
            ))
        })?;
    let settings = normalize_agent_settings(
        agent_id,
        defaults.agent_settings_by_id.get(agent_id),
        &default_settings,
    );
    Ok(AgentHandoffTarget {
        executor_id: None,
        project_path: None,
        agent_id: agent_id.into(),
        model: resolved.model,
        api_provider_id: resolved.api_provider_id.into(),
        model_endpoint_id: resolved.model_endpoint_id.into(),
        model_protocol: resolved.model_protocol.into(),
        permission_mode: modes.permission_mode,
        thinking_mode: Some(thinking_mode),
        agent_settings: Some(settings),
    })
}
