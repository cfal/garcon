use std::cell::Cell;
use std::collections::HashMap;
use std::fs::FileTimes;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use garcon_js::clock::{Clock, SystemClock};
use tokio::{fs, sync::Mutex, task, time};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    panic_containment::{contain_future, contain_sync, defer, panic_logger, test_fault},
    path_boundary::realpath,
};

pub const WORKSPACE_LOCK_NAME: &str = ".garcon-workspace.lock";

#[derive(Debug, thiserror::Error)]
#[error("Workspace is already in use or could not be locked: {}. {cause}", workspace_dir.display())]
pub struct WorkspaceInUseError {
    pub workspace_dir: PathBuf,
    #[source]
    cause: io::Error,
}

impl WorkspaceInUseError {
    pub const CODE: &'static str = "WORKSPACE_IN_USE";
}

#[derive(Debug, thiserror::Error)]
#[error("Lock file is already being held")]
pub struct LockHeldError;

impl LockHeldError {
    pub const CODE: &'static str = "ELOCKED";
}

#[derive(Debug, thiserror::Error)]
#[error("{cause}")]
pub struct WorkspaceLeaseCompromised {
    #[source]
    pub cause: io::Error,
}

impl WorkspaceLeaseCompromised {
    pub const CODE: &'static str = "ECOMPROMISED";
}

#[derive(Debug, thiserror::Error)]
pub enum AcquireWorkspaceLeaseError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    InUse(#[from] WorkspaceInUseError),
}

#[derive(Debug, thiserror::Error)]
pub enum ReleaseWorkspaceLeaseError {
    #[error("Lock is already released")]
    AlreadyReleased,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Task(#[from] task::JoinError),
}

#[derive(Default)]
pub struct WorkspaceLeaseOptions {
    pub stale_ms: Option<u64>,
    pub update_ms: Option<u64>,
    pub retries: Option<usize>,
    /// Exits the process on a lost lease unless a caller supplies a handler.
    pub on_compromised: Option<Box<dyn FnOnce(WorkspaceLeaseCompromised)>>,
}

pub struct WorkspaceLease {
    pub workspace_dir: PathBuf,
    lock_path: PathBuf,
    ownership: Arc<LeaseOwnership>,
    stop: CancellationToken,
    heartbeat: Mutex<Option<task::JoinHandle<Result<(), ReleaseWorkspaceLeaseError>>>>,
}

impl WorkspaceLease {
    pub async fn release(&self) -> Result<(), ReleaseWorkspaceLeaseError> {
        self.stop.cancel();
        let mut pending = self.heartbeat.lock().await;
        let Some(heartbeat) = pending.as_mut() else {
            return Ok(());
        };
        // Waiting by reference retains the join if the releasing caller is dropped.
        let result = heartbeat.await;
        *pending = None;
        result?
    }
}

impl Drop for WorkspaceLease {
    fn drop(&mut self) {
        self.stop.cancel();
        if self.ownership.claim_release() {
            let _ = std::fs::remove_dir(&self.lock_path);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Ownership {
    Held,
    Released,
    Compromised,
}

struct LeaseOwnership(AtomicU8);

impl LeaseOwnership {
    fn new(ownership: Ownership) -> Self {
        Self(AtomicU8::new(ownership as u8))
    }

    fn is(&self, ownership: Ownership) -> bool {
        self.0.load(Ordering::Acquire) == ownership as u8
    }

    fn claim_release(&self) -> bool {
        // Drop and the heartbeat can race. Only one may touch the lock path.
        self.0
            .compare_exchange(
                Ownership::Held as u8,
                Ownership::Released as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn mark_compromised(&self) {
        self.0
            .store(Ownership::Compromised as u8, Ordering::Release);
    }
}

/// Acquires and refreshes the lock on the current executor's `LocalSet`.
pub async fn acquire_workspace_lease(
    workspace_dir: impl AsRef<Path>,
    options: WorkspaceLeaseOptions,
) -> Result<WorkspaceLease, AcquireWorkspaceLeaseError> {
    acquire(
        workspace_dir.as_ref(),
        options,
        Rc::new(SystemClock),
        random_fraction,
    )
    .await
}

async fn acquire(
    workspace_dir: &Path,
    options: WorkspaceLeaseOptions,
    clock: Rc<dyn Clock>,
    random: impl FnMut() -> f64,
) -> Result<WorkspaceLease, AcquireWorkspaceLeaseError> {
    fs::create_dir_all(workspace_dir).await?;
    let workspace_dir = realpath(workspace_dir).await?;
    let lock_path = workspace_dir.join(WORKSPACE_LOCK_NAME);
    let stale = options.stale_ms.unwrap_or(30_000).max(2_000);
    let update = options.update_ms.unwrap_or(5_000).clamp(1_000, stale / 2);
    let mut delays = retry_delays(options.retries.unwrap_or(12), random).into_iter();
    let mut errors = HashMap::<String, usize>::new();
    let mut most_frequent: Option<(usize, io::Error)> = None;
    let (mtime, precision) = loop {
        match acquire_lock(&lock_path, stale, clock.as_ref()).await {
            Ok(lock) => break lock,
            Err(cause) => {
                let count = errors.entry(cause.to_string()).or_default();
                *count += 1;
                if most_frequent
                    .as_ref()
                    .is_none_or(|(highest, _)| *count >= *highest)
                {
                    most_frequent = Some((*count, cause));
                }
            }
        }
        let Some(delay) = delays.next() else {
            // INFALLIBLE: Every unsuccessful acquisition records at least one error.
            let (_, cause) = most_frequent.expect("attempted lock acquisition");
            return Err(WorkspaceInUseError {
                workspace_dir,
                cause,
            }
            .into());
        };
        time::sleep(delay).await;
    };
    let stop = CancellationToken::new();
    let ownership = Arc::new(LeaseOwnership::new(Ownership::Held));
    let heartbeat = task::spawn_local(run_heartbeat(
        Heartbeat {
            path: lock_path.clone(),
            ownership: Arc::clone(&ownership),
            stale,
            update,
            mtime,
            precision,
            last_update: clock.now_ms(),
            next_update: time::Instant::now() + Duration::from_millis(update),
            clock,
            stop: stop.clone(),
        },
        options.on_compromised,
    ));
    Ok(WorkspaceLease {
        workspace_dir,
        lock_path,
        ownership,
        stop,
        heartbeat: Mutex::new(Some(heartbeat)),
    })
}

fn random_fraction() -> f64 {
    (Uuid::new_v4().as_u128() & ((1 << 53) - 1)) as f64 / ((1_u64 << 53) as f64)
}

fn retry_delays(retries: usize, mut random: impl FnMut() -> f64) -> Vec<Duration> {
    let mut delays: Vec<_> = (0..retries)
        .map(|attempt| {
            let delay = ((1.0 + random()) * 250.0 * 1.5_f64.powf(attempt as f64))
                .round()
                .min(5_000.0);
            Duration::from_millis(delay as u64)
        })
        .collect();
    delays.sort();
    delays
}

#[derive(Debug, Clone, Copy)]
enum MtimePrecision {
    Milliseconds,
    Seconds,
}

impl MtimePrecision {
    fn timestamp(self, now: i64) -> i64 {
        match self {
            Self::Milliseconds => now,
            Self::Seconds => ceil_seconds(now),
        }
    }
}

thread_local! {
    static MTIME_PRECISION: Cell<Option<MtimePrecision>> = const { Cell::new(None) };
}

fn ceil_seconds(ms: i64) -> i64 {
    let remainder = ms.rem_euclid(1_000);
    if remainder == 0 {
        ms
    } else {
        ms.saturating_add(1_000 - remainder)
    }
}

async fn acquire_lock(
    path: &Path,
    stale: u64,
    clock: &dyn Clock,
) -> io::Result<(i64, MtimePrecision)> {
    match fs::create_dir(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            match modified_ms(path).await {
                Ok(mtime) if older_than(mtime, clock.now_ms(), stale) => remove_lock(path).await?,
                Ok(_) => return Err(lock_held()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            match fs::create_dir(path).await {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(lock_held());
                }
                result => result?,
            }
        }
        Err(error) => return Err(error),
    }
    let result = probe_mtime(path, clock).await;
    if result.is_err() {
        let _ = remove_lock(path).await;
    }
    result
}

fn lock_held() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, LockHeldError)
}

async fn remove_lock(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

async fn modified_ms(path: &Path) -> io::Result<i64> {
    fs::metadata(path).await?.modified().map(epoch_millis)
}

fn epoch_millis(time: SystemTime) -> i64 {
    let millis = |duration: Duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
    time.duration_since(UNIX_EPOCH)
        .map_or_else(|error| -millis(error.duration()), millis)
}

async fn set_times(path: &Path, ms: i64) -> io::Result<()> {
    set_open_times(open_lock_directory(path).await?, ms).await
}

async fn open_lock_directory(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        options
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES);
    }
    options.open(path).await
}

async fn set_open_times(file: fs::File, ms: i64) -> io::Result<()> {
    let distance = Duration::from_millis(ms.unsigned_abs());
    let time: SystemTime = if ms < 0 {
        UNIX_EPOCH - distance
    } else {
        UNIX_EPOCH + distance
    };
    let file = file.into_std().await;
    task::spawn_blocking(move || {
        file.set_times(FileTimes::new().set_accessed(time).set_modified(time))
    })
    .await
    .map_err(io::Error::other)?
}

async fn probe_mtime(path: &Path, clock: &dyn Clock) -> io::Result<(i64, MtimePrecision)> {
    if let Some(precision) = MTIME_PRECISION.get() {
        return modified_ms(path).await.map(|mtime| (mtime, precision));
    }
    set_times(path, ceil_seconds(clock.now_ms()).saturating_add(5)).await?;
    let mtime = modified_ms(path).await?;
    let precision = if mtime % 1_000 == 0 {
        MtimePrecision::Seconds
    } else {
        MtimePrecision::Milliseconds
    };
    MTIME_PRECISION.set(Some(precision));
    Ok((mtime, precision))
}

fn older_than(previous: i64, now: i64, stale: u64) -> bool {
    i128::from(now) - i128::from(previous) > i128::from(stale)
}

struct Heartbeat {
    path: PathBuf,
    ownership: Arc<LeaseOwnership>,
    stale: u64,
    update: u64,
    mtime: i64,
    precision: MtimePrecision,
    last_update: i64,
    next_update: time::Instant,
    clock: Rc<dyn Clock>,
    stop: CancellationToken,
}

enum HeartbeatError {
    Release(io::Error),
    Compromised(io::Error),
}

async fn run_heartbeat(
    heartbeat: Heartbeat,
    on_compromised: Option<Box<dyn FnOnce(WorkspaceLeaseCompromised)>>,
) -> Result<(), ReleaseWorkspaceLeaseError> {
    let stop = heartbeat.stop.clone();
    let ownership = heartbeat.ownership.clone();
    let cause = Cell::new(None);
    let exit_without_handler = on_compromised.is_none();
    let on_exit = defer(|| {
        let cause = cause.take().or_else(|| {
            (!stop.is_cancelled())
                .then(|| io::Error::other("Workspace lease heartbeat stopped unexpectedly"))
        });
        if let Some(cause) = cause {
            ownership.mark_compromised();
            if let Some(on_compromised) = on_compromised {
                // The callback must not unwind from a guard during task disposal.
                if let Err(report) = contain_sync("workspace_lease.on_compromised", || {
                    on_compromised(WorkspaceLeaseCompromised { cause });
                }) {
                    report.log(
                        &panic_logger("workspace-lease"),
                        "Compromise handler panicked",
                    );
                }
            } else {
                use std::io::Write;
                let _ = writeln!(io::stderr().lock(), "{cause}");
            }
        }
    });
    match contain_future("workspace_lease.heartbeat", maintain_lock(heartbeat)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(HeartbeatError::Release(error))) => Err(error.into()),
        Ok(Err(HeartbeatError::Compromised(error))) => {
            cause.set(Some(error));
            on_exit.run_now();
            // Existing behavior for explicit lock loss without a shutdown owner.
            if exit_without_handler {
                std::process::exit(1);
            }
            Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
        }
        Err(report) => {
            // A handler may end the process, so the report is written first.
            report.log(&panic_logger("workspace-lease"), "Heartbeat panicked");
            on_exit.run_now();
            if exit_without_handler && ownership.is(Ownership::Compromised) {
                std::process::exit(1);
            }
            Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
        }
    }
}

async fn maintain_lock(heartbeat: Heartbeat) -> Result<(), HeartbeatError> {
    let Heartbeat {
        path,
        ownership,
        stale,
        update,
        mut mtime,
        precision,
        mut last_update,
        mut next_update,
        clock,
        stop,
    } = heartbeat;
    let cause = loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => {
                if ownership.claim_release() {
                    remove_lock(&path).await.map_err(HeartbeatError::Release)?;
                }
                return Ok(());
            },
            () = time::sleep_until(next_update) => {}
        }
        test_fault::maybe_panic("workspace_lease.heartbeat");
        // Updates the observed directory, even if dropping the lease removes
        // its path while the filesystem operation is in flight.
        let current = async {
            let directory = open_lock_directory(&path).await?;
            let mtime = directory.metadata().await?.modified().map(epoch_millis)?;
            Ok::<_, io::Error>((directory, mtime))
        }
        .await;
        if !ownership.is(Ownership::Held) {
            return Ok(());
        }
        let result = match current {
            Ok((directory, current)) if current == mtime => {
                let fresh = precision.timestamp(clock.now_ms());
                set_open_times(directory, fresh).await.map(|()| fresh)
            }
            Ok(_) => break io::Error::other("Unable to update lock within the stale threshold"),
            Err(error) => Err(error),
        };
        if !ownership.is(Ownership::Held) {
            return Ok(());
        }
        let delay = match result {
            Ok(new_mtime) => {
                mtime = new_mtime;
                last_update = clock.now_ms();
                update
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || older_than(last_update, clock.now_ms(), stale) =>
            {
                break error;
            }
            Err(_) => 1_000,
        };
        next_update = time::Instant::now() + Duration::from_millis(delay);
    };
    Err(HeartbeatError::Compromised(cause))
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_js::ManualClock;
    use std::cell::RefCell;
    use std::sync::Barrier;

    #[test]
    fn two_threads_can_claim_only_one_lease_cleanup() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WorkspaceLease>();

        for _ in 0..32 {
            let ownership = LeaseOwnership::new(Ownership::Held);
            let race = Barrier::new(2);
            let claims = std::thread::scope(|scope| {
                let claim = || {
                    race.wait();
                    ownership.claim_release()
                };
                let first = scope.spawn(claim);
                let second = scope.spawn(claim);
                [first.join().unwrap(), second.join().unwrap()]
            });
            assert_ne!(claims[0], claims[1]);
            assert!(ownership.is(Ownership::Released));
        }
    }

    #[tokio::test]
    async fn old_drop_cannot_remove_an_acquired_successor_after_heartbeat_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join(WORKSPACE_LOCK_NAME);
        task::LocalSet::new()
            .run_until(async {
                let options = || WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                };
                let old = Arc::new(
                    acquire_workspace_lease(root.path(), options())
                        .await
                        .unwrap(),
                );
                task::spawn_blocking({
                    let old = old.clone();
                    move || futures::executor::block_on(old.release())
                })
                .await
                .unwrap()
                .unwrap();
                assert!(!lock.exists());

                let successor = acquire_workspace_lease(root.path(), options())
                    .await
                    .unwrap();
                task::spawn_blocking(move || drop(old)).await.unwrap();
                assert!(lock.is_dir());
                assert!(matches!(
                    acquire_workspace_lease(root.path(), options()).await,
                    Err(AcquireWorkspaceLeaseError::InUse(_))
                ));
                successor.release().await.unwrap();
                assert!(!lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn release_waiter_cancellation_preserves_the_pending_heartbeat_join() {
        let root = tempfile::tempdir().unwrap();
        let lock_path = root.path().join(WORKSPACE_LOCK_NAME);
        std::fs::create_dir(&lock_path).unwrap();
        let (finish, held) = tokio::sync::oneshot::channel();
        let ownership = Arc::new(LeaseOwnership::new(Ownership::Held));
        let heartbeat = tokio::spawn({
            let lock_path = lock_path.clone();
            let ownership = ownership.clone();
            async move {
                held.await.unwrap();
                assert!(ownership.claim_release());
                std::fs::remove_dir(lock_path).unwrap();
                Ok(())
            }
        });
        let lease = WorkspaceLease {
            workspace_dir: root.path().into(),
            lock_path: lock_path.clone(),
            ownership,
            stop: CancellationToken::new(),
            heartbeat: Mutex::new(Some(heartbeat)),
        };
        let mut first = Box::pin(lease.release());
        assert!(futures::poll!(&mut first).is_pending());
        assert!(lease.stop.is_cancelled());
        drop(first);

        let mut second = Box::pin(lease.release());
        assert!(
            futures::poll!(&mut second).is_pending(),
            "retry skipped the heartbeat join"
        );
        assert!(lock_path.is_dir());
        finish.send(()).unwrap();
        second.await.unwrap();
        assert!(!lock_path.exists());
        assert!(lease.heartbeat.lock().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_panic_reports_compromise_without_releasing_the_lock() {
        let root = tempfile::tempdir().unwrap();
        task::LocalSet::new()
            .run_until(async {
                let (report, compromised) = tokio::sync::oneshot::channel();
                let _fault = test_fault::arm_once("workspace_lease.heartbeat");
                let lease = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        update_ms: Some(1_000),
                        retries: Some(0),
                        on_compromised: Some(Box::new(move |error| {
                            let _ = report.send(error.to_string());
                        })),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                assert_eq!(
                    time::timeout(Duration::from_secs(3), compromised)
                        .await
                        .unwrap()
                        .unwrap(),
                    "Workspace lease heartbeat stopped unexpectedly",
                );
                let blocked = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        ..Default::default()
                    },
                )
                .await;
                assert!(matches!(blocked, Err(AcquireWorkspaceLeaseError::InUse(_))));
                assert!(matches!(
                    lease.release().await,
                    Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
                ));
            })
            .await;
        assert!(root.path().join(WORKSPACE_LOCK_NAME).is_dir());
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_panic_without_a_handler_logs_the_report_then_exits_non_zero() {
        const CHILD: &str = "GARCON_TEST_LEASE_HEARTBEAT_ROOT";
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "workspace_lease::tests::heartbeat_panic_without_a_handler_logs_the_report_then_exits_non_zero",
                    "--nocapture",
                ])
                .env(CHILD, root.path())
                .env(crate::log::LOG_LEVEL_VARIABLE, "error")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            let report = stderr
                .find(r#"[workspace-lease] Heartbeat panicked {"error":"workspace_lease.heartbeat panicked: test fault at workspace_lease.heartbeat","location":"#)
                .expect(&stderr);
            let cause = stderr
                .find("Workspace lease heartbeat stopped unexpectedly")
                .expect(&stderr);
            assert!(report < cause, "{stderr}");
            return;
        };

        task::LocalSet::new()
            .run_until(async {
                let _fault = test_fault::arm_once("workspace_lease.heartbeat");
                let _lease = acquire_workspace_lease(
                    Path::new(&root),
                    WorkspaceLeaseOptions {
                        update_ms: Some(1_000),
                        retries: Some(0),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                time::sleep(Duration::from_secs(30)).await;
            })
            .await;
        unreachable!("a heartbeat panic without a handler exits the process");
    }

    #[tokio::test]
    async fn a_heartbeat_that_ends_without_a_stop_request_reports_compromise() {
        let root = tempfile::tempdir().unwrap();
        let reported = Rc::new(RefCell::new(None));
        let ownership = Arc::new(LeaseOwnership::new(Ownership::Released));
        let result = run_heartbeat(
            Heartbeat {
                path: root.path().join(WORKSPACE_LOCK_NAME),
                ownership: ownership.clone(),
                stale: 30_000,
                update: 5_000,
                mtime: 0,
                precision: MtimePrecision::Milliseconds,
                last_update: 0,
                next_update: time::Instant::now(),
                clock: Rc::new(SystemClock),
                stop: CancellationToken::new(),
            },
            Some(Box::new({
                let reported = reported.clone();
                move |error| *reported.borrow_mut() = Some(error.to_string())
            })),
        )
        .await;
        assert!(result.is_ok());
        assert!(ownership.is(Ownership::Compromised));
        assert_eq!(
            reported.borrow().as_deref(),
            Some("Workspace lease heartbeat stopped unexpectedly")
        );
    }

    #[test]
    fn dropping_a_running_heartbeat_reports_compromise_and_keeps_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = task::LocalSet::new();
        let reported = Rc::new(RefCell::new(None));
        let lease = local.block_on(&runtime, async {
            let lease = acquire_workspace_lease(
                root.path(),
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    on_compromised: Some(Box::new({
                        let reported = reported.clone();
                        move |error| *reported.borrow_mut() = Some(error.to_string())
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            // Lets the heartbeat start and wait for its first update.
            time::sleep(Duration::from_millis(20)).await;
            lease
        });
        assert!(reported.borrow().is_none());
        drop(local);
        assert_eq!(
            reported.borrow().as_deref(),
            Some("Workspace lease heartbeat stopped unexpectedly")
        );
        let lock = lease.workspace_dir.join(WORKSPACE_LOCK_NAME);
        drop(lease);
        assert!(lock.is_dir());
    }

    #[tokio::test]
    async fn a_failed_lock_removal_returns_its_error_without_reporting_compromise() {
        let root = tempfile::tempdir().unwrap();
        task::LocalSet::new()
            .run_until(async {
                let reported = Rc::new(Cell::new(false));
                let lease = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        on_compromised: Some(Box::new({
                            let reported = reported.clone();
                            move |_| reported.set(true)
                        })),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                // A file inside the lock directory makes its removal fail.
                std::fs::write(
                    lease
                        .workspace_dir
                        .join(WORKSPACE_LOCK_NAME)
                        .join("blocker"),
                    "",
                )
                .unwrap();
                assert!(matches!(
                    lease.release().await,
                    Err(ReleaseWorkspaceLeaseError::Io(_))
                ));
                assert!(!reported.get());
            })
            .await;
    }

    #[tokio::test]
    async fn dropping_a_lease_before_the_local_set_ends_removes_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join(WORKSPACE_LOCK_NAME);
        task::LocalSet::new()
            .run_until(async {
                let _lease = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                assert!(lock.is_dir());
            })
            .await;
        assert!(!lock.exists());
    }

    #[tokio::test]
    async fn dropping_a_compromised_lease_leaves_the_directory_alone() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join(WORKSPACE_LOCK_NAME);
        task::LocalSet::new()
            .run_until(async {
                let (report, compromised) = tokio::sync::oneshot::channel();
                let lease = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        update_ms: Some(1_000),
                        on_compromised: Some(Box::new(move |_| report.send(()).unwrap())),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                set_times(&lock, 3_000).await.unwrap();
                time::timeout(Duration::from_secs(10), compromised)
                    .await
                    .unwrap()
                    .unwrap();
                drop(lease);
                assert!(lock.is_dir());
            })
            .await;
        assert!(lock.is_dir());
        assert_eq!(modified_ms(&lock).await.unwrap(), 3_000);
    }

    #[tokio::test]
    async fn retries_stale_lock_creation_but_leaves_nonempty_directories_alone() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join(WORKSPACE_LOCK_NAME);
        let clock = ManualClock::new(5_000);
        fs::create_dir(&lock).await.unwrap();
        set_times(&lock, 3_000).await.unwrap();
        let error = acquire_lock(&lock, 2_000, &clock).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        clock.advance(1);
        acquire_lock(&lock, 2_000, &clock).await.unwrap();

        fs::write(lock.join("synthetic"), b"untouched")
            .await
            .unwrap();
        set_times(&lock, 3_000).await.unwrap();
        let error = acquire_lock(&lock, 2_000, &clock).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::DirectoryNotEmpty);
        assert_eq!(
            fs::read(lock.join("synthetic")).await.unwrap(),
            b"untouched"
        );
    }

    #[tokio::test]
    async fn a_changed_mtime_compromises_the_lease_without_removing_it() {
        task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let lock = root.path().join(WORKSPACE_LOCK_NAME);
                let (report, compromised) = tokio::sync::oneshot::channel();
                let lease = acquire_workspace_lease(
                    root.path(),
                    WorkspaceLeaseOptions {
                        retries: Some(0),
                        update_ms: Some(1_000),
                        on_compromised: Some(Box::new(move |error| {
                            report.send(error.to_string()).unwrap()
                        })),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                set_times(&lock, 3_000).await.unwrap();
                assert_eq!(
                    time::timeout(Duration::from_secs(10), compromised)
                        .await
                        .unwrap()
                        .unwrap(),
                    "Unable to update lock within the stale threshold"
                );
                assert!(matches!(
                    lease.release().await,
                    Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
                ));
                assert!(lock.is_dir());
            })
            .await;
    }
}
