use std::{io::Write, path::Path, process::Stdio, time::Duration};

use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME, WorkspaceInUseError, WorkspaceLeaseOptions,
    acquire_workspace_lease,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::LocalSet;

const CHILD_WORKSPACE: &str = "GARCON_WORKSPACE_LEASE_TEST_CHILD";

async fn hold_in_child(path: &Path) -> Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace_lease::workspace_lease_child",
            "--nocapture",
        ])
        .env(CHILD_WORKSPACE, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut line = String::new();
            assert_ne!(
                stdout.read_line(&mut line).await.unwrap(),
                0,
                "child never acquired the lease"
            );
            if line.trim_end() == "acquired" {
                break;
            }
        }
    })
    .await
    .unwrap();
    child.stdout = Some(stdout.into_inner());
    child
}

#[tokio::test]
async fn workspace_lease_child() {
    let Some(path) = std::env::var_os(CHILD_WORKSPACE) else {
        return;
    };
    LocalSet::new()
        .run_until(async {
            let lease = acquire_workspace_lease(Path::new(&path), options())
                .await
                .unwrap();
            println!("acquired");
            std::io::stdout().flush().unwrap();
            let mut signal = [0];
            tokio::io::stdin().read_exact(&mut signal).await.unwrap();
            assert_eq!(signal, [b'r']);
            lease.release().await.unwrap();
        })
        .await;
}

fn options() -> WorkspaceLeaseOptions {
    WorkspaceLeaseOptions {
        retries: Some(0),
        stale_ms: Some(2_000),
        update_ms: Some(1_000),
        ..Default::default()
    }
}

#[tokio::test]
async fn allows_distinct_workspaces_concurrently() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let left = root.path().join("left");
            let right = root.path().join("right");
            let left_lease = acquire_workspace_lease(&left, options()).await.unwrap();
            let right_lease = acquire_workspace_lease(&right, options()).await.unwrap();
            assert!(left.join(WORKSPACE_LOCK_NAME).is_dir());
            assert!(right.join(WORKSPACE_LOCK_NAME).is_dir());
            right_lease.release().await.unwrap();
            assert!(left.join(WORKSPACE_LOCK_NAME).is_dir());
            left_lease.release().await.unwrap();
            assert!(!left.join(WORKSPACE_LOCK_NAME).exists());
            assert!(!right.join(WORKSPACE_LOCK_NAME).exists());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn recovers_a_stale_lease_after_the_owning_process_is_killed() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let mut child = hold_in_child(&workspace).await;
            child.kill().await.unwrap();
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            assert!(lock.is_dir());
            // Ages the abandoned directory without waiting for a wall-clock timeout.
            std::fs::File::open(&lock)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let lease = acquire_workspace_lease(&workspace, options())
                .await
                .unwrap();
            lease.release().await.unwrap();
            assert!(!lock.exists());
        })
        .await;
}

#[tokio::test]
async fn rejects_a_second_owner_and_allows_acquisition_after_release() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let mut child = hold_in_child(&workspace).await;
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            assert!(lock.is_dir());
            assert_eq!(std::fs::read_dir(&lock).unwrap().count(), 0);
            let Err(AcquireWorkspaceLeaseError::InUse(error)) =
                acquire_workspace_lease(&workspace, options()).await
            else {
                panic!("Child lease did not exclude the parent");
            };
            assert_eq!(WorkspaceInUseError::CODE, "WORKSPACE_IN_USE");
            assert_eq!(error.workspace_dir, workspace.canonicalize().unwrap());
            assert!(
                error
                    .to_string()
                    .ends_with("Lock file is already being held")
            );
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(b"r").await.unwrap();
            drop(stdin);
            assert!(
                tokio::time::timeout(Duration::from_secs(10), child.wait())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
            assert!(!lock.exists());
            let acquired = acquire_workspace_lease(&workspace, options())
                .await
                .unwrap();
            acquired.release().await.unwrap();
            acquired.release().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn canonicalizes_symlinked_workspace_paths() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let lease = acquire_workspace_lease(&workspace, options())
                .await
                .unwrap();
            #[cfg(unix)]
            let alias = {
                let alias = root.path().join("alias");
                std::os::unix::fs::symlink(&workspace, &alias).unwrap();
                alias
            };
            #[cfg(not(unix))]
            let alias = workspace.clone();
            assert!(workspace.join(WORKSPACE_LOCK_NAME).is_dir());
            let Err(AcquireWorkspaceLeaseError::InUse(error)) =
                acquire_workspace_lease(&alias, options()).await
            else {
                panic!("Alias acquired the same workspace twice");
            };
            assert_eq!(error.workspace_dir, workspace.canonicalize().unwrap());
            lease.release().await.unwrap();
            let alias_lease = acquire_workspace_lease(&alias, options()).await.unwrap();
            assert!(workspace.join(WORKSPACE_LOCK_NAME).is_dir());
            alias_lease.release().await.unwrap();
            assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
        })
        .await;
}
