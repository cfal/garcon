use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::agent_execution::AgentCredentialReference;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::resources::{AgentResourceScope, ExecutorResult};

#[derive(Clone)]
pub struct AgentHost {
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

pub trait AgentLogger {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>);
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResolvedCredential {
    pub kind: String,
    pub value: String,
}
