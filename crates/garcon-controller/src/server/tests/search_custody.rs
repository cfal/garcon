use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use garcon_base::{
    panic_containment::test_fault,
    workspace_lease::{
        AcquireWorkspaceLeaseError, WorkspaceLease, WorkspaceLeaseOptions, acquire_workspace_lease,
    },
};
use garcon_search::{fault_points, schema::open_or_create_search_database};
use garcon_stores::settings::SettingsFeaturePatch;
use rusqlite::Connection;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    task::LocalSet,
    time::{Duration, sleep, timeout},
};

use super::{Controller, config};

const WAIT: Duration = Duration::from_secs(30);
const OUTGOING: &str = "GARCON_SEARCH_CUSTODY_OUTGOING";
const NOT_RELEASED: &str =
    "The transcript search index was not closed; the workspace lease is kept";

#[derive(Clone, Copy, Debug)]
enum StartupRemoval {
    SchemaRecreation,
    DisabledIndexDeletion,
}

fn search_directory(workspace: &Path) -> PathBuf {
    workspace.join("transcript-search")
}

fn index_file(workspace: &Path) -> PathBuf {
    search_directory(workspace).join("index.sqlite")
}

fn test_name(test: &str) -> String {
    format!(
        "{}::{test}",
        module_path!()
            .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
            .unwrap()
    )
}

async fn try_lease(workspace: &Path) -> Option<WorkspaceLease> {
    match acquire_workspace_lease(
        workspace,
        WorkspaceLeaseOptions {
            retries: Some(0),
            ..Default::default()
        },
    )
    .await
    {
        Ok(lease) => Some(lease),
        Err(AcquireWorkspaceLeaseError::InUse(_)) => None,
        Err(error) => panic!("workspace lease error: {error}"),
    }
}

async fn successor_lease(workspace: &Path) -> WorkspaceLease {
    timeout(WAIT, async {
        loop {
            if let Some(lease) = try_lease(workspace).await {
                break lease;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the outgoing controller never released the workspace lease")
}

async fn enable_search(controller: &Controller) {
    controller
        .chats()
        .search_settings()
        .set_enabled(true, SettingsFeaturePatch::default())
        .await
        .unwrap();
}

async fn prepare(root: &Path, removal: StartupRemoval) {
    let workspace = config(root).workspace_dir;
    match removal {
        StartupRemoval::SchemaRecreation => {
            let controller = Controller::start_without_local(config(root)).await.unwrap();
            enable_search(&controller).await;
            controller.shutdown().await.unwrap();
            Connection::open(index_file(&workspace))
                .unwrap()
                .pragma_update(None, "user_version", 11)
                .unwrap();
        }
        StartupRemoval::DisabledIndexDeletion => {
            Controller::start_without_local(config(root))
                .await
                .unwrap()
                .shutdown()
                .await
                .unwrap();
            std::fs::create_dir_all(search_directory(&workspace)).unwrap();
            std::fs::write(index_file(&workspace), b"outgoing index").unwrap();
        }
    }
}

async fn assert_successor_index_survives(workspace: &Path) {
    let successor = successor_lease(workspace).await;
    assert!(!index_file(workspace).exists());
    drop(open_or_create_search_database(&index_file(workspace)).unwrap());
    sleep(Duration::from_millis(200)).await;
    let version: u32 = Connection::open(index_file(workspace))
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        version,
        garcon_search::schema::TRANSCRIPT_SEARCH_SCHEMA_VERSION
    );
    successor.release().await.unwrap();
}

#[tokio::test]
async fn a_startup_cancelled_during_an_index_removal_keeps_the_lease_until_the_removal_settles() {
    LocalSet::new()
        .run_until(async {
            for removal in [
                StartupRemoval::SchemaRecreation,
                StartupRemoval::DisabledIndexDeletion,
            ] {
                let root = tempfile::tempdir().unwrap();
                let workspace = config(root.path()).workspace_dir;
                prepare(root.path(), removal).await;
                let mut held =
                    test_fault::hold(fault_points::INDEX_REMOVAL, &search_directory(&workspace));
                let starting =
                    tokio::task::spawn_local(Controller::start_without_local(config(root.path())));
                timeout(WAIT, held.entered())
                    .await
                    .unwrap_or_else(|_| panic!("{removal:?} never reached its removal"));
                starting.abort();
                assert!(matches!(starting.await, Err(error) if error.is_cancelled()));
                assert!(
                    try_lease(&workspace).await.is_none(),
                    "{removal:?}: a successor acquired the workspace while the outgoing \
                     removal was still pending"
                );
                held.release();
                assert_successor_index_survives(&workspace).await;
            }
        })
        .await;
}

#[tokio::test]
async fn a_controller_dropped_during_an_index_removal_keeps_the_lease_until_the_removal_settles() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            let controller = Controller::start_without_local(config(root.path()))
                .await
                .unwrap();
            enable_search(&controller).await;
            let mut held =
                test_fault::hold(fault_points::INDEX_REMOVAL, &search_directory(&workspace));
            let settings = controller.chats().search_settings();
            let disabling = tokio::task::spawn_local(async move {
                settings
                    .set_enabled(false, SettingsFeaturePatch::default())
                    .await
            });
            timeout(WAIT, held.entered()).await.unwrap();
            disabling.abort();
            assert!(disabling.await.unwrap_err().is_cancelled());
            drop(controller);
            assert!(
                try_lease(&workspace).await.is_none(),
                "a successor acquired the workspace while the dropped controller's removal \
                 was still pending"
            );
            held.release();
            assert_successor_index_survives(&workspace).await;
        })
        .await;
}

#[tokio::test]
async fn shutdown_succeeds_when_search_retirement_finishes_a_teardown_disposal_could_not() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            let controller = Controller::start_without_local(config(root.path()))
                .await
                .unwrap();
            enable_search(&controller).await;
            let _fault = test_fault::arm_times("search.close", 2);
            controller.shutdown().await.unwrap();
            try_lease(&workspace)
                .await
                .expect("the workspace lease was kept after search retirement recovered")
                .release()
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_workspace_lease_while_the_search_index_is_not_released() {
    LocalSet::new()
        .run_until(async {
            if let Some(root) = std::env::var_os(OUTGOING) {
                unreleased_search_shutdown(Path::new(&root)).await;
                return;
            }
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(test_name(
                    "shutdown_keeps_the_workspace_lease_while_the_search_index_is_not_released",
                ))
                .args(["--nocapture", "--test-threads=1"])
                .env(OUTGOING, root.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
            let reported = timeout(WAIT, async {
                loop {
                    let line = output
                        .next_line()
                        .await
                        .unwrap()
                        .expect("the outgoing controller exited before its shutdown report");
                    if let Some(reported) = line.strip_prefix("SHUTDOWN ") {
                        break reported.to_owned();
                    }
                }
            })
            .await
            .expect("the outgoing controller never reported its shutdown");
            assert_eq!(reported, NOT_RELEASED);
            assert!(try_lease(&workspace).await.is_none());
            input.write_all(b"exit\n").await.unwrap();
            drop(input);
            let exit = timeout(WAIT, child.wait()).await.unwrap().unwrap();
            assert!(exit.success(), "{exit:?}");
            acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions {
                    stale_ms: Some(2_000),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .release()
            .await
            .unwrap();
        })
        .await;
}

async fn unreleased_search_shutdown(root: &Path) {
    let controller = Controller::start_without_local(config(root)).await.unwrap();
    enable_search(&controller).await;
    let _fault = test_fault::arm_times("search.close", usize::MAX);
    let error = controller.shutdown().await.unwrap_err();
    println!("SHUTDOWN {error}");
    io::stdout().flush().unwrap();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).unwrap();
    std::process::exit(0);
}
