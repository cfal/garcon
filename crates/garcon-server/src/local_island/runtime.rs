use std::{ffi::OsString, future::Future, rc::Rc, sync::Arc, thread};

use async_trait::async_trait;
use garcon_base::{
    log::create_logger,
    panic_containment::{PanicReport, contain_future, contain_sync},
    runtime_thread::{SERVER_STACK_BYTES, build_server_runtime},
};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_executor::{Executor, ExecutorOptions};
use garcon_executor_facade::{CredentialResolver, ExecutorFacade, backend::InventoryPort};
use garcon_interface::{
    execution_runtime::{ExecutionRuntimeApi, ExecutorAvailability, ExecutorInfo},
    resources::ExecutorResult,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinError, JoinSet, LocalSet},
};
use tokio_util::sync::CancellationToken;

use super::{
    OwnedExecutorError,
    request::{Lane, Operation, Request},
    reverse_credentials::{self, ReverseSender},
    shutdown::{Shutdown, ShutdownResult, island_failed},
};

pub const THREAD_NAME: &str = "garcon-local-executor";
const CONTROL_QUEUE: usize = 16;
const WORK_QUEUE: usize = 16;
const CONTROL_IN_FLIGHT: usize = 8;
const WORK_IN_FLIGHT: usize = 8;

pub struct LocalIslandOptions {
    pub project_base_path: String,
    pub workspace_dir: String,
    pub user_shell: Option<String>,
    pub child_environment: Option<Vec<(OsString, OsString)>>,
}

pub(super) struct LocalBackend {
    control: mpsc::Sender<Request>,
    work: mpsc::Sender<Request>,
    availability: watch::Receiver<ExecutorAvailability>,
}

#[async_trait]
impl InventoryPort for LocalBackend {
    fn availability(&self) -> ExecutorAvailability {
        *self.availability.borrow()
    }

    async fn info(&self) -> Result<ExecutorInfo, OwnedExecutorError> {
        self.call(Inventory).await
    }
}

impl LocalBackend {
    pub(super) async fn call<O: Operation>(
        &self,
        operation: O,
    ) -> Result<O::Output, OwnedExecutorError> {
        let (request, response) = Request::new(operation);
        let lane = match request.lane {
            Lane::Control => &self.control,
            Lane::Work => &self.work,
        };
        let _ = lane.send(request).await;
        // A dropped request resolves its response from its own dispatch stage.
        response.await.map_err(|_| island_failed())?
    }
}

struct Inventory;

impl Operation for Inventory {
    const LANE: Lane = Lane::Control;
    type Output = ExecutorInfo;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<ExecutorInfo> {
        api.get_info(None).await
    }
}

/// Owns the thread independently of its cloneable request handle.
pub struct LocalIsland {
    facade: ExecutorFacade,
    pub(super) backend: Arc<LocalBackend>,
    shutdown: Shutdown,
}

impl LocalIsland {
    pub async fn start(
        options: LocalIslandOptions,
        resolve: CredentialResolver,
    ) -> Result<Self, OwnedExecutorError> {
        Self::start_with(options, resolve, Executor::start, async |api| {
            api.get_info(None).await.map(|_| ())
        })
        .await
    }

    pub fn facade(&self) -> &ExecutorFacade {
        &self.facade
    }

    pub fn subscribe_availability(&self) -> watch::Receiver<ExecutorAvailability> {
        // Coalescing is valid for Local's single terminal transition, not for remote observers.
        let mut subscription = self.backend.availability.clone();
        subscription.mark_unchanged();
        subscription
    }

    pub async fn shutdown(self) -> Result<(), OwnedExecutorError> {
        self.shutdown.join().await
    }

    async fn start_with<S, Start, F, Fut>(
        options: LocalIslandOptions,
        resolve: CredentialResolver,
        start: S,
        verify: F,
    ) -> Result<Self, OwnedExecutorError>
    where
        S: FnOnce(ExecutorOptions) -> Start + Send + 'static,
        Start: Future<Output = ExecutorResult<Executor>> + 'static,
        F: FnOnce(Rc<dyn ExecutionRuntimeApi>) -> Fut + Send + 'static,
        Fut: Future<Output = ExecutorResult<()>> + 'static,
    {
        let (control, incoming_control) = mpsc::channel(CONTROL_QUEUE);
        let (work, incoming_work) = mpsc::channel(WORK_QUEUE);
        let (status, availability) = watch::channel(ExecutorAvailability::Offline);
        let (ready, started) = oneshot::channel();
        let (on_exit, exited) = oneshot::channel::<()>();
        let seal = CancellationToken::new();
        let (reverse_send, reverse_receive) = reverse_credentials::channel();
        let inputs = ThreadInputs {
            seal: seal.clone(),
            ready,
            status,
            control: incoming_control,
            work: incoming_work,
        };
        let thread = thread::Builder::new()
            .name(THREAD_NAME.into())
            .stack_size(SERVER_STACK_BYTES)
            .spawn(move || {
                let _on_exit = on_exit;
                contain_sync("local_island.thread", || {
                    let driver = build_server_runtime()
                        .map_err(|error| OwnedExecutorError::from_local(Box::new(error)))?;
                    LocalSet::new()
                        .block_on(&driver, run(options, reverse_send, inputs, start, verify))
                })
                .unwrap_or_else(|report| Err(log_failure(report)))
            })
            .map_err(|error| OwnedExecutorError::from_local(Box::new(error)))?;
        let shutdown = Shutdown::watch(seal, thread, exited, reverse_receive.service(resolve));
        match started.await {
            Ok(Ok(())) => {
                let backend = Arc::new(LocalBackend {
                    control,
                    work,
                    availability,
                });
                Ok(Self {
                    facade: ExecutorFacade::from_backend(backend.clone()),
                    backend,
                    shutdown,
                })
            }
            Ok(Err(error)) => {
                let _ = shutdown.join().await;
                Err(error)
            }
            Err(_) => {
                shutdown.join().await?;
                Err(island_failed())
            }
        }
    }
}

struct ThreadInputs {
    seal: CancellationToken,
    ready: oneshot::Sender<ShutdownResult>,
    status: watch::Sender<ExecutorAvailability>,
    control: mpsc::Receiver<Request>,
    work: mpsc::Receiver<Request>,
}

async fn run<
    Start: Future<Output = ExecutorResult<Executor>>,
    Fut: Future<Output = ExecutorResult<()>>,
>(
    options: LocalIslandOptions,
    reverse: ReverseSender,
    inputs: ThreadInputs,
    start: impl FnOnce(ExecutorOptions) -> Start,
    verify: impl FnOnce(Rc<dyn ExecutionRuntimeApi>) -> Fut,
) -> ShutdownResult {
    let ThreadInputs {
        seal,
        ready,
        status,
        control,
        work,
    } = inputs;
    let executor = start(ExecutorOptions {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        project_base_path: options.project_base_path,
        terminal_runtime_id: None,
        user_shell: options.user_shell,
        child_environment: options.child_environment.map(Into::into),
        integrations: Some(reverse.integration_options(options.workspace_dir)),
    })
    .await;
    let executor = match executor {
        Ok(executor) => executor,
        Err(error) => {
            let _ = ready.send(Err(OwnedExecutorError::from_local(error)));
            return Ok(());
        }
    };
    let api = executor.api();
    let startup = contain_future("local_island.start", async { verify(api.clone()).await })
        .await
        .map_err(log_failure)
        .and_then(|result| result.map_err(OwnedExecutorError::from_local));
    if let Err(error) = startup {
        let disposed = dispose(&api).await;
        drop(api);
        drop(executor);
        let _ = ready.send(Err(error));
        return disposed;
    }

    status.send_replace(api.availability());
    let unsubscribe = api.on_availability_changed(Rc::new({
        let status = status.clone();
        move |availability| {
            status.send_replace(availability);
        }
    }));
    let result = if ready.send(Ok(())).is_ok() {
        drive(api.clone(), control, work, seal).await
    } else {
        Ok(())
    };
    if result.is_err() {
        unsubscribe();
        status.send_replace(ExecutorAvailability::Offline);
    }
    let disposed = dispose(&api).await;
    if result.is_ok() {
        unsubscribe();
    }
    drop(api);
    drop(executor);
    result.and(disposed)
}

async fn dispose(api: &Rc<dyn ExecutionRuntimeApi>) -> ShutdownResult {
    contain_future("local_island.dispose", api.dispose())
        .await
        .map_err(log_failure)?
        .map_err(OwnedExecutorError::from_local)
}

type Tasks = JoinSet<Result<(), PanicReport>>;

async fn drive(
    api: Rc<dyn ExecutionRuntimeApi>,
    mut control: mpsc::Receiver<Request>,
    mut work: mpsc::Receiver<Request>,
    seal: CancellationToken,
) -> ShutdownResult {
    let mut sealed = false;
    let mut control_drained = false;
    let mut work_drained = false;
    let mut control_tasks = Tasks::new();
    let mut work_tasks = Tasks::new();
    let result = loop {
        if control_drained && work_drained && control_tasks.is_empty() && work_tasks.is_empty() {
            break Ok(());
        }
        if seal.is_cancelled() && !sealed {
            control.close();
            work.close();
            sealed = true;
        }
        tokio::select! {
            () = seal.cancelled(), if !sealed => {}
            completed = control_tasks.join_next(), if !control_tasks.is_empty() => {
                if let Err(error) = completed_request(completed) { break Err(error); }
            }
            completed = work_tasks.join_next(), if !work_tasks.is_empty() => {
                if let Err(error) = completed_request(completed) { break Err(error); }
            }
            request = control.recv(), if !control_drained && control_tasks.len() < CONTROL_IN_FLIGHT => {
                control_drained = dispatch(request, &mut control_tasks, &api);
            }
            request = work.recv(), if !work_drained && work_tasks.len() < WORK_IN_FLIGHT => {
                work_drained = dispatch(request, &mut work_tasks, &api);
            }
            else => break Ok(()),
        }
    };
    drop(control);
    drop(work);
    if result.is_err() {
        tokio::join!(control_tasks.shutdown(), work_tasks.shutdown());
    }
    result
}

fn dispatch(
    request: Option<Request>,
    tasks: &mut Tasks,
    api: &Rc<dyn ExecutionRuntimeApi>,
) -> bool {
    if let Some(request) = request {
        tasks.spawn_local(contain_future(
            "local_island.request",
            request.dispatch(api.clone()),
        ));
        false
    } else {
        true
    }
}

fn completed_request(result: Option<Result<Result<(), PanicReport>, JoinError>>) -> ShutdownResult {
    match result {
        Some(Ok(Err(report))) => Err(log_failure(report)),
        Some(Err(_)) => Err(island_failed()),
        None | Some(Ok(Ok(()))) => Ok(()),
    }
}

fn log_failure(report: PanicReport) -> OwnedExecutorError {
    report.log(
        &create_logger("local-island"),
        "Local executor island failed",
    );
    island_failed()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
