use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use garcon_base::path_boundary::realpath;
use garcon_base::workspace_lease::{
    ReleaseWorkspaceLeaseError, WorkspaceLease, WorkspaceLeaseCompromised, WorkspaceLeaseOptions,
    acquire_workspace_lease,
};
use garcon_contract::cli_runtime_paths::executor_data_directory;
use tokio::fs;

#[derive(Debug, thiserror::Error)]
#[error(
    "The executor directory is reserved for worker storage; choose a different controller workspace"
)]
struct ReservedExecutorDirectory;

pub struct ControllerLease {
    config: WorkspaceLease,
    workspace: Option<WorkspaceLease>,
}

impl ControllerLease {
    pub fn workspace_dir(&self) -> &Path {
        &self
            .workspace
            .as_ref()
            .unwrap_or(&self.config)
            .workspace_dir
    }

    pub async fn release(&self) -> Result<(), ReleaseWorkspaceLeaseError> {
        let workspace = match &self.workspace {
            Some(lease) => lease.release().await,
            None => Ok(()),
        };
        self.config.release().await?;
        workspace
    }
}

pub async fn acquire_controller_lease(
    config_dir: &Path,
    workspace_dir: &Path,
    on_compromised: Rc<dyn Fn(WorkspaceLeaseCompromised)>,
) -> Result<ControllerLease, Box<dyn Error>> {
    let options = || {
        let on_compromised = Rc::clone(&on_compromised);
        WorkspaceLeaseOptions {
            on_compromised: Some(Box::new(move |error| on_compromised(error))),
            ..Default::default()
        }
    };
    let config = acquire_workspace_lease(config_dir, options()).await?;
    let result = async {
        fs::create_dir_all(workspace_dir).await?;
        let canonical = realpath(workspace_dir).await?;
        let executor = PathBuf::from(executor_data_directory(
            &config.workspace_dir.to_string_lossy(),
        ));
        let executor = match realpath(&executor).await {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => executor,
            Err(error) => return Err(error.into()),
        };
        if canonical.starts_with(&executor) {
            return Err(Box::new(ReservedExecutorDirectory) as Box<dyn Error>);
        }
        if canonical == config.workspace_dir {
            return Ok(None);
        }
        Ok(Some(
            acquire_workspace_lease(workspace_dir, options()).await?,
        ))
    }
    .await;
    match result {
        Ok(workspace) => Ok(ControllerLease { config, workspace }),
        Err(error) => {
            config.release().await?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::workspace_lease::{AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME};
    use tokio::task::LocalSet;

    fn without_retries() -> WorkspaceLeaseOptions {
        WorkspaceLeaseOptions {
            retries: Some(0),
            ..Default::default()
        }
    }

    fn assert_in_use<T>(result: Result<T, AcquireWorkspaceLeaseError>) {
        assert!(matches!(result, Err(AcquireWorkspaceLeaseError::InUse(_))));
    }

    #[tokio::test]
    async fn allows_one_worker_alongside_one_controller_but_not_a_second_worker_including_aliases()
    {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().join("workspace-default");
                let worker_dir = root.path().join("executor");
                let controller = acquire_controller_lease(root.path(), &workspace, Rc::new(|_| {}))
                    .await
                    .unwrap();
                let worker = acquire_workspace_lease(&worker_dir, without_retries())
                    .await
                    .unwrap();
                assert_in_use(acquire_workspace_lease(&worker_dir, without_retries()).await);
                // The alias check needs unprivileged symlink creation.
                #[cfg(unix)]
                {
                    let alias = root.path().join("alias");
                    std::os::unix::fs::symlink(&worker_dir, &alias).unwrap();
                    assert_in_use(acquire_workspace_lease(&alias, without_retries()).await);
                }
                worker.release().await.unwrap();
                controller.release().await.unwrap();
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn one_controller_owns_the_config_directory_even_with_distinct_workspaces() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = root.path().join("config");
                let first = root.path().join("first");
                let second = root.path().join("second");
                let owner = acquire_controller_lease(&config, &first, Rc::new(|_| {}))
                    .await
                    .unwrap();
                let canonical = realpath(&config).await.unwrap();
                assert!(matches!(
                    acquire_controller_lease(&config, &second, Rc::new(|_| {}))
                        .await
                        .err()
                        .unwrap()
                        .downcast_ref::<AcquireWorkspaceLeaseError>(),
                    Some(AcquireWorkspaceLeaseError::InUse(error))
                        if error.workspace_dir == canonical
                ));
                assert_in_use(acquire_workspace_lease(&first, without_retries()).await);
                owner.release().await.unwrap();
                let owner = acquire_controller_lease(&config, &second, Rc::new(|_| {}))
                    .await
                    .unwrap();
                owner.release().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn holds_config_then_workspace_and_releases_both() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = root.path().join("config");
                let workspace = root.path().join("workspace");
                let lease = acquire_controller_lease(&config, &workspace, Rc::new(|_| {}))
                    .await
                    .unwrap();
                assert_eq!(lease.workspace_dir(), realpath(&workspace).await.unwrap());
                assert!(config.join(WORKSPACE_LOCK_NAME).is_dir());
                assert!(workspace.join(WORKSPACE_LOCK_NAME).is_dir());
                lease.release().await.unwrap();
                assert!(!config.join(WORKSPACE_LOCK_NAME).exists());
                assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn acquires_an_identical_config_workspace_path_only_once_and_cleans_up_partial_acquisition()
     {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let lease = acquire_controller_lease(root.path(), root.path(), Rc::new(|_| {}))
                    .await
                    .unwrap();
                assert!(lease.workspace.is_none());
                assert_eq!(lease.workspace_dir(), realpath(root.path()).await.unwrap());
                let config = root.path().join("other-config");
                assert!(matches!(
                    acquire_controller_lease(&config, root.path(), Rc::new(|_| {}))
                        .await
                        .err()
                        .unwrap()
                        .downcast_ref::<AcquireWorkspaceLeaseError>(),
                    Some(AcquireWorkspaceLeaseError::InUse(error))
                        if error.workspace_dir == lease.workspace_dir()
                ));
                let recovered = acquire_workspace_lease(&config, without_retries())
                    .await
                    .unwrap();
                recovered.release().await.unwrap();
                lease.release().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_controller_workspaces_in_reserved_worker_storage_even_when_the_worker_is_stopped()
     {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let executor = root.path().join("executor");
                fs::create_dir(&executor).await.unwrap();
                let workspaces = vec![executor.clone(), executor.join("nested")];
                // Keep the real-path checks on Windows without requiring symlink privileges.
                #[cfg(unix)]
                let workspaces = {
                    let mut workspaces = workspaces;
                    let alias = root.path().join("alias");
                    std::os::unix::fs::symlink(&executor, &alias).unwrap();
                    workspaces.push(alias);
                    workspaces
                };
                for workspace in workspaces {
                    let error = acquire_controller_lease(root.path(), &workspace, Rc::new(|_| {}))
                        .await
                        .err()
                        .unwrap();
                    assert!(error.is::<ReservedExecutorDirectory>());
                    assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
                    let recovered = acquire_workspace_lease(root.path(), without_retries())
                        .await
                        .unwrap();
                    recovered.release().await.unwrap();
                }
            })
            .await;
    }
}
