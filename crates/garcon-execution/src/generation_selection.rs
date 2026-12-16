use std::{future::Future, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::errors::abort_error;
use garcon_chats::carryover::compaction::{CarryOverCompactionAgents, CompactionSelection};
use garcon_contract::settings::GenerationSelectionUiSettings;
use garcon_interface::domain_error::DomainError;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog_service::AgentCatalogService,
    generation_config_source::{AgentGenerationSource, resolve_generation_context_for_selection},
    generation_effective::{EffectiveGenerationConfig, resolve_effective_generation_config},
    runtime_router::{SingleQueryOptions, SingleQueryService},
    session_loss_retry::{SessionLossRetrySignal, retry_after_session_loss},
    types::ExecutionOperationResult,
};
use garcon_chats::generation_limits::{GenerationRequestSignal, create_generation_request_signal};
use garcon_remote_client::directory::AgentDirectory;

#[derive(Clone)]
pub struct GenerationSelectionService {
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub query: Rc<SingleQueryService>,
}

impl GenerationSelectionService {
    pub async fn resolve(
        &self,
        selection: &GenerationSelectionUiSettings,
        signal: Option<&CancellationToken>,
    ) -> ExecutionOperationResult<Option<CompactionSelection>> {
        let persisted = persisted_compaction_selection(selection)?;
        let signal = signal.map(GenerationRequestSignal::without_timeout);
        let source = Rc::new(AgentGenerationSource {
            directory: self.directory.clone(),
            catalog: self.catalog.clone(),
        });
        let context =
            resolve_generation_context_for_selection(source, &persisted, signal.as_ref()).await?;
        Ok(compaction_selection(resolve_effective_generation_config(
            &persisted, &context,
        ))?)
    }
}

fn persisted_compaction_selection(
    selection: &GenerationSelectionUiSettings,
) -> Result<serde_json::Value, serde_json::Error> {
    let mut persisted = serde_json::to_value(selection)?;
    persisted["enabled"] = serde_json::Value::Bool(true);
    Ok(persisted)
}

fn compaction_selection(
    effective: Result<EffectiveGenerationConfig, DomainError>,
) -> Result<Option<CompactionSelection>, DomainError> {
    let effective = effective?;
    Ok(
        (effective.enabled && !effective.agent_id.is_empty() && !effective.model.is_empty())
            .then_some(CompactionSelection {
                executor_id: effective.executor_id,
                agent_id: effective.agent_id,
                model: effective.model,
                thinking_mode: effective.thinking_mode,
                api_provider_id: effective.api_provider_id,
                model_endpoint_id: effective.model_endpoint_id,
                model_protocol: effective.model_protocol,
            }),
    )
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
        retry_generation_query(
            |attempt| async move {
                self.query
                    .run(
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
                            signal: Some(&attempt),
                        },
                    )
                    .await
            },
            signal,
            Duration::from_millis(timeout_ms),
        )
        .await
    }
}

async fn retry_generation_query<T>(
    mut query: impl FnMut(CancellationToken) -> T,
    signal: Option<&CancellationToken>,
    timeout: Duration,
) -> ExecutionOperationResult<String>
where
    T: Future<Output = ExecutionOperationResult<String>>,
{
    retry_after_session_loss(
        || {
            let attempt = create_generation_request_signal(
                signal,
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            );
            let query = query(attempt.token().clone());
            async move {
                let result = query.await;
                drop(attempt);
                result
            }
        },
        signal.map(|token| SessionLossRetrySignal {
            token,
            reason: &abort_error,
        }),
    )
    .await
}

#[cfg(test)]
mod tests {
    use crate::generation_config_source::{GenerationContext, has_explicit_generation_selection};
    use garcon_cases::{CaseError, replay, round_tripped};
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn compaction_keeps_the_callers_explicit_opt_in_for_a_saved_model() {
        let settings = garcon_contract::settings::normalize_agent_switch_compaction_ui_settings(
            &json!({"enabled": true, "agentId": "synthetic", "model": "synthetic-model"}),
        )
        .unwrap();
        let persisted = persisted_compaction_selection(&settings.selection).unwrap();
        let effective =
            resolve_effective_generation_config(&persisted, &GenerationContext::default());
        let selected = compaction_selection(effective).unwrap().unwrap();
        assert_eq!(selected.model, "synthetic-model");
    }

    #[tokio::test(start_paused = true)]
    async fn every_replacement_attempt_gets_its_own_timeout_and_parent_cancellation() {
        use std::cell::Cell;

        use garcon_interface::errors::AgentDeliveryOutcome;
        use garcon_interface::errors::executor_disconnect::ExecutorSessionLostError;

        tokio::task::LocalSet::new()
            .run_until(async {
                let parent = CancellationToken::new();
                let calls = Cell::new(0);
                let retried = retry_generation_query(
                    |token| {
                        let first = calls.get() == 0;
                        calls.set(calls.get() + 1);
                        async move {
                            assert!(!token.is_cancelled());
                            if first {
                                tokio::time::sleep(Duration::from_millis(80)).await;
                                return Err(ExecutorSessionLostError::new(
                                    AgentDeliveryOutcome::NotDispatched,
                                    "synthetic session loss",
                                )
                                .into());
                            }
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            assert!(!token.is_cancelled());
                            token.cancelled().await;
                            Ok("replacement".into())
                        }
                    },
                    Some(&parent),
                    Duration::from_millis(100),
                );
                let value = tokio::time::timeout(Duration::from_millis(300), retried)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(value, "replacement");
                assert_eq!(calls.get(), 2);
                assert!(!parent.is_cancelled());

                retry_generation_query(
                    |token| {
                        parent.cancel();
                        async move {
                            assert!(token.is_cancelled());
                            Ok(String::new())
                        }
                    },
                    Some(&parent),
                    Duration::from_millis(100),
                )
                .await
                .unwrap();
            })
            .await;
    }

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
                let discovery =
                    round_tripped(name, args.get(1))?.expect("generation discovery fixture");
                let context = if has_explicit_generation_selection(&raw) {
                    GenerationContext::default()
                } else {
                    GenerationContext {
                        models_by_agent: fixture_map(&discovery["modelsByAgent"]),
                        generation_by_agent: fixture_map(&discovery["generationByAgent"]),
                        auth_by_agent: boolean_map(&discovery["authByAgent"], "authenticated"),
                        readiness_by_agent: boolean_map(&discovery["readinessByAgent"], "ready"),
                    }
                };
                Ok(
                    match compaction_selection(resolve_effective_generation_config(&raw, &context))
                    {
                        Ok(Some(selection)) => json!({"selection":{
                            "executorId":selection.executor_id, "agentId":selection.agent_id, "model":selection.model,
                            "apiProviderId":selection.api_provider_id, "modelEndpointId":selection.model_endpoint_id,
                            "modelProtocol":selection.model_protocol, "thinkingMode":selection.thinking_mode,
                        }}),
                        Ok(None) => json!({"selection":null}),
                        Err(error) => json!({"error":{
                            "code":error.code.as_str(),
                            "message":error.to_string(),
                        }}),
                    },
                )
            },
        );
    }

    fn fixture_map<T: serde::de::DeserializeOwned>(value: &Value) -> IndexMap<String, T> {
        if value.is_null() {
            IndexMap::new()
        } else {
            serde_json::from_value(value.clone()).expect("valid discovery fixture")
        }
    }

    fn boolean_map(value: &Value, key: &str) -> IndexMap<String, bool> {
        value
            .as_object()
            .into_iter()
            .flatten()
            .map(|(agent, mode)| (agent.clone(), mode[key] == Value::Bool(true)))
            .collect()
    }
}
