use garcon_contract::request_json::RequestJson;
use garcon_contract::{
    agents::is_agent_id,
    api_providers::is_api_provider_id,
    chat_modes::{ThinkingMode, is_thinking_mode},
    executors::{LOCAL_EXECUTOR_ID, parse_executor_id},
};
use garcon_execution::generation_effective::EffectiveGenerationConfig;
use garcon_interface::domain_error::DomainError;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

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

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Overrides {
    #[serde(deserialize_with = "supplied")]
    generation_executor_id: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    agent_id: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    model: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    api_provider_id: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    model_endpoint_id: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    model_protocol: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    thinking_mode: Option<Value>,
    #[serde(deserialize_with = "supplied")]
    custom_prompt: Option<Value>,
}

fn supplied<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    RequestJson::deserialize(input).map(|json| Some(json.into_value()))
}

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

pub(super) fn validate(fields: &Overrides) -> Result<(), GitInputError> {
    if fields
        .agent_id
        .as_ref()
        .is_some_and(|agent| !is_agent_id(agent))
    {
        return Err(GitInputError::Validation("Invalid agent."));
    }
    if fields
        .thinking_mode
        .as_ref()
        .is_some_and(|thinking| is_thinking_mode(thinking).is_none())
    {
        return Err(GitInputError::Validation("Invalid reasoning effort."));
    }
    Ok(())
}

pub(super) fn routing_executor(fields: &Overrides) -> Result<Option<String>, GitInputError> {
    if fields.generation_executor_id.is_none()
        && fields.agent_id.is_none()
        && fields.model.is_none()
        && fields.api_provider_id.is_none()
        && fields.model_endpoint_id.is_none()
        && fields.model_protocol.is_none()
    {
        return Ok(None);
    }
    parse_executor_id(
        fields
            .generation_executor_id
            .as_ref()
            .unwrap_or(&Value::Null),
    )
    .map(Some)
    .ok_or_else(|| {
        GitInputError::Failure(DomainError::new_validation("Invalid executor ID").into())
    })
}

pub(super) fn explicit_override(
    persisted: &Value,
    executor: Option<&str>,
    fields: &Overrides,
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
        .agent_id
        .as_ref()
        .filter(|agent| is_agent_id(agent))
        .and_then(Value::as_str)
        .ok_or_else(incomplete)?;
    let model = fields
        .model
        .as_ref()
        .and_then(Value::as_str)
        .filter(|model| !garcon_js::trim(model).is_empty())
        .ok_or_else(incomplete)?;
    let id = |value: Option<&Value>| match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) if is_api_provider_id(value) => Ok(value.as_str().map(str::to_owned)),
        _ => Err(incomplete()),
    };
    let api_provider_id = id(fields.api_provider_id.as_ref())?;
    let model_endpoint_id = id(fields.model_endpoint_id.as_ref())?;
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
            .thinking_mode
            .as_ref()
            .and_then(is_thinking_mode)
            .unwrap_or(ThinkingMode::None),
        custom_prompt: custom_prompt(persisted, fields),
        use_common_dir_prefix: persisted["useCommonDirPrefix"].as_bool() == Some(true),
        explicit_thinking_mode: fields.thinking_mode.is_some(),
    }))
}

fn custom_prompt(persisted: &Value, fields: &Overrides) -> String {
    fields
        .custom_prompt
        .as_ref()
        .map_or_else(
            || persisted["customPrompt"].as_str().unwrap_or_default(),
            |value| value.as_str().unwrap_or_default(),
        )
        .to_owned()
}

pub(super) fn resolve(
    persisted: &Value,
    selection: EffectiveGenerationConfig,
    fields: &Overrides,
) -> Result<CommitModel, GitInputError> {
    let routing = routing_executor(fields)?;
    let routing_override = routing.is_some();
    let string =
        |value: Option<&Value>| value.map(|value| value.as_str().unwrap_or_default().to_owned());
    let optional_id = |value: Option<&Value>, saved: Option<&str>| {
        value
            .map(|value| is_api_provider_id(value).then(|| value.as_str()).flatten())
            .unwrap_or(saved)
            .map(str::to_owned)
    };
    let explicit_thinking_mode = fields.thinking_mode.is_some();
    let thinking_mode = fields
        .thinking_mode
        .as_ref()
        .and_then(is_thinking_mode)
        .unwrap_or(if routing_override {
            ThinkingMode::None
        } else {
            selection.thinking_mode
        });
    Ok(CommitModel {
        executor_id: routing.unwrap_or(selection.executor_id),
        agent_id: string(fields.agent_id.as_ref()).unwrap_or(selection.agent_id),
        model: string(fields.model.as_ref()).unwrap_or(selection.model),
        api_provider_id: optional_id(
            fields.api_provider_id.as_ref(),
            selection.api_provider_id.as_deref(),
        ),
        model_endpoint_id: optional_id(
            fields.model_endpoint_id.as_ref(),
            selection.model_endpoint_id.as_deref(),
        ),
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
            &garcon_contract::strict_json::decode(&input).unwrap(),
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
        let config = resolve(
            &Value::Null,
            local,
            &garcon_contract::strict_json::decode(&input).unwrap(),
        )
        .ok()
        .unwrap();
        assert_eq!(config.executor_id, "local");
        assert_eq!(config.model, "override");
        assert_eq!(config.thinking_mode, ThinkingMode::None);
        assert_eq!(config.api_provider_id, None);
        assert_eq!(config.model_endpoint_id.as_deref(), Some("saved_endpoint"));
    }
}
