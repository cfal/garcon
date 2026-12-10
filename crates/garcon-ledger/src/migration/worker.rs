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
    builder::{BuildRequest, BuiltLedger, MigrationBuilder},
    control::BuildControl,
    failure::MigrationFailure,
    files::{ChatFiles, remove_database},
    recovery::{RecoveryPlan, validate_dual_file},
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
        reply: oneshot::Sender<Result<BuiltLedger, MigrationFailure>>,
    },
    Validate {
        files: ChatFiles,
        control: Arc<BuildControl>,
        reply: oneshot::Sender<Result<RecoveryPlan, MigrationFailure>>,
    },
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

    pub(crate) fn submit(&self, job: Job) -> Result<(), Job> {
        self.jobs.send(job).map_err(|error| error.0)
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
            if result.is_err()
                && let Err(error) = remove_database(&request.temporary)
            {
                super::LOGGER.warn(&format!(
                    "Could not remove the abandoned migration target for chat {}: {error}",
                    request.chat_id
                ));
            }
            let _ = reply.send(result);
        }
        Job::Validate {
            files,
            control,
            reply,
        } => {
            let _ = reply.send(contained(|| validate_dual_file(&files, &control)));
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
) -> Result<BuiltLedger, MigrationFailure> {
    control.check()?;
    let required = request.source.legacy.size + FREE_SPACE_HEADROOM_BYTES;
    let available = (steps.free_space)(&request.files.directory)
        .map_err(|error| MigrationFailure::from_io(&error))?;
    if available <= required {
        return Err(MigrationFailure::low_disk(available, required));
    }
    let built = steps.builder.build(request, control)?;
    control.check()?;
    steps.verifier.verify(request, &built, control)?;
    control.check()?;
    if !request
        .files
        .source_unchanged(&request.source)
        .map_err(|error| MigrationFailure::from_io(&error))?
    {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger changed during migration",
        ));
    }
    Ok(built)
}
