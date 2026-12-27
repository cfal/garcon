use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::log::AgentLogger;
use garcon_contract::agent_execution::AgentCredentialReference;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::resources::{AgentResourceScope, ExecutorResult};

#[derive(Clone)]
pub struct AgentHost {
    pub installer_locks: Rc<garcon_base::keyed_lock::KeyedLock>,
    pub proxy: Rc<dyn AgentProxyReader>,
    pub agent_id: String,
    pub scope: AgentResourceScope,
    pub logger: Rc<dyn AgentLogger>,
    pub storage: Rc<dyn AgentScopedStorage>,
    pub environment: Rc<dyn AgentEnvironmentReader>,
    pub api_providers: Rc<dyn AgentApiProviderReader>,
}

#[async_trait(?Send)]
pub trait AgentScopedStorage {
    fn root_directory(&self) -> &str;
    async fn directory(&self, namespace: &str) -> ExecutorResult<String>;
    async fn claim_legacy_workspace_directory(
        &self,
        name: &str,
    ) -> ExecutorResult<AgentLegacyDirectoryClaim>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLegacyDirectoryClaim {
    pub moved: u64,
    pub skipped: u64,
}

#[async_trait(?Send)]
pub trait AgentProxyReader {
    async fn resolve(&self, signal: CancellationToken) -> ExecutorResult<ProviderProxyPolicy>;
}

pub struct InheritProxy;

#[async_trait(?Send)]
impl AgentProxyReader for InheritProxy {
    async fn resolve(&self, _signal: CancellationToken) -> ExecutorResult<ProviderProxyPolicy> {
        Ok(ProviderProxyPolicy::Inherit)
    }
}

pub trait AgentEnvironmentReader {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>>;
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AgentResolveCredentialRequest {
    pub reference: AgentCredentialReference,
    #[serde(skip)]
    pub signal: CancellationToken,
}

#[async_trait(?Send)]
pub trait AgentApiProviderReader {
    async fn resolve_credential(
        &self,
        request: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>>;
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentResolvedCredential {
    pub api_key: String,
    pub headers: IndexMap<String, String>,
}

impl std::fmt::Debug for AgentResolvedCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentResolvedCredential")
            .field("api_key", &"[redacted]")
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish()
    }
}
