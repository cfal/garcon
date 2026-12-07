//! Runs a one-shot query on the selected integration, without opening a chat.

use std::rc::Rc;

use garcon_base::keyed_lock::LockAborted;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope, chat_modes::ThinkingMode,
    execution_defaults::normalize_supported_thinking_mode,
};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::services::AgentSingleQueryRequest;
use garcon_js::Number;
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ModelSelectionInput,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    execution_planning::to_agent_endpoint_selection,
    session_loss_retry::{SessionLossRetrySignal, retry_after_session_loss},
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

use super::preparation::validate_endpoint_with_signal;

pub struct SingleQueryService {
    pub directory: Rc<AgentDirectory>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
}

pub struct SingleQueryOptions<'a> {
    pub executor_id: Option<&'a str>,
    pub agent_id: &'a str,
    pub model: Option<&'a str>,
    pub api_provider_id: Option<&'a str>,
    pub model_endpoint_id: Option<&'a str>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings: Option<&'a AgentSettingsEnvelope>,
    pub timeout_ms: Option<f64>,
    pub signal: Option<&'a CancellationToken>,
}

impl SingleQueryService {
    pub fn runs_tools_without_permission(&self, agent: &str, executor: &str) -> bool {
        self.directory
            .get(agent, Some(executor))
            .is_some_and(|integration| {
                integration
                    .single_query
                    .as_ref()
                    .is_some_and(|facet| facet.runs_tools_without_permission())
            })
    }

    pub async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        let agent = options.agent_id;
        let integration = self.directory.require(agent, options.executor_id)?;
        let single_query = integration
            .single_query
            .as_ref()
            .ok_or_else(|| format!("Single query unsupported for agent: {agent}"))?;
        let model = options.model.unwrap_or_default();
        let model_selected = !model.is_empty()
            || options.api_provider_id.is_some_and(|id| !id.is_empty())
            || options.model_endpoint_id.is_some_and(|id| !id.is_empty());
        let selection = if model_selected {
            let selection = self.endpoints.resolve_selection(ModelSelectionInput {
                executor_id: options.executor_id,
                agent_id: Some(agent),
                model,
                api_provider_id: options.api_provider_id,
                model_endpoint_id: options.model_endpoint_id,
            })?;
            validate_endpoint_with_signal(
                &self.endpoints,
                &integration,
                &selection,
                query_signal(options.signal),
                None,
            )
            .await?;
            Some(selection)
        } else {
            None
        };
        let settings = match options.agent_settings {
            Some(settings) => settings.clone(),
            None => integration.settings.defaults()?,
        };
        let thinking_mode = options
            .thinking_mode
            .map(|mode| Value::String(mode.as_str().into()))
            .unwrap_or(Value::Null);
        single_query
            .run(AgentSingleQueryRequest {
                prompt: prompt.into(),
                model: selection
                    .as_ref()
                    .map_or_else(|| model.to_owned(), |selection| selection.model.clone()),
                thinking_mode: normalize_supported_thinking_mode(
                    &thinking_mode,
                    &integration.descriptor.supported_thinking_modes,
                ),
                timeout_ms: options
                    .timeout_ms
                    .filter(|time| time.is_finite() && *time > 0.0)
                    .map(Number),
                settings: integration.settings.parse(settings)?,
                endpoint: match &selection {
                    Some(selection) => to_agent_endpoint_selection(&self.endpoints, selection)?,
                    None => None,
                },
                signal: AbortSignal::from_token(options.signal.cloned().unwrap_or_default()),
            })
            .await
    }

    pub async fn run_with_session_loss_retry(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        retry_after_session_loss(|| self.run(prompt, options), query_signal(options.signal)).await
    }
}

fn query_signal(signal: Option<&CancellationToken>) -> Option<SessionLossRetrySignal<'_>> {
    signal.map(|token| SessionLossRetrySignal {
        token,
        reason: &|| Box::new(LockAborted),
    })
}
