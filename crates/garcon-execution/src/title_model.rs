//! Resolves the model used for automatic and on-demand title generation.

use std::rc::Rc;

use garcon_base::log::{Logger, create_logger};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    generation_config_source::{
        GenerationContext, GenerationDiscoveryAgents, SettingsGenerationDiscovery,
        resolve_automatic_title_generation_context, resolve_generation_context_for_selection,
    },
    generation_effective::{EffectiveGenerationConfig, resolve_effective_generation_config},
    generation_limits::{
        GENERATION_PROVIDER_TIMEOUT_MS, GenerationRequestSignal, create_generation_request_signal,
    },
    types::ExecutionOperationResult,
};

pub const TITLE_MODEL_UNAVAILABLE_MESSAGE: &str =
    "Title generation is unavailable because no generation model is configured or ready.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleModelUse {
    Automatic,
    OnDemand,
}

pub struct TitleModelQuery {
    pub selection: EffectiveGenerationConfig,
    pub signal: GenerationRequestSignal,
}

pub trait TitleModelDiscovery: GenerationDiscoveryAgents + SettingsGenerationDiscovery {}
impl<T: GenerationDiscoveryAgents + SettingsGenerationDiscovery> TitleModelDiscovery for T {}

pub async fn resolve_automatic_title_model_query(
    source: Rc<dyn SettingsGenerationDiscovery>,
    persisted: &Value,
    external_signal: Option<&CancellationToken>,
) -> ExecutionOperationResult<Option<TitleModelQuery>> {
    if persisted["enabled"] == Value::Bool(false) {
        return Ok(None);
    }
    let signal = create_generation_request_signal(external_signal, GENERATION_PROVIDER_TIMEOUT_MS);
    let context = resolve_automatic_title_generation_context(source, persisted, &signal).await?;
    title_model_query(persisted, &context, TitleModelUse::Automatic, signal)
}

pub async fn resolve_on_demand_title_model_query(
    source: Rc<dyn GenerationDiscoveryAgents>,
    persisted: &Value,
    external_signal: Option<&CancellationToken>,
) -> ExecutionOperationResult<Option<TitleModelQuery>> {
    let signal = create_generation_request_signal(external_signal, GENERATION_PROVIDER_TIMEOUT_MS);
    let context =
        resolve_generation_context_for_selection(source, persisted, Some(&signal)).await?;
    title_model_query(
        &on_demand_title_selection(persisted),
        &context,
        TitleModelUse::OnDemand,
        signal,
    )
}

fn title_model_query(
    persisted: &Value,
    context: &GenerationContext,
    usage: TitleModelUse,
    signal: GenerationRequestSignal,
) -> ExecutionOperationResult<Option<TitleModelQuery>> {
    let selection = resolve_effective_generation_config(persisted, context)?;
    if !selection.enabled {
        return Ok(None);
    }
    if selection.agent_id.is_empty() || selection.model.is_empty() {
        if usage == TitleModelUse::Automatic {
            create_logger("settings:title-model").warn(&format!(
                "chat-title: generation failed: {TITLE_MODEL_UNAVAILABLE_MESSAGE}"
            ));
        }
        return Ok(None);
    }
    Ok(Some(TitleModelQuery { selection, signal }))
}

fn on_demand_title_selection(persisted: &Value) -> Value {
    let mut settings = persisted.as_object().cloned().unwrap_or_default();
    let has_saved_target = ["agentId", "model", "apiProviderId", "modelEndpointId"]
        .iter()
        .any(|key| settings.get(*key).is_some_and(Value::is_string));
    // A manual request enables a saved target. Otherwise readiness decides.
    if has_saved_target {
        settings.insert("enabled".into(), Value::Bool(true));
    } else {
        settings.shift_remove("enabled");
    }
    Value::Object(settings)
}
