//! The generation context: agent readiness, auth, and the model inventory that
//! generation settings resolve against.

use std::{collections::HashSet, error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::try_join_all;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::{AgentCatalogEntry, AgentGeneration, AgentModelOption},
    settings::{GENERATION_UI_SETTING_KEYS, generation_selection_executor_error},
};
use garcon_interface::integration::AgentIntegration;
use garcon_js::trim;
use indexmap::{IndexMap, IndexSet};
use serde::Serialize;
use serde_json::Value;
use tokio::task::spawn_local;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog_service::{AgentCatalogService, AgentModelQuery},
    generation_effective::{
        generation_catalog_needed, is_auto_candidate, needs_generation_availability,
        resolve_effective_generation_config,
    },
    generation_limits::GenerationRequestSignal,
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GenerationContext {
    pub auth_by_agent: IndexMap<String, bool>,
    pub readiness_by_agent: IndexMap<String, bool>,
    pub models_by_agent: IndexMap<String, Vec<AgentModelOption>>,
    pub generation_by_agent: IndexMap<String, AgentGeneration>,
}

pub type AgentAuthMap = IndexMap<String, AgentAuthStatus>;
pub type AgentReadinessMap = IndexMap<String, AgentReadinessEntry>;
pub type GenerationInventory = IndexMap<String, Option<AgentGeneration>>;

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

#[async_trait(?Send)]
pub trait SettingsGenerationDiscovery {
    fn local_generation_inventory(&self) -> ExecutionOperationResult<GenerationInventory>;
    async fn auth_for(&self, agents: &HashSet<String>) -> ExecutionOperationResult<AgentAuthMap>;
    async fn readiness_for(
        &self,
        auth: &AgentAuthMap,
        agents: &HashSet<String>,
    ) -> ExecutionOperationResult<AgentReadinessMap>;
    async fn catalog_for(&self, agent: &str)
    -> ExecutionOperationResult<Option<AgentCatalogEntry>>;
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
        self.auth_for_agents(executor_id, None).await
    }

    async fn auth_for_agents(
        &self,
        executor_id: Option<&str>,
        agents: Option<&HashSet<String>>,
    ) -> ExecutionOperationResult<AgentAuthMap> {
        let probes = self
            .directory
            .list(executor_id)?
            .into_iter()
            .filter(|integration| agents.is_none_or(|ids| ids.contains(&integration.descriptor.id)))
            .map(|integration| {
                let task = spawn_local(async move {
                    let status = integration_auth_status(&integration).await?;
                    Ok::<_, Box<dyn Error>>((integration.descriptor.id.clone(), status))
                });
                async move { task.await? }
            });
        let statuses = try_join_all(probes).await;
        Ok(statuses?.into_iter().collect())
    }

    pub async fn readiness_map(
        &self,
        auth: &AgentAuthMap,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.readiness_for_agents(auth, executor_id, None).await
    }

    async fn readiness_for_agents(
        &self,
        auth: &AgentAuthMap,
        executor_id: Option<&str>,
        agents: Option<&HashSet<String>>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        let integrations = self.directory.list(executor_id)?;
        let probes = integrations
            .into_iter()
            .filter(|integration| agents.is_none_or(|ids| ids.contains(&integration.descriptor.id)))
            .map(|integration| {
            let catalog = self.catalog.clone();
            let executor = executor_id.map(str::to_owned);
            let status = auth.get(&integration.descriptor.id).cloned();
            let task = spawn_local(async move {
                let entry = if let Some(readiness) = &integration.readiness {
                    let availability = readiness.status(CancellationToken::new()).await?;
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
        Ok(readiness?.into_iter().collect())
    }
}

#[async_trait(?Send)]
impl SettingsGenerationDiscovery for AgentGenerationSource {
    fn local_generation_inventory(&self) -> ExecutionOperationResult<GenerationInventory> {
        Ok(self
            .directory
            .list(None)?
            .into_iter()
            .map(|integration| {
                (
                    integration.descriptor.id.clone(),
                    integration
                        .catalog
                        .generation()
                        .map(|generation| AgentGeneration {
                            priority: generation.priority,
                            model: generation.model.clone(),
                        }),
                )
            })
            .collect())
    }

    async fn auth_for(&self, agents: &HashSet<String>) -> ExecutionOperationResult<AgentAuthMap> {
        self.auth_for_agents(None, Some(agents)).await
    }

    async fn readiness_for(
        &self,
        auth: &AgentAuthMap,
        agents: &HashSet<String>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.readiness_for_agents(auth, None, Some(agents)).await
    }

    async fn catalog_for(
        &self,
        agent: &str,
    ) -> ExecutionOperationResult<Option<AgentCatalogEntry>> {
        self.catalog
            .get_agent_catalog_entry(agent, AgentModelQuery::default())
            .await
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
    let auth = discovery_result(auth, "auth");
    let readiness = source.get_agent_readiness_map(&auth).await;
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

pub async fn resolve_settings_generation_contexts(
    source: &dyn SettingsGenerationDiscovery,
    ui: &Value,
) -> ExecutionOperationResult<[GenerationContext; GENERATION_UI_SETTING_KEYS.len()]> {
    resolve_demanded_generation_contexts(
        source,
        GENERATION_UI_SETTING_KEYS.map(|key| (&ui[key], key == "chatTitle")),
    )
    .await
}

pub async fn resolve_automatic_title_generation_context(
    source: Rc<dyn SettingsGenerationDiscovery>,
    persisted: &Value,
    signal: &GenerationRequestSignal,
) -> ExecutionOperationResult<GenerationContext> {
    signal.check()?;
    if has_explicit_generation_selection(persisted)
        || generation_selection_executor_error(persisted).is_some()
    {
        return Ok(GenerationContext::default());
    }
    let persisted = persisted.clone();
    // Cancellation stops the wait, not the already-started discovery.
    let discovery = spawn_local(async move {
        let [context] =
            resolve_demanded_generation_contexts(source.as_ref(), [(&persisted, true)]).await?;
        Ok::<_, Box<dyn Error>>(context)
    });
    tokio::select! {
        biased;
        _ = signal.token().cancelled() => Err(signal.abort_error()),
        context = discovery => context?,
    }
}

async fn resolve_demanded_generation_contexts<const N: usize>(
    source: &dyn SettingsGenerationDiscovery,
    selections: [(&Value, bool); N],
) -> ExecutionOperationResult<[GenerationContext; N]> {
    let demand = selections.map(|(persisted, uses_enabled)| {
        (!has_explicit_generation_selection(persisted)
            && generation_selection_executor_error(persisted).is_none())
        .then_some((
            persisted,
            needs_generation_availability(persisted, uses_enabled),
        ))
    });
    if demand.iter().all(Option::is_none) {
        return Ok(demand.map(|_| GenerationContext::default()));
    }

    let inventory = discovery_result(source.local_generation_inventory(), "model");
    let mut context = GenerationContext {
        generation_by_agent: inventory
            .iter()
            .filter_map(|(id, generation)| Some((id.clone(), generation.clone()?)))
            .collect(),
        // The no-ready-agent fallback uses inventory keys even when no models were listed.
        models_by_agent: inventory
            .keys()
            .map(|id| (id.clone(), Vec::new()))
            .collect(),
        ..GenerationContext::default()
    };
    let agents: HashSet<_> = context
        .generation_by_agent
        .iter()
        .filter(|(_, generation)| is_auto_candidate(generation))
        .map(|(id, _)| id.clone())
        .collect();
    if !agents.is_empty()
        && demand
            .iter()
            .flatten()
            .any(|(_, availability)| *availability)
    {
        let auth = discovery_result(source.auth_for(&agents).await, "auth");
        let readiness = discovery_result(source.readiness_for(&auth, &agents).await, "readiness");
        context.auth_by_agent = auth
            .into_iter()
            .map(|(id, status)| (id, status.authenticated))
            .collect();
        context.readiness_by_agent = readiness
            .into_iter()
            .map(|(id, status)| (id, status.ready))
            .collect();
    }

    let mut catalogs = IndexSet::new();
    for (persisted, _) in demand.iter().flatten() {
        let selected = resolve_effective_generation_config(persisted, &context)?;
        if inventory.contains_key(&selected.agent_id)
            && generation_catalog_needed(persisted, &selected.agent_id, &context)
        {
            catalogs.insert(selected.agent_id);
        }
    }
    let entries = discovery_result(
        try_join_all(catalogs.iter().map(|id| source.catalog_for(id))).await,
        "model",
    );
    for entry in entries.into_iter().flatten() {
        context.models_by_agent.insert(entry.id, entry.models);
    }
    Ok(demand.map(|selection| selection.map(|_| context.clone()).unwrap_or_default()))
}

async fn discover(
    source: Rc<dyn GenerationDiscoveryAgents>,
    signal: Option<&GenerationRequestSignal>,
) -> ExecutionOperationResult<GenerationContext> {
    let Some(signal) = signal else {
        return Ok(resolve_generation_context(source.as_ref()).await);
    };
    // Cancellation stops the wait, not the already-started discovery.
    let discovery = spawn_local(async move { resolve_generation_context(source.as_ref()).await });
    tokio::select! {
        biased;
        _ = signal.token().cancelled() => Err(signal.abort_error()),
        context = discovery => Ok(context?),
    }
}
