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
    failure::{FailureKind, MigrationFailure},
    files::{
        create_exclusive, non_empty_size, remove_database, remove_if_exists, sha256_file_paced,
        sqlite_sidecars, wal,
    },
    verifier::MigrationVerifier,
};

pub type FreeSpaceProbe = dyn Fn(&Path) -> io::Result<u64> + Send + Sync;

pub const FREE_SPACE_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct WorkerSteps {
    pub builder: Arc<dyn MigrationBuilder>,
    pub verifier: Arc<dyn MigrationVerifier>,
    pub free_space: Arc<FreeSpaceProbe>,
}

pub(crate) struct BuildJob {
    pub request: BuildRequest,
    pub control: Arc<BuildControl>,
    pub reply: oneshot::Sender<Result<VerifiedLedger, MigrationFailure>>,
}

#[derive(Debug)]
pub(super) struct VerifiedLedger {
    pub receipt: ReceiptRecord,
    pub target_bytes: u64,
    pub temporary_sha256: String,
}

pub(crate) struct MigrationWorker {
    jobs: mpsc::Sender<BuildJob>,
    thread: JoinHandle<()>,
}

impl MigrationWorker {
    pub(crate) fn spawn(steps: WorkerSteps) -> io::Result<Self> {
        let (jobs, receiver) = mpsc::channel();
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

    pub(crate) fn submit(&self, job: BuildJob) -> bool {
        self.jobs.send(job).is_ok()
    }

    pub(crate) async fn join(self) {
        let Self { jobs, thread } = self;
        drop(jobs);
        let _ = tokio::task::spawn_blocking(move || thread.join()).await;
    }
}

fn run(
    steps: &WorkerSteps,
    BuildJob {
        request,
        control,
        reply,
    }: BuildJob,
) {
    let mut created = false;
    let result = contained(|| {
        control.check()?;
        let required = request.source.legacy.size + FREE_SPACE_HEADROOM_BYTES;
        let available = (steps.free_space)(&request.files.directory)?;
        if available <= required {
            return Err(MigrationFailure::low_disk(available, required));
        }
        control.check()?;
        create_exclusive(&request.temporary)
            .map_err(|error| MigrationFailure::temporary_not_created(&error))?;
        created = true;
        build(steps, &request, &control)
    });
    if created
        && result.is_err()
        && let Err(error) = remove_database(&request.temporary)
    {
        super::LOGGER.warn(&format!(
            "Could not remove the abandoned migration target for chat {}: {error}",
            request.chat_id
        ));
    }
    let _ = reply.send(result);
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
    let stable = || request.files.source_stable(&request.source);
    let changed = || MigrationFailure::source_changed("Legacy ledger changed during migration");
    let built = steps.builder.build(request, control).and_then(|built| {
        control.check()?;
        steps.verifier.verify(request, &built, control)?;
        Ok(built)
    });
    let built = match built {
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::SourceCorrupt | FailureKind::ParityMismatch
            ) && !stable()? =>
        {
            return Err(changed());
        }
        result => result?,
    };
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
    if non_empty_size(&wal(temporary))? > 0 {
        return Err(MigrationFailure::new(
            FailureKind::Transient,
            "LEDGER_MIGRATION_TARGET_WAL",
            "The verified temporary ledger still has WAL content",
        ));
    }
    for sidecar in sqlite_sidecars(temporary) {
        remove_if_exists(&sidecar)?;
    }
    Ok(())
}
