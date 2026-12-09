//! Supervises the controller-managed Local worker (ADR-037): a
//! `garcon-executor --managed-local` child that dials the controller's
//! loopback link. Startup waits for a ready Local before the listener binds.
//! An unexpected exit settles Local at once and respawns with backoff until a
//! crash limit. Shutdown confirms the child's exit before the workspace lease
//! is released, and a child whose exit cannot be confirmed keeps the lease.

use std::{
    cell::Cell,
    error::Error,
    io,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::Duration,
};

use garcon_base::{
    executor_connection_url::create_executor_secret,
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_interface::execution_runtime::ExecutorAvailability;
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::executor_manager::ExecutorManager;
use serde::Serialize;
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, Command},
    sync::Notify,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{config::ServerConfig, workspace_lease::ControllerLease};

const EXECUTOR_FILE_NAME: &str = if cfg!(windows) {
    "garcon-executor.exe"
} else {
    "garcon-executor"
};

#[derive(Clone, Copy)]
pub(crate) struct SupervisionTimings {
    /// Bounds the first launch, from spawn to a ready Local.
    pub(crate) ready_timeout: Duration,
    /// A worker that stayed ready this long before it exited resets the crash count.
    pub(crate) healthy_after: Duration,
    /// Delays before respawning after consecutive crashes; one more crash stops respawning.
    pub(crate) respawn_delays: [Duration; 4],
    pub(crate) stop_grace: Duration,
    pub(crate) kill_grace: Duration,
}

pub(crate) const SUPERVISION: SupervisionTimings = SupervisionTimings {
    ready_timeout: Duration::from_secs(30),
    healthy_after: Duration::from_secs(10),
    respawn_delays: [
        Duration::from_millis(250),
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(5),
    ],
    stop_grace: Duration::from_secs(5),
    kill_grace: Duration::from_secs(2),
};

#[cfg(test)]
#[derive(Default)]
pub(crate) struct LocalExecutorTestHooks {
    pub timings: Option<SupervisionTimings>,
    /// Makes every shutdown wait for the child unconfirmed.
    pub hold_reap: bool,
    /// Receives each spawned child's process ID.
    pub spawned: Option<tokio::sync::mpsc::UnboundedSender<u32>>,
}

/// The child's exit is unproven, so the workspace lease stays held (ADR-035).
#[derive(Debug, thiserror::Error)]
#[error("The Local executor's exit could not be confirmed{}; the workspace lease is kept", .pid.map(|pid| format!(" (process {pid})")).unwrap_or_default())]
pub(super) struct LocalExecutorNotReaped {
    pid: Option<u32>,
}

pub(super) struct LocalExecutorSupervisor {
    launcher: Rc<Launcher>,
    link: Rc<WebSocketLink>,
    starting: Option<WorkerProcess>,
    running: Option<Running>,
}

struct Running {
    stop: CancellationToken,
    task: JoinHandle<Result<(), LocalExecutorNotReaped>>,
}

impl Drop for LocalExecutorSupervisor {
    fn drop(&mut self) {
        // The task terminates and reaps its child; an unconfirmed child keeps the lease.
        if let Some(running) = &self.running {
            running.stop.cancel();
        }
    }
}

impl LocalExecutorSupervisor {
    /// Resolves the worker binary and binds the loopback link the worker dials.
    pub(super) async fn bind(
        config: &ServerConfig,
        #[cfg(test)] hooks: LocalExecutorTestHooks,
    ) -> Result<Self, Box<dyn Error>> {
        let program = executor_binary(config)?;
        match tokio::fs::metadata(&program).await {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err(missing_binary(&program, "not a file")),
            Err(error) => return Err(missing_binary(&program, &error.to_string())),
        }
        let secret = create_executor_secret()?;
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
        options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
        options.no_tls = true;
        let link = WebSocketLink::new(options)?;
        let url = link
            .listen(0, "127.0.0.1", None)
            .await
            .map_err(|error| format!("Cannot listen for the Local executor: {error}"))?;
        #[cfg(not(test))]
        let timings = SUPERVISION;
        #[cfg(test)]
        let timings = hooks.timings.unwrap_or(SUPERVISION);
        Ok(Self {
            launcher: Rc::new(Launcher {
                program,
                args: [
                    "--managed-local".into(),
                    "--config-dir".into(),
                    config.config_dir.to_string_lossy().into_owned(),
                    "--workspace-dir".into(),
                    config.workspace_dir.to_string_lossy().into_owned(),
                    "--project-base-dir".into(),
                    config.project_base_path.clone(),
                    "--user-shell".into(),
                    config.user_shell.clone(),
                ],
                url,
                secret,
                timings,
                logger: Rc::new(create_logger("executors")),
                #[cfg(test)]
                hold_reap: hooks.hold_reap,
                #[cfg(test)]
                spawned: hooks.spawned,
            }),
            link,
            starting: None,
            running: None,
        })
    }

    pub(super) fn link(&self) -> Rc<WebSocketLink> {
        self.link.clone()
    }

    /// Starts the worker and waits until Local is ready, then supervises it.
    /// A failed launch leaves the child for [`Self::stop`] to reap.
    pub(super) async fn launch(
        &mut self,
        manager: &Rc<ExecutorManager>,
        lease: &Rc<ControllerLease>,
    ) -> Result<(), Box<dyn Error>> {
        let mut worker = self.launcher.spawn(lease.clone()).await?;
        if let Err(error) = self.launcher.wait_until_ready(manager, &mut worker).await {
            self.starting = Some(worker);
            return Err(error);
        }
        let stop = CancellationToken::new();
        let supervision = Supervision::new(self.launcher.clone(), manager.clone(), lease.clone());
        let task = tokio::task::spawn_local(supervision.run(worker, stop.clone()));
        self.running = Some(Running { stop, task });
        Ok(())
    }

    /// Closes the link, stops the worker in order and confirms its exit.
    pub(super) async fn stop(mut self) -> Result<(), Box<dyn Error>> {
        self.link.dispose().await;
        if let Some(Running { stop, task }) = self.running.take() {
            stop.cancel();
            // A panicked task dropped its child, which kept the lease.
            task.await
                .map_err(|_| LocalExecutorNotReaped { pid: None })??;
        }
        if let Some(worker) = self.starting.take() {
            self.launcher.terminate(worker).await?;
        }
        Ok(())
    }

    #[cfg(all(test, unix))]
    pub(super) fn secret(&self) -> &str {
        &self.launcher.secret
    }
}

fn executor_binary(config: &ServerConfig) -> io::Result<PathBuf> {
    if let Some(path) = &config.executor_binary {
        return Ok(path.clone());
    }
    let controller = std::env::current_exe()?;
    Ok(controller.with_file_name(EXECUTOR_FILE_NAME))
}

fn missing_binary(program: &std::path::Path, reason: &str) -> Box<dyn Error> {
    format!(
        "The Local executor binary {} is unavailable ({reason}); install garcon-executor beside garcon-controller, pass --executor-binary, or start with --without-local-executor",
        program.display()
    )
    .into()
}

struct Launcher {
    program: PathBuf,
    args: [String; 9],
    url: String,
    secret: String,
    timings: SupervisionTimings,
    logger: Rc<dyn Logger>,
    #[cfg(test)]
    hold_reap: bool,
    #[cfg(test)]
    spawned: Option<tokio::sync::mpsc::UnboundedSender<u32>>,
}

impl Launcher {
    async fn spawn(&self, lease: Rc<ControllerLease>) -> Result<WorkerProcess, Box<dyn Error>> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        isolate(&mut command);
        let mut child = command.spawn().map_err(|error| {
            format!(
                "Cannot start the Local executor {}: {error}",
                self.program.display()
            )
        })?;
        let stdin = child.stdin.take();
        #[cfg(test)]
        if let (Some(spawned), Some(pid)) = (&self.spawned, child.id()) {
            let _ = spawned.send(pid);
        }
        let mut worker = WorkerProcess {
            child,
            stdin,
            exited: false,
            lease,
        };
        if let Err(error) = worker.bootstrap(&self.url, &self.secret).await {
            // The exit of a child that cannot take its line is observed like any other.
            self.logger.warn(&format!(
                "Cannot hand the link to the Local executor: {error}"
            ));
            let _ = worker.child.start_kill();
        }
        Ok(worker)
    }

    async fn wait_until_ready(
        &self,
        manager: &ExecutorManager,
        worker: &mut WorkerProcess,
    ) -> Result<(), Box<dyn Error>> {
        let changed = Rc::new(Notify::new());
        let _changes = manager.on_changed(Rc::new({
            let changed = changed.clone();
            move || changed.notify_one()
        }));
        let ready = async {
            while !manager.is_ready(LOCAL_EXECUTOR_ID) {
                changed.notified().await;
            }
        };
        tokio::select! {
            biased;
            () = ready => Ok(()),
            status = worker.wait() => Err(format!(
                "The Local executor exited before it was ready ({})",
                describe_exit(&status)
            )
            .into()),
            () = sleep(self.timings.ready_timeout) => Err(format!(
                "The Local executor was not ready within {} ms",
                self.timings.ready_timeout.as_millis()
            )
            .into()),
        }
    }

    /// Ends input, asks the worker to stop, then kills it after the grace.
    async fn terminate(&self, mut worker: WorkerProcess) -> Result<(), LocalExecutorNotReaped> {
        drop(worker.stdin.take());
        worker.request_stop();
        let reaped = match timeout(self.timings.stop_grace, self.reap(&mut worker)).await {
            Ok(Ok(status)) => Some(status),
            Ok(Err(_)) | Err(_) => {
                let _ = worker.child.start_kill();
                match timeout(self.timings.kill_grace, self.reap(&mut worker)).await {
                    Ok(Ok(status)) => Some(status),
                    Ok(Err(_)) | Err(_) => None,
                }
            }
        };
        match reaped {
            Some(status) => {
                self.logger
                    .info(&format!("Local executor stopped ({status})"));
                Ok(())
            }
            None => Err(LocalExecutorNotReaped {
                pid: worker.child.id(),
            }),
        }
    }

    async fn reap(&self, worker: &mut WorkerProcess) -> io::Result<ExitStatus> {
        #[cfg(test)]
        if self.hold_reap {
            return std::future::pending().await;
        }
        worker.wait().await
    }
}

/// Keeps terminal Ctrl-C away from the worker, so the controller drains Local
/// turns before it stops the worker.
fn isolate(command: &mut Command) {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(WORKER_CREATION_FLAGS);
    #[cfg(target_os = "linux")]
    stop_with_controller(command);
}

/// A new process group also turns Ctrl-C off in the worker.
#[cfg(windows)]
const WORKER_CREATION_FLAGS: u32 = windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

/// Backs up the end-of-input watcher: the worker gets `SIGTERM`, which runs
/// its orderly shutdown, when the spawning thread exits. The controller
/// spawns from its server thread, which lives as long as the process.
#[cfg(target_os = "linux")]
fn stop_with_controller(command: &mut Command) {
    let controller = libc::pid_t::try_from(std::process::id()).unwrap_or(0);
    // SAFETY: the hook runs between fork and exec and calls only the
    // async-signal-safe `prctl` and `getppid`, without allocating.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != controller {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// One worker process. Until its exit is confirmed, dropping it keeps the
/// workspace lease for the rest of the controller's process.
struct WorkerProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    exited: bool,
    lease: Rc<ControllerLease>,
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if !self.exited {
            // Dropping stdin still ends the worker's input, so it stops in order.
            std::mem::forget(self.lease.clone());
        }
    }
}

#[derive(Serialize)]
struct Bootstrap<'a> {
    url: &'a str,
    secret: &'a str,
}

impl WorkerProcess {
    async fn bootstrap(&mut self, url: &str, secret: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("The Local executor has no stdin pipe"))?;
        let mut line = serde_json::to_vec(&Bootstrap { url, secret })?;
        line.push(b'\n');
        let written = async {
            stdin.write_all(&line).await?;
            stdin.flush().await
        }
        .await;
        wipe(&mut line);
        written
    }

    async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.exited = true;
        Ok(status)
    }

    fn request_stop(&self) {
        #[cfg(unix)]
        if let Some(pid) = self
            .child
            .id()
            .and_then(|pid| libc::pid_t::try_from(pid).ok())
        {
            // SAFETY: `kill` has no memory preconditions; the child is not yet
            // reaped, so its process ID cannot have been reused.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned and exclusive reference into the slice.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn describe_exit(status: &io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(error) => format!("its exit could not be read: {error}"),
    }
}

/// The delay before the next launch after `crashes` consecutive crashes, or
/// `None` once the crash limit is reached.
fn respawn_delay(timings: &SupervisionTimings, crashes: usize) -> Option<Duration> {
    match crashes {
        0 => Some(Duration::ZERO),
        crashes => timings.respawn_delays.get(crashes - 1).copied(),
    }
}

/// Whether the current worker stayed ready long enough to count as healthy.
#[derive(Default)]
struct Health {
    ready_since: Cell<Option<Instant>>,
    healthy: Cell<bool>,
}

impl Health {
    fn observe(&self, ready: bool, healthy_after: Duration) {
        let now = Instant::now();
        if ready {
            if self.ready_since.get().is_none() {
                self.ready_since.set(Some(now));
            }
        } else if let Some(since) = self.ready_since.take()
            && now.duration_since(since) >= healthy_after
        {
            self.healthy.set(true);
        }
    }

    fn restart(&self, ready: bool) {
        self.ready_since.set(ready.then(Instant::now));
        self.healthy.set(false);
    }

    fn was_healthy(&self, healthy_after: Duration) -> bool {
        self.healthy.get()
            || self
                .ready_since
                .get()
                .is_some_and(|since| since.elapsed() >= healthy_after)
    }
}

/// Watches the current worker. Each exit is settled with the manager before
/// the replacement is spawned, so a report can never reach a newer worker.
struct Supervision {
    launcher: Rc<Launcher>,
    manager: Rc<ExecutorManager>,
    lease: Rc<ControllerLease>,
    health: Rc<Health>,
    _availability: Subscription,
}

impl Supervision {
    fn new(
        launcher: Rc<Launcher>,
        manager: Rc<ExecutorManager>,
        lease: Rc<ControllerLease>,
    ) -> Self {
        let health = Rc::new(Health::default());
        health.restart(true);
        let healthy_after = launcher.timings.healthy_after;
        let availability = manager.on_availability_changed(Rc::new({
            let health = health.clone();
            move |id, availability| {
                if id == LOCAL_EXECUTOR_ID {
                    health.observe(availability == ExecutorAvailability::Ready, healthy_after);
                }
            }
        }));
        Self {
            launcher,
            manager,
            lease,
            health,
            _availability: availability,
        }
    }

    async fn run(
        self,
        first: WorkerProcess,
        stop: CancellationToken,
    ) -> Result<(), LocalExecutorNotReaped> {
        let timings = self.launcher.timings;
        let mut crashes = 0;
        let mut next: Result<WorkerProcess, Box<dyn Error>> = Ok(first);
        loop {
            let reason = match next {
                Ok(mut worker) => {
                    let status = tokio::select! {
                        biased;
                        () = stop.cancelled() => return self.launcher.terminate(worker).await,
                        status = worker.wait() => status,
                    };
                    let reason = format!(
                        "The Local executor exited unexpectedly ({})",
                        describe_exit(&status)
                    );
                    if status.is_err() {
                        // An unconfirmed child must not overlap a replacement.
                        self.manager.local_worker_exited(&reason);
                        self.launcher.logger.error(&reason);
                        return Err(LocalExecutorNotReaped {
                            pid: worker.child.id(),
                        });
                    }
                    reason
                }
                Err(error) => error.to_string(),
            };
            if self.health.was_healthy(timings.healthy_after) {
                crashes = 0;
            } else {
                crashes += 1;
            }
            let Some(delay) = respawn_delay(&timings, crashes) else {
                let reason = format!(
                    "The Local executor stopped after {crashes} consecutive crashes; restart the controller to retry. {reason}"
                );
                self.manager.local_worker_exited(&reason);
                self.launcher.logger.error(&reason);
                stop.cancelled().await;
                return Ok(());
            };
            self.manager.local_worker_exited(&reason);
            self.launcher.logger.warn(&reason);
            tokio::select! {
                biased;
                () = stop.cancelled() => return Ok(()),
                () = sleep(delay) => {}
            }
            self.health.restart(false);
            next = self.launcher.spawn(self.lease.clone()).await;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod launch_policy_tests {
    use super::*;

    #[test]
    fn respawns_at_once_after_a_healthy_run_then_backs_off_to_the_crash_limit() {
        let delays: Vec<_> = (0..=5)
            .map(|crashes| respawn_delay(&SUPERVISION, crashes))
            .collect();
        assert_eq!(
            delays,
            [
                Some(Duration::ZERO),
                Some(Duration::from_millis(250)),
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(5)),
                None,
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_worker_starts_in_a_new_process_group_without_ctrl_c() {
        assert_eq!(WORKER_CREATION_FLAGS, 0x0000_0200);
    }
}
