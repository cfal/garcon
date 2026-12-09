//! Resolves the effective generation configuration and whether it needs a model
//! catalog.

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    agents::{AgentGeneration, is_agent_id},
    api_providers::ApiProtocol,
    chat_modes::{DEFAULT_THINKING_MODE, ThinkingMode, normalize_thinking_mode},
    executors::parse_executor_id,
    settings::generation_selection_executor_error,
};
use garcon_js::{collation::Collation, trim, utf16};
use serde::Serialize;
use serde_json::Value;

use crate::{generation_config_source::GenerationContext, types::ExecutionOperationResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveGenerationConfig {
    pub executor_id: String,
    pub enabled: bool,
    pub agent_id: String,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
    pub thinking_mode: ThinkingMode,
    pub source: GenerationConfigSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GenerationConfigSource {
    Auto,
    Manual,
}

fn pick_auto_agent(context: &GenerationContext) -> Option<&str> {
    context
        .generation_by_agent
        .iter()
        .filter(|(id, generation)| {
            is_auto_candidate(generation)
                && (context.auth_by_agent.get(*id) == Some(&true)
                    || context.readiness_by_agent.get(*id) == Some(&true))
        })
        .min_by(|(left_id, left), (right_id, right)| {
            let left = left.priority.0;
            let right = right.priority.0;
            if left == right {
                Collation::english().compare(left_id, right_id)
            } else {
                left.total_cmp(&right)
            }
        })
        .map(|(id, _)| id.as_str())
}

pub(crate) fn is_auto_candidate(generation: &AgentGeneration) -> bool {
    generation.priority.0.is_finite() && !generation.model.is_empty()
}

fn saved_agent(persisted: &Value) -> Option<&str> {
    persisted["agentId"]
        .as_str()
        .filter(|_| is_agent_id(&persisted["agentId"]))
}

fn saved_model(persisted: &Value) -> Option<&str> {
    persisted["model"]
        .as_str()
        .filter(|model| !trim(model).is_empty())
}

pub(crate) fn needs_generation_availability(persisted: &Value, uses_enabled: bool) -> bool {
    saved_agent(persisted).is_none() || uses_enabled && !persisted["enabled"].is_boolean()
}

pub(crate) fn generation_catalog_needed(
    persisted: &Value,
    selected_agent: &str,
    context: &GenerationContext,
) -> bool {
    let generation_default = context
        .generation_by_agent
        .get(selected_agent)
        .map(|entry| entry.model.as_str())
        .filter(|model| !model.is_empty());
    match saved_model(persisted) {
        Some(model) => generation_default != Some(model),
        None => generation_default.is_none(),
    }
}

fn pick_default_model(context: &GenerationContext, agent_id: &str) -> String {
    context
        .generation_by_agent
        .get(agent_id)
        .map(|generation| &generation.model)
        .filter(|model| !model.is_empty())
        .or_else(|| {
            context
                .models_by_agent
                .get(agent_id)?
                .first()
                .map(|model| &model.value)
        })
        .cloned()
        .unwrap_or_default()
}

fn model_belongs_to_agent(context: &GenerationContext, agent_id: &str, model: &str) -> bool {
    context
        .generation_by_agent
        .get(agent_id)
        .is_some_and(|generation| generation.model == model)
        || context.models_by_agent.get(agent_id).is_none_or(|models| {
            models.is_empty()
                || models.iter().any(|option| {
                    option.value == model || option.raw_model.as_deref() == Some(model)
                })
        })
}

pub fn resolve_effective_generation_config(
    persisted: &Value,
    context: &GenerationContext,
) -> Result<EffectiveGenerationConfig, DomainError> {
    let persisted_enabled = persisted["enabled"].as_bool();
    let persisted_agent = saved_agent(persisted);
    let persisted_model = saved_model(persisted);
    if let Some(error) = generation_selection_executor_error(persisted) {
        return Err(DomainError::new_validation(error));
    }
    let executor_id = parse_executor_id(&persisted["executorId"])
        .ok_or_else(|| DomainError::new_validation("Invalid executor ID"))?;
    let auto_agent = pick_auto_agent(context);
    let agent_id = persisted_agent
        .or(auto_agent)
        .or_else(|| {
            context
                .generation_by_agent
                .keys()
                .map(String::as_str)
                .min_by(|left, right| utf16::cmp(left, right))
        })
        .or_else(|| {
            context
                .models_by_agent
                .keys()
                .map(String::as_str)
                .min_by(|left, right| utf16::cmp(left, right))
        })
        .unwrap_or_default();
    let valid_model =
        persisted_model.filter(|model| model_belongs_to_agent(context, agent_id, model));
    let endpoint_field = |field: &str| {
        valid_model
            .and_then(|_| persisted[field].as_str())
            .map(str::to_owned)
    };

    Ok(EffectiveGenerationConfig {
        executor_id,
        enabled: persisted_enabled.unwrap_or(auto_agent.is_some()),
        agent_id: agent_id.into(),
        model: valid_model
            .map(str::to_owned)
            .unwrap_or_else(|| pick_default_model(context, agent_id)),
        api_provider_id: endpoint_field("apiProviderId"),
        model_endpoint_id: endpoint_field("modelEndpointId"),
        model_protocol: match endpoint_field("modelProtocol").as_deref() {
            Some("openai-compatible") => Some(ApiProtocol::OpenAiCompatible),
            Some("anthropic-messages") => Some(ApiProtocol::AnthropicMessages),
            _ => None,
        },
        thinking_mode: normalize_thinking_mode(&persisted["thinkingMode"], DEFAULT_THINKING_MODE),
        source: if persisted_enabled.is_none()
            && persisted_agent.is_none()
            && persisted_model.is_none()
        {
            GenerationConfigSource::Auto
        } else {
            GenerationConfigSource::Manual
        },
    })
}

pub fn resolve_effective_generation_ui_config(
    persisted: &Value,
    context: &GenerationContext,
) -> ExecutionOperationResult<Value> {
    let mut fields = persisted.as_object().cloned().unwrap_or_default();
    let resolved = resolve_effective_generation_config(persisted, context)?;
    if let Value::Object(resolved) = serde_json::to_value(resolved)? {
        fields.extend(resolved);
    }
    Ok(Value::Object(fields))
}

pub fn resolve_generation_ui_snapshot(
    persisted: &Value,
    context: &GenerationContext,
) -> ExecutionOperationResult<Option<Value>> {
    if generation_selection_executor_error(persisted).is_some() {
        return Ok(None);
    }
    Ok(Some(resolve_effective_generation_ui_config(
        persisted, context,
    )?))
}

#[cfg(test)]
mod tests;
