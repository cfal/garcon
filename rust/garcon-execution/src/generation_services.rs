//! Shared inputs for controller-owned generation operations.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::log::Logger;
use garcon_js::json::Opaque;
use garcon_stores::settings::SettingsStore;

use crate::{
    generation_config_source::GenerationDiscoveryAgents,
    generation_effective::EffectiveGenerationConfig,
    generation_limits::{GENERATION_PROVIDER_TIMEOUT_MS, GenerationRequestSignal},
    runtime_router::{SingleQueryOptions, SingleQueryService},
    types::ExecutionOperationResult,
};

#[async_trait(?Send)]
pub trait GenerationQuery {
    async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String>;
    fn runs_tools_without_permission(&self, agent_id: &str, executor_id: &str) -> bool;
}

#[async_trait(?Send)]
impl GenerationQuery for SingleQueryService {
    async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        SingleQueryService::run(self, prompt, options).await
    }

    fn runs_tools_without_permission(&self, agent_id: &str, executor_id: &str) -> bool {
        SingleQueryService::runs_tools_without_permission(self, agent_id, executor_id)
    }
}

pub trait GenerationUiSettings {
    fn ui_settings(&self) -> Opaque;
}

impl GenerationUiSettings for SettingsStore {
    fn ui_settings(&self) -> Opaque {
        SettingsStore::ui_settings(self)
    }
}

pub struct GenerationServices {
    pub settings: Rc<dyn GenerationUiSettings>,
    pub discovery: Rc<dyn GenerationDiscoveryAgents>,
    pub query: Rc<dyn GenerationQuery>,
    pub refinement_log: Option<Rc<dyn Logger>>,
}

pub(crate) fn query_options<'a>(
    selection: &'a EffectiveGenerationConfig,
    signal: &'a GenerationRequestSignal,
) -> SingleQueryOptions<'a> {
    SingleQueryOptions {
        executor_id: Some(&selection.executor_id),
        agent_id: &selection.agent_id,
        model: Some(&selection.model),
        api_provider_id: selection.api_provider_id.as_deref(),
        model_endpoint_id: selection.model_endpoint_id.as_deref(),
        thinking_mode: Some(selection.thinking_mode),
        agent_settings: None,
        timeout_ms: Some(GENERATION_PROVIDER_TIMEOUT_MS as f64),
        signal: Some(signal.token()),
    }
}
