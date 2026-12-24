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
        AgentResolveCredentialRequest, AgentResolvedCredential, AgentScopedStorage,
    },
    resources::ExecutorResult,
};
use garcon_js::SystemClock;
use garcon_test_doubles::SilentLogger;

pub(crate) struct Host {
    root: String,
    pub environment: RefCell<Option<String>>,
    pub storage_root: RefCell<Option<PathBuf>>,
    pub storage_failure: Cell<bool>,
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
        garcon_base::private_file::async_directory_builder()
            .recursive(true)
            .create(&path)
            .await?;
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
impl AgentApiProviderReader for Host {
    async fn resolve_credential(
        &self,
        _: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        Err("Shell must not request credentials".into())
    }
}

pub(crate) fn host(root: &Path) -> (AgentHost, Rc<Host>) {
    let host = Rc::new(Host {
        root: root.to_str().unwrap().to_owned(),
        environment: RefCell::new(None),
        storage_root: RefCell::new(None),
        storage_failure: Cell::new(false),
    });
    (
        AgentHost {
            installer_locks: Default::default(),
            agent_id: "shell".into(),
            scope: garcon_interface::resources::AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "test-instance".into(),
                integration_id: "shell".into(),
            },
            logger: Rc::new(SilentLogger),
            storage: host.clone(),
            environment: host.clone(),
            proxy: Rc::new(garcon_interface::host::InheritProxy),
            api_providers: host.clone(),
        },
        host,
    )
}

pub(crate) fn store(host: &AgentHost) -> ShellNativeStore {
    ShellNativeStore::new(
        host.agent_id.clone(),
        host.storage.clone(),
        Rc::new(SystemClock),
    )
}

pub(crate) fn entries(directory: impl AsRef<Path>) -> Vec<String> {
    let mut names = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

pub(crate) fn integration_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> &'a AgentIntegrationError {
    error
        .downcast_ref::<AgentIntegrationError>()
        .expect("an agent integration error")
}

#[cfg(unix)]
#[tokio::test]
async fn storage_fixture_creates_private_parent_and_namespace() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let (_, storage) = host(root.path());
    let parent = root.path().join("storage");
    storage.storage_root.replace(Some(parent.clone()));
    storage.directory("shell").await.unwrap();
    for path in [parent.join("shell"), parent] {
        let metadata = tokio::fs::metadata(path).await.unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    }
}
