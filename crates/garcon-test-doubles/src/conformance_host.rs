use crate::{SilentLogger, TestEnvironment};
use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_interface::{
    host::{
        AgentApiProviderReader, AgentHost, AgentLegacyDirectoryClaim,
        AgentResolveCredentialRequest, AgentResolvedCredential, AgentScopedStorage,
    },
    resources::{AgentResourceScope, ExecutorResult},
};

struct Host(String);

#[async_trait(?Send)]
impl AgentScopedStorage for Host {
    fn root_directory(&self) -> &str {
        &self.0
    }
    async fn directory(&self, name: &str) -> ExecutorResult<String> {
        let path = Path::new(&self.0).join(name);
        tokio::fs::create_dir_all(&path).await?;
        path.into_os_string()
            .into_string()
            .map_err(|_| "Test storage path is not Unicode".into())
    }
    async fn claim_legacy_workspace_directory(
        &self,
        _: &str,
    ) -> ExecutorResult<AgentLegacyDirectoryClaim> {
        Err("Direct has no legacy directory claim".into())
    }
}

#[async_trait(?Send)]
impl AgentApiProviderReader for Host {
    async fn resolve_credential(
        &self,
        _: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        Err("unexpected credential lookup".into())
    }
}

pub fn conformance_host(agent_id: &str, root: &Path) -> ExecutorResult<AgentHost> {
    let test = Rc::new(Host(
        root.to_str().ok_or("Test root is not Unicode")?.into(),
    ));
    Ok(AgentHost {
        installer_locks: Default::default(),
        proxy: Rc::new(garcon_interface::host::InheritProxy),
        agent_id: agent_id.into(),
        scope: AgentResourceScope {
            executor_id: "local".into(),
            instance_id: "synthetic-instance".into(),
            integration_id: agent_id.into(),
        },
        logger: Rc::new(SilentLogger),
        storage: test.clone(),
        environment: Rc::new(TestEnvironment::default()),
        api_providers: test,
    })
}
