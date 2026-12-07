//! The host of `server-agents/shell/src/__tests__/integration.test.ts` (TypeScript reference): private
//! storage below a temporary root, the process environment, and migration and
//! credential readers that must stay unused.

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::native_store::ShellNativeStore;
use async_trait::async_trait;
use garcon_interface::{
    errors::AgentIntegrationError,
    host::{
        AgentApiProviderReader, AgentEnvironmentReader, AgentHost, AgentLegacyDirectoryClaim,
        AgentLogger, AgentMigrationCommit, AgentMigrationStore, AgentResolveCredentialRequest,
        AgentResolvedCredential, AgentScopedStorage,
    },
    resources::ExecutorResult,
};
use garcon_js::{Number, SystemClock, json::Opaque};
use indexmap::IndexMap;

pub struct Host {
    root: String,
    /// Answers every environment read with this value while it is set.
    pub environment: RefCell<Option<String>>,
    /// Returns namespaces below this directory instead of the root.
    pub storage_root: RefCell<Option<PathBuf>>,
    /// Fails the next directory request.
    pub storage_failure: Cell<bool>,
}

impl AgentLogger for Host {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

impl AgentEnvironmentReader for Host {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(self
            .environment
            .borrow()
            .clone()
            .or_else(|| std::env::var(name).ok()))
    }
}

#[async_trait(?Send)]
impl AgentScopedStorage for Host {
    fn root_directory(&self) -> &str {
        &self.root
    }

    async fn directory(&self, namespace: &str) -> ExecutorResult<String> {
        if self.storage_failure.replace(false) {
            return Err("Synthetic startup failure".into());
        }
        let path = self
            .storage_root
            .borrow()
            .clone()
            .unwrap_or_else(|| PathBuf::from(&self.root))
            .join(namespace);
        let mut builder = tokio::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&path).await?;
        path.into_os_string()
            .into_string()
            .map_err(|_| "Test storage path is not Unicode".into())
    }

    async fn claim_legacy_workspace_directory(
        &self,
        _: &str,
    ) -> ExecutorResult<AgentLegacyDirectoryClaim> {
        Ok(AgentLegacyDirectoryClaim {
            moved: 0,
            skipped: 0,
        })
    }
}

#[async_trait(?Send)]
impl AgentMigrationStore for Host {
    async fn get_version(&self) -> ExecutorResult<Number> {
        Ok(Number(1.0))
    }

    async fn read(&self, _: &str) -> ExecutorResult<Option<Opaque>> {
        Ok(None)
    }

    async fn commit(&self, _: AgentMigrationCommit) -> ExecutorResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentApiProviderReader for Host {
    async fn resolve_credential(
        &self,
        _: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        Err("Shell must not request credentials".into())
    }
}

/// Builds the original's host over a root and returns it with its storage and
/// environment, which a test may change.
pub fn host(root: &Path) -> (AgentHost, Rc<Host>) {
    let host = Rc::new(Host {
        root: root.to_str().unwrap().to_owned(),
        environment: RefCell::new(None),
        storage_root: RefCell::new(None),
        storage_failure: Cell::new(false),
    });
    (
        AgentHost {
            agent_id: "shell".into(),
            scope: garcon_interface::resources::AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "test-instance".into(),
                integration_id: "shell".into(),
            },
            migrations: host.clone(),
            logger: host.clone(),
            storage: host.clone(),
            environment: host.clone(),
            api_providers: host.clone(),
        },
        host,
    )
}

/// A store built beside the integration, as the original tests build one.
pub fn store(host: &AgentHost) -> ShellNativeStore {
    ShellNativeStore::new(
        host.agent_id.clone(),
        host.storage.clone(),
        Rc::new(SystemClock),
    )
}

/// The names of the entries of a directory, in order.
pub fn entries(directory: impl AsRef<Path>) -> Vec<String> {
    let mut names = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

pub fn integration_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> &'a AgentIntegrationError {
    error
        .downcast_ref::<AgentIntegrationError>()
        .expect("an agent integration error")
}
