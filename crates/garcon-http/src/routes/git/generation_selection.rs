//! Separates complete executor overrides from requests that use saved routing.

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    agents::is_agent_id,
    api_providers::is_api_provider_id,
    chat_modes::{ThinkingMode, is_thinking_mode},
    executors::{LOCAL_EXECUTOR_ID, parse_executor_id},
};
use garcon_execution::generation_effective::EffectiveGenerationConfig;
use serde_json::{Map, Value};

use super::request_fields::GitInputError;

pub(super) const OVERRIDE_FIELDS: &[&str] = &[
    "generationExecutorId",
    "agentId",
    "model",
    "apiProviderId",
    "modelEndpointId",
    "modelProtocol",
    "thinkingMode",
    "customPrompt",
];

pub(super) struct CommitModel {
    pub executor_id: String,
    pub agent_id: String,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub thinking_mode: ThinkingMode,
    pub custom_prompt: String,
    pub use_common_dir_prefix: bool,
    pub explicit_thinking_mode: bool,
}

pub(super) fn validate(fields: &Map<String, Value>) -> Result<(), GitInputError> {
    if fields
        .get("agentId")
        .is_some_and(|agent| !is_agent_id(agent))
    {
        return Err(GitInputError::Validation("Invalid agent."));
    }
    if fields
        .get("thinkingMode")
        .is_some_and(|thinking| is_thinking_mode(thinking).is_none())
    {
        return Err(GitInputError::Validation("Invalid reasoning effort."));
    }
    Ok(())
}

pub(super) fn routing_executor(
    fields: &Map<String, Value>,
) -> Result<Option<String>, GitInputError> {
    if !OVERRIDE_FIELDS
        .iter()
        .any(|key| !matches!(*key, "thinkingMode" | "customPrompt") && fields.contains_key(*key))
    {
        return Ok(None);
    }
    parse_executor_id(fields.get("generationExecutorId").unwrap_or(&Value::Null))
        .map(Some)
        .ok_or_else(|| {
            GitInputError::Failure(DomainError::new_validation("Invalid executor ID").into())
        })
}

pub(super) fn explicit_override(
    persisted: &Value,
    executor: Option<&str>,
    fields: &Map<String, Value>,
) -> Result<Option<CommitModel>, GitInputError> {
    let Some(executor) = executor else {
        return Ok(None);
    };
    let saved_is_remote =
        parse_executor_id(&persisted["executorId"]).is_some_and(|id| id != LOCAL_EXECUTOR_ID);
    if executor == LOCAL_EXECUTOR_ID && !saved_is_remote {
        return Ok(None);
    }
    let incomplete = || {
        GitInputError::Failure(
            DomainError::new_validation(
                "An explicit generation target requires an agent, a model, and both provider and endpoint IDs if either is set.",
            )
            .into(),
        )
    };
    let agent_id = fields
        .get("agentId")
        .filter(|agent| is_agent_id(agent))
        .and_then(Value::as_str)
        .ok_or_else(incomplete)?;
    let model = fields
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !garcon_js::trim(model).is_empty())
        .ok_or_else(incomplete)?;
    let id = |key| match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) if is_api_provider_id(value) => Ok(value.as_str().map(str::to_owned)),
        _ => Err(incomplete()),
    };
    let api_provider_id = id("apiProviderId")?;
    let model_endpoint_id = id("modelEndpointId")?;
    if api_provider_id.is_some() != model_endpoint_id.is_some() {
        return Err(incomplete());
    }
    Ok(Some(CommitModel {
        executor_id: executor.into(),
        agent_id: agent_id.into(),
        model: model.into(),
        api_provider_id,
        model_endpoint_id,
        thinking_mode: fields
            .get("thinkingMode")
            .and_then(is_thinking_mode)
            .unwrap_or(ThinkingMode::None),
        custom_prompt: custom_prompt(persisted, fields),
        use_common_dir_prefix: persisted["useCommonDirPrefix"].as_bool() == Some(true),
        explicit_thinking_mode: fields.contains_key("thinkingMode"),
    }))
}

fn custom_prompt(persisted: &Value, fields: &Map<String, Value>) -> String {
    fields
        .get("customPrompt")
        .map_or_else(
            || persisted["customPrompt"].as_str().unwrap_or_default(),
            |value| value.as_str().unwrap_or_default(),
        )
        .to_owned()
}

pub(super) fn resolve(
    persisted: &Value,
    selection: EffectiveGenerationConfig,
    fields: &Map<String, Value>,
) -> Result<CommitModel, GitInputError> {
    let routing = routing_executor(fields)?;
    let routing_override = routing.is_some();
    let string = |key| {
        fields
            .get(key)
            .map(|value| value.as_str().unwrap_or_default().to_owned())
    };
    let optional_id = |key, saved: Option<&str>| {
        fields
            .get(key)
            .map(|value| is_api_provider_id(value).then(|| value.as_str()).flatten())
            .unwrap_or(saved)
            .map(str::to_owned)
    };
    let explicit_thinking_mode = fields.contains_key("thinkingMode");
    let thinking_mode = fields
        .get("thinkingMode")
        .and_then(is_thinking_mode)
        .unwrap_or(if routing_override {
            ThinkingMode::None
        } else {
            selection.thinking_mode
        });
    Ok(CommitModel {
        executor_id: routing.unwrap_or(selection.executor_id),
        agent_id: string("agentId").unwrap_or(selection.agent_id),
        model: string("model").unwrap_or(selection.model),
        api_provider_id: optional_id("apiProviderId", selection.api_provider_id.as_deref()),
        model_endpoint_id: optional_id("modelEndpointId", selection.model_endpoint_id.as_deref()),
        thinking_mode,
        custom_prompt: custom_prompt(persisted, fields),
        use_common_dir_prefix: persisted["useCommonDirPrefix"].as_bool() == Some(true),
        explicit_thinking_mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_execution::generation_effective::GenerationConfigSource;
    use serde_json::json;

    const REMOTE: &str = "33333333-3333-4333-8333-333333333333";
    const REPOSITORY: &str = "44444444-4444-4444-8444-444444444444";

    fn saved() -> EffectiveGenerationConfig {
        EffectiveGenerationConfig {
            executor_id: REMOTE.into(),
            enabled: true,
            agent_id: "claude".into(),
            model: "saved".into(),
            api_provider_id: Some("saved_provider".into()),
            model_endpoint_id: Some("saved_endpoint".into()),
            model_protocol: None,
            thinking_mode: ThinkingMode::High,
            source: GenerationConfigSource::Manual,
        }
    }

    #[test]
    fn repository_and_prompt_only_overrides_keep_the_saved_model_executor_and_effort() {
        let input = json!({"executorId": REPOSITORY, "customPrompt": "custom"});
        let config = resolve(
            &json!({"useCommonDirPrefix": true}),
            saved(),
            input.as_object().unwrap(),
        )
        .ok()
        .unwrap();
        assert_eq!(config.executor_id, REMOTE);
        assert_eq!(config.thinking_mode, ThinkingMode::High);
        assert_eq!(config.custom_prompt, "custom");
        assert!(config.use_common_dir_prefix);
    }

    #[test]
    fn local_routing_override_clears_an_explicit_null_id() {
        let mut local = saved();
        local.executor_id = LOCAL_EXECUTOR_ID.into();
        let input = json!({"executorId": REPOSITORY, "apiProviderId": null, "model": "override"});
        let config = resolve(&Value::Null, local, input.as_object().unwrap())
            .ok()
            .unwrap();
        assert_eq!(config.executor_id, "local");
        assert_eq!(config.model, "override");
        assert_eq!(config.thinking_mode, ThinkingMode::None);
        assert_eq!(config.api_provider_id, None);
        assert_eq!(config.model_endpoint_id.as_deref(), Some("saved_endpoint"));
    }
}
