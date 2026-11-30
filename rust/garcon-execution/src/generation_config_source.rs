//! Ports `server/controller/settings/generation-config-source.ts`.

use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::try_join_all;
use garcon_base::{
    event_loop::{microtask_hop, spawn_started},
    log::{Logger, create_logger},
};
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::{AgentCatalogEntry, AgentGeneration, AgentModelOption},
};
use garcon_interface::integration::AgentIntegration;
use garcon_js::trim;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog_service::AgentCatalogService, directory::AgentDirectory,
    generation_limits::GenerationRequestSignal, types::ExecutionOperationResult,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GenerationContext {
    pub auth_by_agent: IndexMap<String, bool>,
    pub readiness_by_agent: IndexMap<String, bool>,
    pub models_by_agent: IndexMap<String, Vec<AgentModelOption>>,
    pub generation_by_agent: IndexMap<String, AgentGeneration>,
}

pub type AgentAuthMap = IndexMap<String, AgentAuthStatus>;
pub type AgentReadinessMap = IndexMap<String, AgentReadinessEntry>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReadinessEntry {
    pub ready: bool,
    pub native_ready: bool,
    pub endpoint_ready: bool,
    pub reason: String,
}

#[async_trait(?Send)]
pub trait GenerationDiscoveryAgents {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap>;
    async fn get_agent_readiness_map(
        &self,
        auth: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap>;
    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>>;
}

pub struct AgentGenerationSource {
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
}

impl AgentGenerationSource {
    pub async fn auth_status(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<Option<AgentAuthStatus>> {
        let integration = self
            .directory
            .list(executor_id)?
            .into_iter()
            .find(|integration| integration.descriptor.id == agent_id);
        match integration {
            Some(integration) => Ok(Some(integration_auth_status(&integration).await?)),
            None => Ok(None),
        }
    }

    pub async fn auth_status_map(
        &self,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<AgentAuthMap> {
        let probes = self
            .directory
            .list(executor_id)?
            .into_iter()
            .map(|integration| {
                let task = spawn_started(async move {
                    let status = integration_auth_status(&integration).await;
                    microtask_hop().await;
                    let status = status?;
                    Ok::<_, Box<dyn Error>>((integration.descriptor.id.clone(), status))
                });
                async move { task.await? }
            });
        let statuses = try_join_all(probes).await;
        microtask_hop().await;
        Ok(statuses?.into_iter().collect())
    }

    pub async fn readiness_map(
        &self,
        auth: &AgentAuthMap,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        let integrations = self.directory.list(executor_id)?;
        let probes = integrations.into_iter().map(|integration| {
            let catalog = self.catalog.clone();
            let executor = executor_id.map(str::to_owned);
            let status = auth.get(&integration.descriptor.id).cloned();
            let task = spawn_started(async move {
                let entry = if let Some(readiness) = &integration.readiness {
                    let availability = readiness.status(CancellationToken::new()).await;
                    microtask_hop().await;
                    let availability = availability?;
                    AgentReadinessEntry {
                        ready: availability.ready,
                        native_ready: availability.ready,
                        endpoint_ready: false,
                        reason: availability.reason,
                    }
                } else {
                    let native_ready = status.as_ref().is_some_and(|status| status.authenticated);
                    let endpoint_ready = integration.endpoints.is_some()
                        && catalog.has_endpoint_models(&integration.descriptor.id, executor.as_deref())?;
                    let reason = if endpoint_ready {
                        "At least one compatible API provider endpoint is configured."
                    } else if native_ready {
                        "Native agent authentication is available."
                    } else {
                        status.as_ref().and_then(|status| status.detail.as_deref())
                            .map(trim).filter(|detail| !detail.is_empty())
                            .unwrap_or("No native authentication or compatible API provider endpoint is configured.")
                    };
                    AgentReadinessEntry {
                        ready: native_ready || endpoint_ready,
                        native_ready,
                        endpoint_ready,
                        reason: reason.into(),
                    }
                };
                Ok::<_, Box<dyn Error>>((integration.descriptor.id.clone(), entry))
            });
            async move { task.await? }
        });
        let readiness = try_join_all(probes).await;
        microtask_hop().await;
        Ok(readiness?.into_iter().collect())
    }
}

async fn integration_auth_status(
    integration: &AgentIntegration,
) -> ExecutionOperationResult<AgentAuthStatus> {
    match &integration.auth {
        Some(auth) => auth.status(CancellationToken::new()).await,
        None => Ok(AgentAuthStatus {
            authenticated: false,
            can_reauth: false,
            label: integration.descriptor.label.clone(),
            source: AgentAuthSource::None,
            detail: None,
        }),
    }
}

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for AgentGenerationSource {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        self.auth_status_map(None).await
    }

    async fn get_agent_readiness_map(
        &self,
        auth: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.readiness_map(auth, None).await
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.catalog.get_agent_catalog_entries(None, &[]).await
    }
}

pub async fn resolve_generation_context(
    source: &dyn GenerationDiscoveryAgents,
) -> GenerationContext {
    let (catalog, auth) = futures::join!(
        source.get_agent_catalog_entries(),
        source.get_agent_auth_status_map(),
    );
    microtask_hop().await;
    let auth = discovery_result(auth, "auth");
    let readiness = source.get_agent_readiness_map(&auth).await;
    microtask_hop().await;
    let readiness = discovery_result(readiness, "readiness");
    let mut context = GenerationContext {
        auth_by_agent: auth
            .into_iter()
            .map(|(id, status)| (id, status.authenticated))
            .collect(),
        readiness_by_agent: readiness
            .into_iter()
            .map(|(id, status)| (id, status.ready))
            .collect(),
        ..GenerationContext::default()
    };
    for entry in discovery_result(catalog, "model") {
        context
            .models_by_agent
            .insert(entry.id.clone(), entry.models);
        if let Some(generation) = entry.generation {
            context.generation_by_agent.insert(entry.id, generation);
        }
    }
    context
}

fn discovery_result<T: Default>(result: ExecutionOperationResult<T>, activity: &str) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            create_logger("settings:generation-config-source")
                .warn(&format!("generation {activity} discovery failed: {error}"));
            T::default()
        }
    }
}

pub fn has_explicit_generation_selection(persisted: &Value) -> bool {
    ["agentId", "model"].iter().all(|key| {
        persisted[*key]
            .as_str()
            .is_some_and(|value| !trim(value).is_empty())
    })
}

pub async fn resolve_generation_context_for_selection(
    source: Rc<dyn GenerationDiscoveryAgents>,
    persisted: &Value,
    signal: Option<&GenerationRequestSignal>,
) -> ExecutionOperationResult<GenerationContext> {
    if let Some(signal) = signal {
        signal.check()?;
    }
    if has_explicit_generation_selection(persisted) {
        return Ok(GenerationContext::default());
    }
    discover(source, signal).await
}

pub async fn resolve_generation_contexts_for_selections(
    source: Rc<dyn GenerationDiscoveryAgents>,
    persisted: &[&Value],
    signal: Option<&GenerationRequestSignal>,
) -> ExecutionOperationResult<Vec<GenerationContext>> {
    if let Some(signal) = signal {
        signal.check()?;
    }
    let explicit: Vec<_> = persisted
        .iter()
        .map(|value| has_explicit_generation_selection(value))
        .collect();
    let discovered = if explicit.iter().all(|explicit| *explicit) {
        GenerationContext::default()
    } else {
        discover(source, signal).await?
    };
    Ok(explicit
        .into_iter()
        .map(|explicit| {
            if explicit {
                GenerationContext::default()
            } else {
                discovered.clone()
            }
        })
        .collect())
}

async fn discover(
    source: Rc<dyn GenerationDiscoveryAgents>,
    signal: Option<&GenerationRequestSignal>,
) -> ExecutionOperationResult<GenerationContext> {
    let Some(signal) = signal else {
        return Ok(resolve_generation_context(source.as_ref()).await);
    };
    // Cancellation stops the wait, not the already-started discovery.
    let discovery = spawn_started(async move { resolve_generation_context(source.as_ref()).await });
    tokio::select! {
        biased;
        _ = signal.token().cancelled() => Err(signal.abort_error()),
        context = discovery => Ok(context?),
    }
}
