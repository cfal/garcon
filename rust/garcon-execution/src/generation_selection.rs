//! Resolves generation settings and dispatches carryover queries on the chosen
//! executor. An explicit agent and model never require Local discovery.

use std::{collections::HashMap, rc::Rc};

use async_trait::async_trait;
use futures::future::{LocalBoxFuture, try_join_all};
use garcon_base::{domain_error::DomainError, keyed_lock::LockAborted, log::Logger};
use garcon_chats::carryover::compaction::{CarryOverCompactionAgents, CompactionSelection};
use garcon_contract::{
    agents::{AgentGeneration, AgentModelOption},
    chat_modes::ThinkingMode,
    executors::parse_executor_id,
    settings::{GenerationSelectionUiSettings, generation_selection_executor_error},
};
use garcon_interface::integration::AgentIntegration;
use garcon_js::trim;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog_service::AgentCatalogService,
    directory::AgentDirectory,
    runtime_router::{SingleQueryOptions, SingleQueryService},
    types::ExecutionOperationResult,
};

#[derive(Clone)]
pub struct GenerationSelectionService {
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub query: Rc<SingleQueryService>,
    pub logger: Rc<dyn Logger>,
}

#[derive(Default)]
struct GenerationContext {
    models: HashMap<String, Vec<AgentModelOption>>,
    generation: HashMap<String, AgentGeneration>,
    authenticated: HashMap<String, bool>,
    ready: HashMap<String, bool>,
}

impl GenerationSelectionService {
    pub async fn resolve(
        &self,
        selection: &GenerationSelectionUiSettings,
        signal: Option<&CancellationToken>,
    ) -> ExecutionOperationResult<Option<CompactionSelection>> {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(LockAborted.into());
        }
        let context = if has_explicit_selection(selection) {
            GenerationContext::default()
        } else {
            let service = self.clone();
            // Cancellation detaches the discovery waiter, not the shared reads.
            let discovery = tokio::task::spawn_local(async move { service.discover().await });
            if let Some(signal) = signal {
                tokio::select! {
                    biased;
                    () = signal.cancelled() => return Err(LockAborted.into()),
                    result = discovery => result?,
                }
            } else {
                discovery.await?
            }
        };
        select_generation(selection, &context)
    }

    async fn discover(&self) -> GenerationContext {
        let (catalog, auth) = tokio::join!(
            self.catalog.get_agent_catalog_entries(None, &[]),
            self.read_local_agents(|integration| Box::pin(async move {
                match &integration.auth {
                    Some(auth) => Ok(auth.status(CancellationToken::new()).await?.authenticated),
                    None => Ok(false),
                }
            })),
        );
        let authenticated = Rc::new(self.discovery_result("auth", auth));
        let readiness = self
            .read_local_agents({
                let catalog = self.catalog.clone();
                let auth = authenticated.clone();
                move |integration| {
                    let catalog = catalog.clone();
                    let auth = auth.clone();
                    Box::pin(async move {
                        if let Some(readiness) = &integration.readiness {
                            return Ok(readiness.status(CancellationToken::new()).await?.ready);
                        }
                        let agent = &integration.descriptor.id;
                        let endpoint_ready = integration.endpoints.is_some()
                            && catalog.has_endpoint_models(agent, None)?;
                        Ok(auth.get(agent) == Some(&true) || endpoint_ready)
                    })
                }
            })
            .await;
        let mut context = GenerationContext {
            authenticated: Rc::unwrap_or_clone(authenticated),
            ready: self.discovery_result("readiness", readiness),
            ..Default::default()
        };
        for entry in self.discovery_result("model", catalog) {
            if let Some(generation) = entry.generation {
                context.generation.insert(entry.id.clone(), generation);
            }
            context.models.insert(entry.id, entry.models);
        }
        context
    }

    fn discovery_result<T: Default>(&self, kind: &str, result: ExecutionOperationResult<T>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => {
                self.logger
                    .warn(&format!("generation {kind} discovery failed: {error}"));
                T::default()
            }
        }
    }

    async fn read_local_agents<T: 'static>(
        &self,
        read: impl Fn(Rc<AgentIntegration>) -> LocalBoxFuture<'static, ExecutionOperationResult<T>>,
    ) -> ExecutionOperationResult<HashMap<String, T>> {
        let integrations = self.directory.list(None)?;
        let tasks = integrations.into_iter().map(|integration| {
            let agent = integration.descriptor.id.clone();
            let read = read(integration);
            let task = tokio::task::spawn_local(read);
            async move { Ok::<_, Box<dyn std::error::Error>>((agent, task.await??)) }
        });
        Ok(try_join_all(tasks).await?.into_iter().collect())
    }
}

#[async_trait(?Send)]
impl CarryOverCompactionAgents for GenerationSelectionService {
    async fn resolve_compaction_selection(
        &self,
        selection: &GenerationSelectionUiSettings,
        signal: Option<&CancellationToken>,
    ) -> ExecutionOperationResult<Option<CompactionSelection>> {
        self.resolve(selection, signal).await
    }

    fn single_query_runs_tools_without_permission(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> bool {
        self.query
            .runs_tools_without_permission(agent_id, executor_id)
    }

    async fn run_single_query_with_session_loss_retry(
        &self,
        prompt: &str,
        selection: &CompactionSelection,
        timeout_ms: u64,
        signal: Option<&CancellationToken>,
    ) -> ExecutionOperationResult<String> {
        self.query
            .run_with_session_loss_retry(
                prompt,
                &SingleQueryOptions {
                    executor_id: Some(&selection.executor_id),
                    agent_id: &selection.agent_id,
                    model: Some(&selection.model),
                    api_provider_id: selection.api_provider_id.as_deref(),
                    model_endpoint_id: selection.model_endpoint_id.as_deref(),
                    thinking_mode: Some(selection.thinking_mode),
                    agent_settings: None,
                    timeout_ms: Some(timeout_ms as f64),
                    signal,
                },
            )
            .await
    }
}

fn select_generation(
    selection: &GenerationSelectionUiSettings,
    context: &GenerationContext,
) -> ExecutionOperationResult<Option<CompactionSelection>> {
    let empty = GenerationContext::default();
    let context = if has_explicit_selection(selection) {
        &empty
    } else {
        context
    };
    let raw = serde_json::to_value(selection)?;
    if let Some(reason) = generation_selection_executor_error(&raw) {
        return Err(DomainError::new_validation(reason).into());
    }
    let executor_id = parse_executor_id(&raw["executorId"])
        .ok_or_else(|| DomainError::new_validation("Invalid executor ID"))?;
    let discovered = context
        .generation
        .iter()
        .filter_map(|(agent, generation)| {
            let eligible = generation.priority.0.is_finite()
                && !generation.model.is_empty()
                && (context.authenticated.get(agent) == Some(&true)
                    || context.ready.get(agent) == Some(&true));
            eligible.then_some((agent.as_str(), generation.priority.0))
        })
        .min_by(|(left, left_priority), (right, right_priority)| {
            left_priority
                .total_cmp(right_priority)
                .then(left.cmp(right))
        });
    let agent = selection
        .agent_id
        .as_deref()
        .or_else(|| discovered.map(|(agent, _)| agent))
        .or_else(|| context.generation.keys().map(String::as_str).min())
        .or_else(|| context.models.keys().map(String::as_str).min());
    let Some(agent_id) = agent else {
        return Ok(None);
    };
    let generation = context
        .generation
        .get(agent_id)
        .map(|generation| generation.model.as_str());
    let models = context
        .models
        .get(agent_id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let requested = selection
        .model
        .as_deref()
        .filter(|model| !trim(model).is_empty())
        .filter(|model| {
            models.is_empty()
                || generation == Some(*model)
                || models.iter().any(|option| {
                    option.value == *model || option.raw_model.as_deref() == Some(*model)
                })
        });
    let model = requested
        .or(generation.filter(|model| !model.is_empty()))
        .or_else(|| models.first().map(|model| model.value.as_str()));
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(CompactionSelection {
        executor_id,
        agent_id: agent_id.into(),
        model: model.into(),
        thinking_mode: selection.thinking_mode.unwrap_or(ThinkingMode::None),
        api_provider_id: requested
            .and(selection.api_provider_id.as_deref())
            .map(str::to_owned),
        model_endpoint_id: requested
            .and(selection.model_endpoint_id.as_deref())
            .map(str::to_owned),
        model_protocol: requested.and(selection.model_protocol.as_option()).copied(),
    }))
}

fn has_explicit_selection(selection: &GenerationSelectionUiSettings) -> bool {
    selection
        .agent_id
        .as_deref()
        .is_some_and(|agent| !trim(agent).is_empty())
        && selection
            .model
            .as_deref()
            .is_some_and(|model| !trim(model).is_empty())
}

#[cfg(test)]
mod tests {
    use garcon_base::domain_error::as_domain_error;
    use garcon_cases::{CaseError, replay, round_tripped};
    use garcon_contract::settings::normalize_agent_switch_compaction_ui_settings;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn generation_selection_matches_bun() {
        replay(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/cases/generation-selection"
            ),
            |name, args| {
                if name != "generationSelectionTrace" {
                    return Err(CaseError::unhandled(name));
                }
                let raw = round_tripped(name, args.first())?.expect("generation settings fixture");
                let settings = normalize_agent_switch_compaction_ui_settings(&raw)
                    .expect("generation settings");
                let discovery =
                    round_tripped(name, args.get(1))?.expect("generation discovery fixture");
                let context = GenerationContext {
                    models: fixture_map(&discovery["modelsByAgent"]),
                    generation: fixture_map(&discovery["generationByAgent"]),
                    authenticated: boolean_map(&discovery["authByAgent"], "authenticated"),
                    ready: boolean_map(&discovery["readinessByAgent"], "ready"),
                };
                Ok(match select_generation(&settings.selection, &context) {
                    Ok(Some(selection)) => json!({"selection":{
                        "executorId":selection.executor_id, "agentId":selection.agent_id, "model":selection.model,
                        "apiProviderId":selection.api_provider_id, "modelEndpointId":selection.model_endpoint_id,
                        "modelProtocol":selection.model_protocol, "thinkingMode":selection.thinking_mode,
                    }}),
                    Ok(None) => json!({"selection":null}),
                    Err(error) => json!({"error":{
                        "code":as_domain_error(error.as_ref()).map(|error| error.code.as_str()),
                        "message":error.to_string(),
                    }}),
                })
            },
        );
    }

    fn fixture_map<T: serde::de::DeserializeOwned>(value: &Value) -> HashMap<String, T> {
        if value.is_null() {
            HashMap::new()
        } else {
            serde_json::from_value(value.clone()).expect("valid discovery fixture")
        }
    }

    fn boolean_map(value: &Value, key: &str) -> HashMap<String, bool> {
        value
            .as_object()
            .into_iter()
            .flatten()
            .map(|(agent, mode)| (agent.clone(), mode[key] == Value::Bool(true)))
            .collect()
    }
}
