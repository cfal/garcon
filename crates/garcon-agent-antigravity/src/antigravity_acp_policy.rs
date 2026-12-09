//! The Antigravity ACP policy: modes, prompts, model selection, native paths,
//! and steering.

use std::rc::Rc;

use garcon_agents_common::{
    acp::{
        client::AcpClient,
        config_options::{config_option_choices, config_option_value, find_config_option},
        errors::AcpRpcError,
        policy::{
            AcpAgentPolicy, AcpPrompt, AcpSessionConfigurationContext, AcpSessionStatePatch,
            AcpSteeringProtocol, explicit_acp_model,
        },
        protocol::AcpSessionPromptResult,
        runtime_types::AcpExecutionRequest,
    },
    chats::artificial_native_path::create_artificial_native_path,
    shared::attachments::parse_attachment_data_url,
};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode as Code, resources::ExecutorResult,
    services::AgentSteerRejectionReason,
};
use garcon_js::trim;
use serde_json::{Value, json};

use crate::{
    config::{AntigravityConfig, child_environment, integration_error},
    model_effort::{
        ModelTarget, closest_offered_effort, model_target, native_level, split_model_effort,
    },
};

pub const ANTIGRAVITY_AGENT_ID: &str = "antigravity";

pub fn antigravity_mode_for_permission_mode(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Plan => "plan",
        PermissionMode::AcceptEdits => "accept-edits",
        _ => "default",
    }
}

pub fn antigravity_prompt(command: &str, images: &[AgentAttachment]) -> ExecutorResult<AcpPrompt> {
    let text = trim(command);
    if text.is_empty() && images.is_empty() {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            "Antigravity needs a message or an image to send.",
        ));
    }
    let mut prompt = Vec::new();
    if !text.is_empty() {
        prompt.push(json!({"type": "text", "text": text}));
    }
    for attachment in images {
        let Some(parts) = parse_attachment_data_url(Some(&attachment.data))
            .filter(|parts| parts.mime_type.starts_with("image/"))
        else {
            return Err(integration_error(
                Code::PROVIDER_FAILURE,
                format!(
                    "Antigravity cannot attach {}: only base64 image data URLs are supported",
                    attachment.name.as_deref().unwrap_or("an attachment")
                ),
            ));
        };
        prompt.push(json!({"type": "image", "mimeType": parts.mime_type, "data": parts.base64}));
    }
    Ok(prompt)
}

async fn configure_session(context: AcpSessionConfigurationContext<'_>) -> ExecutorResult<()> {
    let model = explicit_acp_model(Some(&context.request.model)).or_else(|| {
        offered_model(
            context.models.as_ref(),
            context.agent_default_model_id.as_deref(),
        )
    });
    let selected = apply_model_selection(
        &context.client,
        &context.session_id,
        context.models.as_ref(),
        context.config_options.as_ref(),
        model,
        context.request.thinking_mode,
        context.apply_state.as_ref(),
    )
    .await?;
    let mode = antigravity_mode_for_permission_mode(context.request.permission_mode);
    let config_options = apply_mode(
        &context.client,
        &context.session_id,
        selected.or(context.config_options).as_ref(),
        mode,
    )
    .await?;
    (context.apply_state)(AcpSessionStatePatch {
        config_options: Some(config_options),
        ..Default::default()
    });
    Ok(())
}

fn available_models(models: Option<&Value>) -> Option<&Value> {
    models?.get("availableModels")
}

fn available_model_ids(models: Option<&Value>) -> Vec<&str> {
    available_models(models)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("modelId").and_then(Value::as_str))
        .collect()
}

// A non-empty list restricts the session to the models it names; an empty or missing
// one offers any model.
fn is_unlisted(models: Option<&Value>, model: &str) -> bool {
    available_models(models)
        .and_then(Value::as_array)
        .is_some_and(|available| {
            !available.is_empty() && !available_model_ids(models).contains(&model)
        })
}

fn current_model_id(models: Option<&Value>) -> Option<&str> {
    models?.get("currentModelId").and_then(Value::as_str)
}

fn non_empty(model: Option<&str>) -> Option<&str> {
    model.filter(|model| !model.is_empty())
}

fn offered_model<'a>(models: Option<&Value>, model: Option<&'a str>) -> Option<&'a str> {
    let model = non_empty(model)?;
    let malformed = available_models(models).is_some_and(|available| !available.is_array());
    (!malformed && !is_unlisted(models, model)).then_some(model)
}

fn with_current_model(models: Option<&Value>, model: &str) -> Value {
    let mut updated = models
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    updated.insert("currentModelId".into(), Value::from(model));
    updated.into()
}

pub(crate) async fn apply_model(
    client: &AcpClient,
    session_id: &str,
    models: Option<&Value>,
    model: Option<&str>,
) -> ExecutorResult<Option<Value>> {
    let Some(model) = non_empty(model) else {
        return Ok(None);
    };
    if current_model_id(models) == Some(model) {
        return Ok(None);
    }
    if is_unlisted(models, model) {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!("Antigravity model {model} is not available for this account."),
        ));
    }
    client.set_session_model(session_id, model).await?;
    Ok(Some(with_current_model(models, model)))
}

/// Selects the model family through the `model` config option and the thinking level
/// through `thought_level`, clamped to the levels agy offers for that family. Sessions
/// that do not advertise the family fall back to `session/set_model` with the native ID.
/// Each confirmed write is recorded at once, so a later failure cannot leave the
/// session recorded on the previous model. Returns the options after the writes.
pub(crate) async fn apply_model_selection(
    client: &AcpClient,
    session_id: &str,
    models: Option<&Value>,
    config_options: Option<&Value>,
    model: Option<&str>,
    thinking_mode: ThinkingMode,
    record: &dyn Fn(AcpSessionStatePatch),
) -> ExecutorResult<Option<Value>> {
    let current_family = config_options
        .and_then(|options| find_config_option(options, MODEL_OPTION))
        .and_then(config_option_value)
        .or_else(|| current_model_id(models).map(|id| split_model_effort(id).0));
    let model = non_empty(model).or_else(|| {
        (thinking_mode != ThinkingMode::None)
            .then_some(current_family)
            .flatten()
    });
    let Some(model) = model else {
        return Ok(None);
    };
    let target = model_target(model, thinking_mode);
    let Some(options) = config_options.filter(|options| {
        find_config_option(options, MODEL_OPTION)
            .is_some_and(|option| config_option_choices(option).contains(&target.family))
    }) else {
        let model_id = target.listed_model_id(&available_model_ids(models));
        if let Some(models) = apply_model(client, session_id, models, Some(&model_id)).await? {
            record(AcpSessionStatePatch {
                models: Some(models),
                ..Default::default()
            });
        }
        return Ok(None);
    };
    let mut options = options.clone();
    if find_config_option(&options, MODEL_OPTION).and_then(config_option_value)
        != Some(target.family)
    {
        options = set_confirmed_option(client, session_id, MODEL_OPTION, target.family).await?;
        record_selection(record, models, &options, target.family);
    }
    let thought_level = find_config_option(&options, THOUGHT_LEVEL_OPTION);
    let offered = thought_level
        .map(config_option_choices)
        .unwrap_or_default()
        .into_iter()
        .filter_map(native_level);
    if let Some(level) = closest_offered_effort(target.requested_effort(), offered)
        && thought_level.and_then(config_option_value) != Some(level.as_str())
    {
        options =
            set_confirmed_option(client, session_id, THOUGHT_LEVEL_OPTION, level.as_str()).await?;
        record_selection(record, models, &options, target.family);
    }
    Ok(Some(options))
}

fn record_selection(
    record: &dyn Fn(AcpSessionStatePatch),
    models: Option<&Value>,
    options: &Value,
    family: &str,
) {
    let level = find_config_option(options, THOUGHT_LEVEL_OPTION)
        .and_then(config_option_value)
        .and_then(native_level);
    let applied = ModelTarget {
        family,
        effort: level,
    };
    record(AcpSessionStatePatch {
        models: Some(with_current_model(models, &applied.native_model_id())),
        config_options: Some(options.clone()),
    });
}

async fn set_confirmed_option(
    client: &AcpClient,
    session_id: &str,
    id: &str,
    value: &str,
) -> ExecutorResult<Value> {
    let options = set_option(client, session_id, id, value).await?;
    if find_config_option(&options, id).and_then(config_option_value) != Some(value) {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!("Antigravity did not apply {value} for the {id} option."),
        ));
    }
    Ok(options)
}

async fn set_option(
    client: &AcpClient,
    session_id: &str,
    id: &str,
    value: &str,
) -> ExecutorResult<Value> {
    let result = client
        .set_session_config_option(session_id, id, value)
        .await?;
    Ok(result.get("configOptions").cloned().unwrap_or(Value::Null))
}

const MODEL_OPTION: &str = "model";
const THOUGHT_LEVEL_OPTION: &str = "thought_level";
const MODE_OPTION: &str = "mode";

fn session_mode_option(config_options: &Value) -> ExecutorResult<Option<&Value>> {
    if config_options.is_null() {
        return Ok(None);
    }
    let valid = config_options.as_array().is_some_and(|options| {
        options
            .iter()
            .all(|option| option.get("id").is_some_and(Value::is_string))
    });
    if !valid {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            "Antigravity returned invalid session config options.",
        ));
    }
    Ok(find_config_option(config_options, MODE_OPTION))
}

pub(crate) async fn apply_mode(
    client: &AcpClient,
    session_id: &str,
    config_options: Option<&Value>,
    mode: &str,
) -> ExecutorResult<Value> {
    if let Some(config_options) = config_options.filter(|options| !options.is_null()) {
        let mode_option = session_mode_option(config_options)?;
        let advertised =
            mode_option.is_some_and(|option| config_option_choices(option).contains(&mode));
        if (mode_option.is_some() || mode != "default") && !advertised {
            return Err(integration_error(
                Code::PROVIDER_FAILURE,
                format!("Antigravity does not offer the {mode} mode for this session."),
            ));
        }
    }

    let options = set_option(client, session_id, MODE_OPTION, mode).await?;
    match session_mode_option(&options)?.and_then(config_option_value) {
        None => Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!("Antigravity did not confirm the requested {mode} mode."),
        )),
        Some(applied) if applied != mode => Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!(
                "Antigravity did not apply the requested mode: expected {mode}, got {applied}."
            ),
        )),
        Some(_) => Ok(options),
    }
}

pub fn create_antigravity_native_path(id: &str) -> Option<String> {
    create_artificial_native_path(Some(ANTIGRAVITY_AGENT_ID), Some(id))
}

struct AntigravitySteering;

impl AcpSteeringProtocol for AntigravitySteering {
    fn likely_superseded(&self, result: &AcpSessionPromptResult) -> bool {
        // agy also sends a bare end_turn for natural completions without usage.
        result.get("stopReason").and_then(Value::as_str) == Some("end_turn")
            && result.get("usage").is_none_or(Value::is_null)
    }

    fn rejection_reason(&self, error: &AcpRpcError) -> Option<AgentSteerRejectionReason> {
        // An unanswered permission or question makes the turn temporarily unsteerable.
        (error.has_code(-32603.0)
            && error
                .message
                .contains("answer it or send session/cancel, then send this prompt again"))
        .then_some(AgentSteerRejectionReason::TurnNotSteerable)
    }
}

pub fn create_antigravity_acp_policy(config: AntigravityConfig) -> AcpAgentPolicy {
    let mut policy = AcpAgentPolicy::new(ANTIGRAVITY_AGENT_ID, "agy");
    policy.command = Rc::new({
        let config = config.clone();
        move || {
            let config = config.clone();
            Box::pin(async move { config.binary_async().await })
        }
    });
    policy.args = Some(vec!["acp".into()]);
    policy.steering = Some(Rc::new(AntigravitySteering));
    policy.authenticate_method_id = Some(Rc::new({
        let config = config.clone();
        move || config.auth_method().map(str::to_owned)
    }));
    policy.client_capabilities = Some(json!({}));
    policy.configure_session = Some(Rc::new(|context| Box::pin(configure_session(context))));
    policy.build_prompt = Some(Rc::new(|request: &AcpExecutionRequest| {
        antigravity_prompt(
            &request.command,
            request.images.as_deref().unwrap_or_default(),
        )
    }));
    policy.build_env = Some(Rc::new(move |request| {
        child_environment(&config, &request.env_overrides)
    }));
    policy.resolve_native_path = Some(Rc::new(create_antigravity_native_path));
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_listed_models() {
        let models = |available: Value| Some(json!({ "availableModels": available }));
        let listed = models(json!([{ "modelId": "gemini-4-neon-high" }]));
        assert_eq!(
            offered_model(listed.as_ref(), Some("gemini-4-neon-high")),
            Some("gemini-4-neon-high")
        );
        assert_eq!(
            offered_model(listed.as_ref(), Some("gemini-4-neon-low")),
            None
        );
        assert_eq!(
            offered_model(models(json!([])).as_ref(), Some("any")),
            Some("any")
        );
        assert_eq!(offered_model(None, Some("any")), Some("any"));
        assert_eq!(
            offered_model(models(json!(false)).as_ref(), Some("any")),
            None
        );
        let unnamed = models(json!(["gemini-4-neon-high"]));
        assert_eq!(
            offered_model(unnamed.as_ref(), Some("gemini-4-neon-high")),
            None
        );
        assert!(is_unlisted(unnamed.as_ref(), "gemini-4-neon-high"));
    }
}
