use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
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
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::oneshot,
    task::LocalSet,
    time::{Duration, sleep, timeout},
};

use super::{Controller, config};
use crate::{
    search::controller::tests::Fixture,
    server::cleanup::SearchRetirement,
    workspace_lease::{ControllerLease, acquire_controller_lease},
};

const WAIT: Duration = Duration::from_secs(30);
const OUTGOING: &str = "GARCON_SEARCH_CUSTODY_OUTGOING";
const REPORT: &str = "OUTGOING ";

fn ledger_already_retired() -> oneshot::Receiver<()> {
    let (notify, retired) = oneshot::channel();
    notify.send(()).unwrap();
    retired
}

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
    assert_eq!(version, 12);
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
async fn shutdown_succeeds_when_search_retirement_retries_a_failed_teardown() {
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
async fn shutdown_releases_the_search_index_only_after_the_ledger_retires() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = Controller::start_without_local(config(root.path()))
                .await
                .unwrap();
            enable_search(&controller).await;
            let chats = controller.chats();
            let store = chats.execution.start_commands.transcript_store.clone();
            let key = store.register_chat_key("held-ledger").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let index = chats.search_index_for_test();
            let shutdown = tokio::task::spawn_local(controller.shutdown());
            timeout(WAIT, async {
                while store.capture_chat_key(key.chat_id()).is_ok() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert!(!index.index_released());
            drop(pin);
            timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
            assert!(index.index_released());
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
            let mut outgoing = Outgoing::spawn(
                "shutdown_keeps_the_workspace_lease_while_the_search_index_is_not_released",
                root.path(),
            );
            assert_eq!(
                outgoing.report().await,
                "The transcript search index was not closed; the workspace lease is kept"
            );
            outgoing.assert_lease_kept_until_exit(root.path()).await;
        })
        .await;
}

async fn unreleased_search_shutdown(root: &Path) {
    let controller = Controller::start_without_local(config(root)).await.unwrap();
    enable_search(&controller).await;
    let _fault = test_fault::arm_times("search.close", usize::MAX);
    let error = controller.shutdown().await.unwrap_err();
    report_and_wait_for_exit(&error.to_string());
}

#[tokio::test]
async fn a_dropped_search_retirement_keeps_the_lease_while_a_search_job_holds_a_workspace_file() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            let lease = outgoing_lease(root.path()).await;
            let search = Fixture::within(root.path(), &["legacy"]);
            search.adoption.ignores_abort.set(true);
            let retirement =
                SearchRetirement::new(search.controller.clone(), lease, ledger_already_retired());
            search.controller.initialize(true).await.unwrap();
            search.adoption.started.notified().await;
            assert!(search.adoption.file_open.get());
            drop(retirement);
            sleep(Duration::from_millis(200)).await;
            assert!(
                try_lease(&workspace).await.is_none(),
                "a successor acquired the workspace while a search job still held a file"
            );
            assert!(search.adoption.file_open.get());
            search.adoption.gate.notify_one();
            let successor = successor_lease(&workspace).await;
            assert!(!search.adoption.file_open.get());
            successor.release().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_search_job_that_outlives_the_retirement_drain_keeps_the_lease_until_process_exit() {
    LocalSet::new()
        .run_until(async {
            if let Some(root) = std::env::var_os(OUTGOING) {
                unfinished_search_job(Path::new(&root)).await;
                return;
            }
            let root = tempfile::tempdir().unwrap();
            let mut outgoing = Outgoing::spawn(
                "a_search_job_that_outlives_the_retirement_drain_keeps_the_lease_until_process_exit",
                root.path(),
            );
            assert_eq!(
                outgoing.report().await,
                "Transcript search jobs did not finish; the workspace lease is kept"
            );
            outgoing.assert_lease_kept_until_exit(root.path()).await;
        })
        .await;
}

async fn unfinished_search_job(root: &Path) {
    let lease = outgoing_lease(root).await;
    let search = Fixture::within(root, &["legacy"]);
    search.adoption.ignores_abort.set(true);
    let retirement = SearchRetirement::with_drain_deadline(
        search.controller.clone(),
        lease,
        ledger_already_retired(),
        Duration::from_millis(200),
    );
    search.controller.initialize(true).await.unwrap();
    search.adoption.started.notified().await;
    let error = retirement.finish().await.unwrap_err();
    assert!(search.adoption.file_open.get());
    report_and_wait_for_exit(&error.to_string());
}

#[tokio::test]
async fn search_retirement_after_a_completed_drain_does_not_wait_again() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = config(root.path()).workspace_dir;
            let lease = outgoing_lease(root.path()).await;
            let search = Fixture::within(root.path(), &[]);
            search.controller.initialize(true).await.unwrap();
            let retirement = SearchRetirement::with_drain_deadline(
                search.controller.clone(),
                lease,
                ledger_already_retired(),
                Duration::from_secs(60),
            );
            search
                .controller
                .close(Duration::from_secs(5))
                .await
                .unwrap();
            timeout(Duration::from_secs(5), retirement.finish())
                .await
                .expect("search retirement waited for jobs disposal had already drained")
                .unwrap();
            try_lease(&workspace)
                .await
                .expect("the workspace lease was kept after search retirement")
                .release()
                .await
                .unwrap();
        })
        .await;
}

async fn outgoing_lease(root: &Path) -> Rc<ControllerLease> {
    let config = config(root);
    Rc::new(
        acquire_controller_lease(&config.config_dir, &config.workspace_dir, Rc::new(|_| {}))
            .await
            .unwrap(),
    )
}

struct Outgoing {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Outgoing {
    fn spawn(test: &str, root: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(test_name(test))
            .args(["--nocapture", "--test-threads=1"])
            .env(OUTGOING, root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            output,
        }
    }

    async fn report(&mut self) -> String {
        timeout(WAIT, async {
            loop {
                let line = self
                    .output
                    .next_line()
                    .await
                    .unwrap()
                    .expect("the outgoing process exited before its report");
                if let Some(reported) = line.strip_prefix(REPORT) {
                    break reported.to_owned();
                }
            }
        })
        .await
        .expect("the outgoing process never reported")
    }

    async fn assert_lease_kept_until_exit(mut self, root: &Path) {
        let workspace = config(root).workspace_dir;
        assert!(try_lease(&workspace).await.is_none());
        self.input.write_all(b"exit\n").await.unwrap();
        drop(self.input);
        let exit = timeout(WAIT, self.child.wait()).await.unwrap().unwrap();
        assert!(exit.success(), "{exit:?}");
        acquire_workspace_lease(
            &workspace,
            WorkspaceLeaseOptions {
                stale_after: Some(Duration::from_secs(2)),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .release()
        .await
        .unwrap();
    }
}

fn report_and_wait_for_exit(report: &str) -> ! {
    println!("{REPORT}{report}");
    io::stdout().flush().unwrap();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).unwrap();
    std::process::exit(0);
}
