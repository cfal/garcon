use std::{
    io,
    path::Path,
    sync::{Arc, mpsc},
    thread::JoinHandle,
};

use garcon_base::{
    log::Logger, panic_containment::contain_sync, runtime_thread::SERVER_STACK_BYTES,
};
use tokio::sync::oneshot;

use super::{
    builder::{BuildRequest, MigrationBuilder, ReceiptRecord},
    control::BuildControl,
    failure::{FailureKind, MigrationFailure, TEMPORARY_NOT_CREATED},
    files::{
        non_empty_size, remove_database, remove_if_exists, sha256_file_paced, sqlite_sidecars, wal,
    },
    verifier::MigrationVerifier,
};

pub type FreeSpaceProbe = dyn Fn(&Path) -> io::Result<u64> + Send + Sync;

pub const FREE_SPACE_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct WorkerSteps {
    pub builder: Arc<dyn MigrationBuilder>,
    pub verifier: Arc<dyn MigrationVerifier>,
    pub free_space: Arc<FreeSpaceProbe>,
}

pub(crate) enum Job {
    Build {
        request: BuildRequest,
        control: Arc<BuildControl>,
        reply: oneshot::Sender<Result<VerifiedLedger, MigrationFailure>>,
    },
}

pub(super) struct VerifiedLedger {
    pub receipt: ReceiptRecord,
    pub target_bytes: u64,
    pub temporary_sha256: String,
}

pub(crate) struct MigrationWorker {
    jobs: mpsc::Sender<Job>,
    thread: JoinHandle<()>,
}

impl MigrationWorker {
    pub(crate) fn spawn(steps: WorkerSteps) -> io::Result<Self> {
        let (jobs, receiver) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("ledger-migration".into())
            .stack_size(SERVER_STACK_BYTES)
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    run(&steps, job);
                }
            })?;
        Ok(Self { jobs, thread })
    }

    pub(crate) fn submit(&self, job: Job) -> bool {
        self.jobs.send(job).is_ok()
    }

    pub(crate) async fn join(self) {
        let Self { jobs, thread } = self;
        drop(jobs);
        let _ = tokio::task::spawn_blocking(move || thread.join()).await;
    }
}

fn run(steps: &WorkerSteps, job: Job) {
    match job {
        Job::Build {
            request,
            control,
            reply,
        } => {
            let result = contained(|| build(steps, &request, &control));
            if result
                .as_ref()
                .is_err_and(|failure| failure.code != TEMPORARY_NOT_CREATED)
                && let Err(error) = remove_database(&request.temporary)
            {
                super::LOGGER.warn(&format!(
                    "Could not remove the abandoned migration target for chat {}: {error}",
                    request.chat_id
                ));
            }
            let _ = reply.send(result);
        }
    }
}

fn contained<T>(work: impl FnOnce() -> Result<T, MigrationFailure>) -> Result<T, MigrationFailure> {
    contain_sync("ledger.migration.worker", work).unwrap_or_else(|report| {
        Err(MigrationFailure::from_panic(format!(
            "Ledger migration panicked: {}",
            report.message
        )))
    })
}

fn build(
    steps: &WorkerSteps,
    request: &BuildRequest,
    control: &BuildControl,
) -> Result<VerifiedLedger, MigrationFailure> {
    control.check()?;
    let required = request.source.legacy.size + FREE_SPACE_HEADROOM_BYTES;
    let available = (steps.free_space)(&request.files.directory)
        .map_err(|error| MigrationFailure::from_io(&error))?;
    if available <= required {
        return Err(MigrationFailure::low_disk(available, required));
    }
    let stable = || -> Result<bool, MigrationFailure> {
        request
            .files
            .source_stable(&request.source)
            .map_err(|error| MigrationFailure::from_io(&error))
    };
    let changed = || MigrationFailure::source_changed("Legacy ledger changed during migration");
    let built = match steps.builder.build(request, control) {
        Ok(built) => built,
        Err(failure) if failure.kind == FailureKind::SourceCorrupt && !stable()? => {
            return Err(changed());
        }
        Err(failure) => return Err(failure),
    };
    control.check()?;
    match steps.verifier.verify(request, &built, control) {
        Ok(()) => {}
        Err(failure) if failure.kind == FailureKind::ParityMismatch && !stable()? => {
            return Err(changed());
        }
        Err(failure) => return Err(failure),
    }
    control.check()?;
    if !stable()? {
        return Err(changed());
    }
    release_verification_sidecars(&request.temporary)?;
    let temporary_sha256 = sha256_file_paced(&request.temporary, control)?;
    Ok(VerifiedLedger {
        receipt: built.receipt.record(),
        target_bytes: built.target_bytes,
        temporary_sha256,
    })
}

fn release_verification_sidecars(temporary: &Path) -> Result<(), MigrationFailure> {
    let io = |error: io::Error| MigrationFailure::from_io(&error);
    if non_empty_size(&wal(temporary)).map_err(io)? > 0 {
        return Err(MigrationFailure::new(
            FailureKind::Transient,
            "LEDGER_MIGRATION_TARGET_WAL",
            "The verified temporary ledger still has WAL content",
        ));
    }
    for sidecar in sqlite_sidecars(temporary) {
        remove_if_exists(&sidecar).map_err(io)?;
    }
    Ok(())
}
