#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use garcon_base::workspace_lease::{AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME};
use garcon_contract::executors::{ExecutorSnapshotAvailability, LOCAL_EXECUTOR_ID};
use garcon_interface::execution_runtime::ExecutorAvailability;
use tokio::{
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
    task::LocalSet,
    time::{sleep, timeout},
};

use super::{EXECUTOR_FILE_NAME, SUPERVISION, SupervisionTimings};
use crate::{
    config::ServerConfig,
    server::{Controller, ControllerTestHooks, TEST_SHUTDOWN_TIMEOUT, tests::config},
    workspace_lease::acquire_controller_lease,
};

const DEADLINE: Duration = Duration::from_secs(20);

fn worker_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("GARCON_TEST_RUST_EXECUTOR_BINARY") {
        return path.into();
    }
    let test = std::env::current_exe().unwrap();
    let path = test
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join(EXECUTOR_FILE_NAME);
    assert!(
        path.is_file(),
        "{} is missing: build garcon-executor in this profile (the workspace test run does) or set GARCON_TEST_RUST_EXECUTOR_BINARY",
        path.display()
    );
    path
}

fn managed_config(root: &Path) -> ServerConfig {
    let mut config = config(root);
    config.project_base_path = root.to_str().unwrap().into();
    config.user_shell = "/bin/sh".into();
    config.executor_binary = Some(worker_binary().to_str().unwrap().into());
    config
}

fn shim(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    garcon_cases::fixtures::write_executable(&path, format!("#!/bin/sh\n{body}\n"), 0o700).unwrap();
    path
}

fn fast(timings: impl FnOnce(&mut SupervisionTimings)) -> SupervisionTimings {
    let mut fast = SUPERVISION;
    fast.respawn_delays = [Duration::from_millis(10); 4];
    timings(&mut fast);
    fast
}

struct Spawned(UnboundedReceiver<u32>);

impl Spawned {
    fn hooks(timings: Option<SupervisionTimings>, hold_reap: bool) -> (Self, ControllerTestHooks) {
        let (sender, receiver) = unbounded_channel();
        let hooks = ControllerTestHooks {
            local_hold_reap: hold_reap,
            local_timings: timings,
            local_spawned: Some(sender),
            shutdown_timeout: Some(TEST_SHUTDOWN_TIMEOUT),
            ..Default::default()
        };
        (Self(receiver), hooks)
    }

    async fn next(&mut self) -> u32 {
        timeout(DEADLINE, self.0.recv())
            .await
            .expect("no Local executor was spawned")
            .unwrap()
    }
}

fn process_exists(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn kill(pid: u32) {
    // SAFETY: the test owns this child process.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);
}

async fn until(mut reached: impl FnMut() -> bool) {
    timeout(DEADLINE, async {
        while !reached() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the expected state was not reached");
}

struct Leased {
    config: PathBuf,
    workspace: PathBuf,
}

impl Leased {
    fn of(config: &ServerConfig) -> Self {
        Self {
            config: config.config_dir.clone(),
            workspace: config.workspace_dir.clone(),
        }
    }

    async fn acquire(
        &self,
    ) -> Result<crate::workspace_lease::ControllerLease, Box<dyn std::error::Error>> {
        acquire_controller_lease(&self.config, &self.workspace, Rc::new(|_| {})).await
    }

    async fn assert_free(&self) {
        self.acquire().await.unwrap().release().await.unwrap();
    }
}

#[tokio::test]
async fn shutdown_reaps_the_worker_before_it_releases_the_workspace_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = managed_config(root.path());
            let leased = Leased::of(&config);
            let project = config.project_base_path.clone();
            let (mut spawned, hooks) = Spawned::hooks(None, false);
            let closed = hooks.closed.clone();
            let controller = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .unwrap();
            let pid = spawned.next().await;
            let manager = controller.chats().execution.runtime.manager.clone();
            assert!(manager.is_ready(LOCAL_EXECUTOR_ID));
            let local = manager.list().remove(0);
            assert_eq!(local.availability, ExecutorSnapshotAvailability::Ready);
            assert_eq!(local.bulk, None);
            assert_eq!(local.project_base_path, Some(project));
            let amp = controller
                .chats()
                .execution
                .runtime
                .directory
                .list(None)
                .unwrap()
                .into_iter()
                .find(|integration| integration.descriptor.id == "amp")
                .unwrap();
            let generation = amp.catalog.generation().unwrap();
            assert_eq!(
                (generation.priority.0, generation.model.as_str()),
                (70.0, "medium")
            );
            assert!(process_exists(pid));
            controller.shutdown().await.unwrap();
            assert!(!process_exists(pid));
            let position = |name| {
                closed
                    .borrow()
                    .iter()
                    .position(|closed| *closed == name)
                    .unwrap()
            };
            assert!(position("chats") < position("local executor"));
            assert!(position("local executor") < position("listener"));
            assert_eq!(
                *closed.borrow(),
                [
                    "provider observers",
                    "model_catalog_subscriptions",
                    "scheduled",
                    "browser sockets",
                    "executors",
                    "executor_changes",
                    "chats",
                    "local executor",
                    "executor_sockets",
                    "listener",
                    "cli listener drain",
                    "cli listener",
                    "transcript rendering",
                    "auth_routes",
                    "chat settings",
                    "providers",
                    "catalogs",
                    "boards",
                    "canvases",
                    "browser_policy",
                    "workspace writes drain",
                    "features",
                    "workflows",
                    "tickets",
                ]
            );
            assert!(leased.workspace.join("agent-data").is_dir());
            leased.assert_free().await;
        })
        .await;
}

#[tokio::test]
async fn an_unconfirmed_worker_exit_keeps_the_workspace_lease() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = managed_config(root.path());
            let timings = fast(|timings| {
                timings.stop_grace = Duration::from_millis(100);
                timings.kill_grace = Duration::from_millis(100);
            });
            let leased = Leased::of(&config);
            let (mut spawned, hooks) = Spawned::hooks(Some(timings), true);
            let controller = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .unwrap();
            let pid = spawned.next().await;
            let error = controller.shutdown().await.unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "The Local executor's exit could not be confirmed (process {pid}); the workspace lease is kept"
                )
            );
            assert!(leased.workspace.join(WORKSPACE_LOCK_NAME).is_dir());
            let refused = leased.acquire().await.err().unwrap();
            assert!(matches!(
                refused.downcast_ref::<AcquireWorkspaceLeaseError>(),
                Some(AcquireWorkspaceLeaseError::InUse(_))
            ));
        })
        .await;
}

#[tokio::test]
async fn a_failed_listener_bind_reaps_the_worker_before_the_lease_is_released() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = managed_config(root.path());
            let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            config.port = occupied.local_addr().unwrap().port();
            let leased = Leased::of(&config);
            let (mut spawned, hooks) = Spawned::hooks(None, false);
            let closed = hooks.closed.clone();
            let error = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .err()
                .unwrap();
            assert!(error.to_string().contains("in use"), "{error}");
            let pid = spawned.next().await;
            assert!(!process_exists(pid));
            assert!(closed.borrow().contains(&"local executor"));
            leased.assert_free().await;
            let (_spawned, hooks) = Spawned::hooks(None, false);
            Controller::start_managed_with_test_hooks(managed_config(root.path()), hooks)
                .await
                .unwrap()
                .shutdown()
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn startup_fails_and_reaps_a_worker_that_exits_or_never_connects() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let timings = fast(|timings| {
                timings.ready_timeout = Duration::from_millis(500);
                timings.stop_grace = Duration::from_millis(200);
            });
            for (body, message) in [
                (
                    "exit 3",
                    "The Local executor exited before it was ready (exit status: 3)",
                ),
                (
                    "exec sleep 30",
                    "The Local executor was not ready within 500 ms",
                ),
                (
                    "trap '' TERM\nexec sleep 30",
                    "The Local executor was not ready within 500 ms",
                ),
            ] {
                let mut config = managed_config(root.path());
                config.workspace_dir = root.path().join("workspace").to_str().unwrap().into();
                config.executor_binary = Some(shim(root.path(), "worker", body));
                let leased = Leased::of(&config);
                let (mut spawned, hooks) = Spawned::hooks(Some(timings), false);
                let error = Controller::start_managed_with_test_hooks(config, hooks)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(error.to_string(), message, "{body}");
                assert!(!process_exists(spawned.next().await), "{body}");
                leased.assert_free().await;
            }
        })
        .await;
}

#[tokio::test]
async fn startup_fails_without_a_spawn_for_a_directory_or_a_non_executable_binary() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("executor-directory");
            std::fs::create_dir(&directory).unwrap();
            let unexecutable = root.path().join("unexecutable");
            std::fs::write(&unexecutable, "#!/bin/sh\n").unwrap();
            for (binary, message) in [
                (
                    &directory,
                    format!(
                        "The Local executor binary {} is unavailable (not a file); install garcon-executor beside garcon-controller, pass --executor-binary, or start with --without-local-executor",
                        directory.display()
                    ),
                ),
                (
                    &unexecutable,
                    format!(
                        "Cannot start the Local executor {}: Permission denied (os error 13)",
                        unexecutable.display()
                    ),
                ),
            ] {
                let mut config = managed_config(root.path());
                config.executor_binary = Some(binary.to_str().unwrap().into());
                let leased = Leased::of(&config);
                let (mut spawned, hooks) = Spawned::hooks(None, false);
                let error = Controller::start_managed_with_test_hooks(config, hooks)
                    .await
                    .err()
                    .unwrap();
                assert_eq!(error.to_string(), message);
                assert!(spawned.0.try_recv().is_err());
                leased.assert_free().await;
            }
        })
        .await;
}

#[tokio::test]
async fn an_unversioned_workspace_fails_before_any_worker_starts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = managed_config(root.path());
            let leased = Leased::of(&config);
            std::fs::create_dir_all(&leased.workspace).unwrap();
            std::fs::write(leased.workspace.join("stray.json"), "{}").unwrap();
            let (mut spawned, hooks) = Spawned::hooks(None, false);
            assert!(
                Controller::start_managed_with_test_hooks(config, hooks)
                    .await
                    .is_err()
            );
            assert!(spawned.0.try_recv().is_err());
            assert!(!leased.workspace.join("agent-data").exists());
            leased.assert_free().await;
        })
        .await;
}

#[tokio::test]
async fn a_zero_delay_respawn_after_a_healthy_exit_keeps_the_replacement() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = managed_config(root.path());
            let timings = fast(|timings| timings.healthy_after = Duration::ZERO);
            let (mut spawned, hooks) = Spawned::hooks(Some(timings), false);
            let controller = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .unwrap();
            let manager = controller.chats().execution.runtime.manager.clone();
            let transitions = Rc::new(std::cell::RefCell::new(Vec::new()));
            let _observed = manager.on_availability_changed(Rc::new({
                let transitions = transitions.clone();
                move |id, availability| {
                    if id == LOCAL_EXECUTOR_ID {
                        transitions.borrow_mut().push(availability);
                    }
                }
            }));
            let project: String = root.path().to_str().unwrap().into();
            let mut current = spawned.next().await;
            let mut previous = manager.instance_id(LOCAL_EXECUTOR_ID).unwrap();
            for _ in 0..3 {
                kill(current);
                let replacement = spawned.next().await;
                until(|| {
                    manager.is_ready(LOCAL_EXECUTOR_ID)
                        && manager
                            .instance_id(LOCAL_EXECUTOR_ID)
                            .is_ok_and(|id| id != previous)
                })
                .await;
                let instance = manager.instance_id(LOCAL_EXECUTOR_ID).unwrap();
                let settled = transitions.borrow().len();
                sleep(Duration::from_secs(1)).await;
                assert_eq!(transitions.borrow().len(), settled);
                assert_eq!(
                    transitions.borrow().last(),
                    Some(&ExecutorAvailability::Ready)
                );
                assert_eq!(manager.instance_id(LOCAL_EXECUTOR_ID).unwrap(), instance);
                let resolved = manager
                    .resolve_file_mentions("no mentions".into(), project.clone(), None, None)
                    .await;
                assert!(resolved.is_ok(), "{:?}", resolved.err());
                assert!(process_exists(replacement));
                assert!(spawned.0.try_recv().is_err());
                current = replacement;
                previous = instance;
            }
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_exit_settles_local_before_a_replacement_and_shutdown_ends_the_backoff() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = managed_config(root.path());
            let leased = Leased::of(&config);
            let timings = fast(|timings| {
                timings.respawn_delays = [Duration::from_secs(60); 4];
                timings.healthy_after = Duration::from_secs(60);
            });
            let (mut spawned, hooks) = Spawned::hooks(Some(timings), false);
            let controller = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .unwrap();
            let manager = controller.chats().execution.runtime.manager.clone();
            kill(spawned.next().await);
            until(|| {
                let local = manager.list().remove(0);
                local.availability == ExecutorSnapshotAvailability::Offline
                    && local.instance_id.is_none()
                    && local.last_error.as_ref().is_some_and(|error| {
                        error
                            .message
                            .starts_with("The Local executor exited unexpectedly (signal: 9")
                    })
            })
            .await;
            assert!(spawned.0.try_recv().is_err());
            let stopping = std::time::Instant::now();
            controller.shutdown().await.unwrap();
            assert!(stopping.elapsed() < Duration::from_secs(10));
            assert!(spawned.0.try_recv().is_err());
            leased.assert_free().await;
        })
        .await;
}

#[tokio::test]
async fn consecutive_crashes_open_the_circuit_breaker() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = managed_config(root.path());
            let launches = root.path().join("launches");
            let first = root.path().join("first-launch");
            let real = worker_binary();
            config.executor_binary = Some(shim(
                root.path(),
                "worker",
                &format!(
                    "echo $$ >> '{}'\nif mkdir '{}' 2>/dev/null; then exec '{}' \"$@\"; fi\nexit 7",
                    launches.display(),
                    first.display(),
                    real.display()
                ),
            ));
            let timings = fast(|timings| timings.healthy_after = Duration::from_secs(60));
            let (mut spawned, hooks) = Spawned::hooks(Some(timings), false);
            let controller = Controller::start_managed_with_test_hooks(config, hooks)
                .await
                .unwrap();
            let manager = controller.chats().execution.runtime.manager.clone();
            kill(spawned.next().await);
            let breaker = "The Local executor stopped after 5 consecutive crashes; restart the controller to retry. The Local executor exited unexpectedly (exit status: 7)";
            until(|| {
                manager.list()[0]
                    .last_error
                    .as_ref()
                    .is_some_and(|error| error.message == breaker)
            })
            .await;
            sleep(Duration::from_millis(200)).await;
            let local = manager.list().remove(0);
            assert_eq!(local.availability, ExecutorSnapshotAvailability::Offline);
            assert_eq!(local.instance_id, None);
            let count = std::fs::read_to_string(&launches).unwrap().lines().count();
            assert_eq!(count, 5);
            for _ in 0..4 {
                assert!(!process_exists(spawned.next().await));
            }
            assert!(spawned.0.try_recv().is_err());
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_link_secret_reaches_the_worker_only_through_stdin() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut spawned, hooks) = Spawned::hooks(None, false);
            let controller =
                Controller::start_managed_with_test_hooks(managed_config(root.path()), hooks)
                    .await
                    .unwrap();
            let pid = spawned.next().await;
            let secret = controller
                .resources
                .local_executor
                .as_ref()
                .unwrap()
                .secret()
                .to_owned();
            assert_eq!(secret.len(), 43);
            for file in ["cmdline", "environ"] {
                let bytes = std::fs::read(format!("/proc/{pid}/{file}")).unwrap();
                assert!(!bytes.is_empty(), "{file}");
                assert!(
                    !bytes
                        .windows(secret.len())
                        .any(|window| window == secret.as_bytes()),
                    "{file}"
                );
            }
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            let group: u32 = stat
                .rsplit_once(") ")
                .unwrap()
                .1
                .split(' ')
                .nth(2)
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(group, pid);
            controller.shutdown().await.unwrap();
        })
        .await;
}
