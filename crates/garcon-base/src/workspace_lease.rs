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

use crate::errors::{DiagnosticError, ErrorMetadata, io_error_metadata};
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
    pub stale_after: Option<Duration>,
    pub update_interval: Option<Duration>,
    pub retries: Option<usize>,
    pub on_compromised: Option<Box<dyn FnOnce(WorkspaceLeaseCompromised)>>,
}

#[derive(Clone, Copy)]
struct LeaseTiming {
    stale_after: Duration,
    update_interval: Duration,
}

impl WorkspaceLeaseOptions {
    fn timing(&self) -> LeaseTiming {
        let whole_millis = |value: Duration| {
            Duration::from_millis(u64::try_from(value.as_millis()).unwrap_or(u64::MAX))
        };
        let stale_after = whole_millis(self.stale_after.unwrap_or(Duration::from_secs(30)))
            .max(Duration::from_secs(2));
        let update_interval = whole_millis(
            self.update_interval
                .unwrap_or(Duration::from_secs(5))
                .clamp(Duration::from_secs(1), stale_after / 2),
        );
        LeaseTiming {
            stale_after,
            update_interval,
        }
    }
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
    let timing = options.timing();
    let mut delays = retry_delays(options.retries.unwrap_or(12), random).into_iter();
    let mut errors = HashMap::<String, usize>::new();
    let mut most_frequent: Option<(usize, io::Error)> = None;
    let (mtime, precision) = loop {
        match acquire_lock(&lock_path, timing.stale_after, clock.as_ref()).await {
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
            timing,
            mtime,
            precision,
            last_update: clock.now_ms(),
            next_update: time::Instant::now() + timing.update_interval,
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
    stale_after: Duration,
    clock: &dyn Clock,
) -> io::Result<(i64, MtimePrecision)> {
    match fs::create_dir(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            match modified_ms(path).await {
                Ok(mtime) if older_than(mtime, clock.now_ms(), stale_after) => {
                    remove_lock(path).await?
                }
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

fn older_than(previous: i64, now: i64, stale_after: Duration) -> bool {
    now > previous && Duration::from_millis(now.abs_diff(previous)) > stale_after
}

struct Heartbeat {
    path: PathBuf,
    ownership: Arc<LeaseOwnership>,
    timing: LeaseTiming,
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
            if exit_without_handler {
                std::process::exit(1);
            }
            Err(ReleaseWorkspaceLeaseError::AlreadyReleased)
        }
        Err(report) => {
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
        timing,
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
                timing.update_interval
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || older_than(last_update, clock.now_ms(), timing.stale_after) =>
            {
                break error;
            }
            Err(_) => Duration::from_secs(1),
        };
        next_update = time::Instant::now() + delay;
    };
    Err(HeartbeatError::Compromised(cause))
}

impl DiagnosticError for WorkspaceInUseError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::coded("WorkspaceInUseError", Self::CODE)
    }
}

impl DiagnosticError for LockHeldError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::coded("Error", Self::CODE)
    }
}

impl DiagnosticError for WorkspaceLeaseCompromised {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::coded("Error", Self::CODE)
    }
}

impl DiagnosticError for AcquireWorkspaceLeaseError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        match self {
            Self::Io(error) => io_error_metadata(error),
            Self::InUse(error) => error.diagnostic_metadata(),
        }
    }
}

#[cfg(test)]
mod tests;
