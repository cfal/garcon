//! The stateless TaskWorker supervisor. Owned inputs and outputs move through
//! typed channels.
//!
//! A thread cannot be terminated from outside. Cancellation retires the result
//! and signals the handler immediately. Handlers must check the token during
//! long operations. The successor waits for the former handler's slot, even if
//! it ignores cancellation, so retired threads cannot pile up.

use std::{
    cell::RefCell,
    error::Error,
    future::{Future, pending},
    io,
    rc::{Rc, Weak},
    sync::{Arc, Mutex, mpsc},
    thread,
};

use garcon_contract::error_codes::ErrorCode;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    domain_error::DomainError,
    errors::{NamedError, error_metadata},
    keyed_lock::LockAborted,
    panic_containment::{contain_sync, panic_logger, test_fault},
    runtime_thread::SERVER_STACK_BYTES,
};

const MAX_QUEUED_TASKS: usize = 8;

/// A task error crosses the thread boundary as its original message and code.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct TaskFailure {
    pub message: String,
    pub code: Option<String>,
}

impl TaskFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }

    pub fn from_error(error: &(dyn Error + 'static)) -> Self {
        Self {
            message: error.to_string(),
            code: error_metadata(error).code.map(str::to_owned),
        }
    }

    fn into_error(self) -> Box<dyn Error> {
        NamedError {
            name: "Error".into(),
            message: self.message,
            code: self.code,
        }
        .into()
    }
}

pub type TaskWorkerResult<T> = Result<T, Box<dyn Error>>;
type Handler<T, I, O> =
    dyn Fn(T, Vec<I>, &CancellationToken) -> Result<O, TaskFailure> + Send + Sync;
type WorkerSlot<T, I, O> = RefCell<Option<mpsc::Sender<Job<T, I, O>>>>;
type WorkerJoin = Arc<Mutex<Option<thread::JoinHandle<()>>>>;

struct WorkerThread<T, I, O> {
    sender: mpsc::Sender<Job<T, I, O>>,
    join: WorkerJoin,
}

fn join_thread(join: &Mutex<Option<thread::JoinHandle<()>>>) {
    let mut handle = join.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(thread) = handle.take() {
        let _ = thread.join();
    }
}

/// Runs one task at a time on a lazily started, reusable thread.
pub struct TaskWorker<T, I, O> {
    thread_name: String,
    label: String,
    handler: Arc<Handler<T, I, O>>,
    thread: WorkerSlot<T, I, O>,
    join: RefCell<Option<WorkerJoin>>,
    admitted: Arc<Semaphore>,
    waiting: RefCell<Vec<WaitingAdmission>>,
    running: Arc<Semaphore>,
    closed: CancellationToken,
}

impl<T: Send + 'static, I: Send + 'static, O: Send + 'static> TaskWorker<T, I, O> {
    pub fn new(
        thread_name: impl Into<String>,
        label: impl Into<String>,
        handler: impl Fn(T, Vec<I>, &CancellationToken) -> Result<O, TaskFailure>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            thread_name: thread_name.into(),
            label: label.into(),
            handler: Arc::new(handler),
            thread: RefCell::default(),
            join: RefCell::default(),
            admitted: Arc::new(Semaphore::new(MAX_QUEUED_TASKS + 1)),
            waiting: RefCell::default(),
            running: Arc::new(Semaphore::new(1)),
            closed: CancellationToken::new(),
        }
    }

    pub fn run<'a>(
        &'a self,
        task: T,
        items: Vec<I>,
        signal: Option<&'a CancellationToken>,
    ) -> impl Future<Output = TaskWorkerResult<O>> + 'a {
        self.run_with_abort_reason(task, items, signal, || LockAborted.into())
    }

    pub fn run_with_abort_reason<'a>(
        &'a self,
        task: T,
        items: Vec<I>,
        signal: Option<&'a CancellationToken>,
        abort_reason: impl FnOnce() -> Box<dyn Error> + 'a,
    ) -> impl Future<Output = TaskWorkerResult<O>> + 'a {
        self.run_pending(PendingPayload(Some((task, items))), signal, abort_reason)
    }

    async fn run_pending(
        &self,
        mut payload: PendingPayload<(T, Vec<I>)>,
        signal: Option<&CancellationToken>,
        abort_reason: impl FnOnce() -> Box<dyn Error>,
    ) -> TaskWorkerResult<O> {
        if self.closed.is_cancelled() {
            return Err(self.closed_error());
        }
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(abort_reason());
        }
        let admitted = self.admit(signal)?;
        let cancelled = async {
            match signal {
                Some(signal) => signal.cancelled().await,
                None => pending().await,
            }
        };
        tokio::pin!(cancelled);
        let running = tokio::select! {
            biased;
            () = self.closed.cancelled() => return Err(self.closed_error()),
            () = &mut cancelled => return Err(abort_reason()),
            permit = self.running.clone().acquire_owned() => permit?,
        };
        let Some(admitted) = admitted.borrow_mut().take() else {
            return Err(abort_reason());
        };
        self.join_retired().await;
        if self.closed.is_cancelled() {
            return Err(self.closed_error());
        }
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(abort_reason());
        }
        let (reply, result) = oneshot::channel();
        let mut result = RetireReply(result);
        let token = self.closed.child_token();
        // INFALLIBLE: this run owns the payload and only dispatch takes it.
        let (task, items) = payload.0.take().expect("pending payload is consumed once");
        let job = Job {
            task,
            items,
            token: token.clone(),
            reply,
            slots: (admitted, running),
        };
        self.dispatch(job)?;
        let mut active = ActiveJob {
            token,
            thread: &self.thread,
            keep_thread: false,
        };
        let completion = tokio::select! {
            biased;
            () = self.closed.cancelled() => return Err(self.closed_error()),
            () = &mut cancelled => return Err(abort_reason()),
            result = &mut result.0 => result.map_err(|_| self.worker_error("worker exited"))?,
        };
        match completion.result {
            Ok(result) => {
                active.keep_thread = true;
                result.map_err(TaskFailure::into_error)
            }
            Err(panic) => Err(self.worker_error(&format!("worker failed: {panic}"))),
        }
    }

    /// Rejects active and queued waiters and signals the thread to stop.
    pub fn close(&self) {
        self.closed.cancel();
        self.thread.borrow_mut().take();
    }

    /// Seals admission and waits for the last thread to physically exit.
    pub async fn close_and_join(&self) {
        self.close();
        self.join_retired().await;
    }

    async fn join_retired(&self) {
        if self.thread.borrow().is_some() {
            return;
        }
        let join = self.join.borrow().clone();
        if let Some(join) = join {
            let _ = tokio::task::spawn_blocking(move || join_thread(&join)).await;
            self.join.borrow_mut().take();
        }
    }

    fn closed_error(&self) -> Box<dyn Error> {
        self.worker_error("is closed")
    }

    fn worker_error(&self, message: &str) -> Box<dyn Error> {
        format!("{} {message}", self.label).into()
    }

    fn admit(&self, signal: Option<&CancellationToken>) -> TaskWorkerResult<Rc<AdmissionSlot>> {
        let mut waiting = self.waiting.borrow_mut();
        // Abort listeners remove queued jobs synchronously in Bun. Reclaim
        // their capacity even if the canceled future has not been polled yet.
        waiting.retain(WaitingAdmission::retain_slot);
        let permit = self.admitted.clone().try_acquire_owned().map_err(|_| {
            DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                format!("{} capacity is full. Try again later.", self.label),
                503,
                true,
            )
        })?;
        let slot = Rc::new(RefCell::new(Some(permit)));
        if let Some(signal) = signal {
            waiting.push(WaitingAdmission {
                signal: signal.clone(),
                slot: Rc::downgrade(&slot),
            });
        }
        Ok(slot)
    }

    fn dispatch(&self, job: Job<T, I, O>) -> TaskWorkerResult<()> {
        let mut thread = self.thread.borrow_mut();
        let sender = match &mut *thread {
            Some(sender) => sender,
            slot @ None => match spawn_worker(self.thread_name.clone(), self.handler.clone()) {
                Ok(worker) => {
                    self.join.replace(Some(worker.join));
                    slot.insert(worker.sender)
                }
                Err(error) => {
                    drop_off_core(job);
                    return Err(self.worker_error(&format!("worker failed: {error}")));
                }
            },
        };
        if let Err(mpsc::SendError(job)) = sender.send(job) {
            drop_off_core(job);
            thread.take();
            return Err(self.worker_error("worker exited"));
        }
        Ok(())
    }
}

impl<T, I, O> Drop for TaskWorker<T, I, O> {
    fn drop(&mut self) {
        self.closed.cancel();
        self.thread.get_mut().take();
        if let Some(join) = self.join.get_mut().take() {
            // A handler may ignore cancellation. Its thread holds no workspace
            // handle, so the loop leaves the join to the blocking pool;
            // `close_and_join` remains the orderly path.
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => drop(runtime.spawn_blocking(move || join_thread(&join))),
                Err(_) => join_thread(&join),
            }
        }
    }
}

type AdmissionSlot = RefCell<Option<OwnedSemaphorePermit>>;

struct WaitingAdmission {
    signal: CancellationToken,
    slot: Weak<AdmissionSlot>,
}

impl WaitingAdmission {
    fn retain_slot(&self) -> bool {
        let Some(slot) = self.slot.upgrade() else {
            return false;
        };
        if self.signal.is_cancelled() {
            slot.borrow_mut().take();
        }
        slot.borrow().is_some()
    }
}

struct PendingPayload<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Drop for PendingPayload<T> {
    fn drop(&mut self) {
        if let Some(payload) = self.0.take() {
            drop_off_core(payload);
        }
    }
}

struct RetireReply<O: Send + 'static>(oneshot::Receiver<Completion<O>>);

impl<O: Send + 'static> Drop for RetireReply<O> {
    fn drop(&mut self) {
        // A reply racing with cancellation can already own a whole transcript.
        // Closing first means any later send fails and drops it on the worker.
        self.0.close();
        if let Ok(reply) = self.0.try_recv() {
            drop_off_core(reply.result);
        }
    }
}

fn drop_off_core(value: impl Send + 'static) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        drop(runtime.spawn_blocking(move || drop(value)));
    }
}

struct ActiveJob<'a, T, I, O> {
    token: CancellationToken,
    thread: &'a WorkerSlot<T, I, O>,
    keep_thread: bool,
}

impl<T, I, O> Drop for ActiveJob<'_, T, I, O> {
    fn drop(&mut self) {
        if !self.keep_thread {
            self.token.cancel();
            self.thread.borrow_mut().take();
        }
    }
}

type Slots = (OwnedSemaphorePermit, OwnedSemaphorePermit);

struct Job<T, I, O> {
    task: T,
    items: Vec<I>,
    token: CancellationToken,
    reply: oneshot::Sender<Completion<O>>,
    slots: Slots,
}

struct Completion<O> {
    result: Result<Result<O, TaskFailure>, String>,
    _slots: Slots,
}

fn spawn_worker<T: Send + 'static, I: Send + 'static, O: Send + 'static>(
    name: String,
    handler: Arc<Handler<T, I, O>>,
) -> io::Result<WorkerThread<T, I, O>> {
    let (send, jobs) = mpsc::channel::<Job<T, I, O>>();
    let builder = thread::Builder::new()
        .name(name)
        .stack_size(SERVER_STACK_BYTES);
    let handle = builder.spawn(move || {
        for Job {
            task,
            items,
            token,
            reply,
            slots,
        } in jobs
        {
            if token.is_cancelled() {
                break;
            }
            let result = contain_sync("task_worker.job", || {
                test_fault::maybe_panic("task_worker.job");
                handler(task, items, &token)
            })
            .map_err(|report| {
                report.log(&panic_logger("task-worker"), "Worker job panicked");
                report.message
            });
            // The controller retains the permits until it processes the outcome.
            let retire = result.is_err() || token.is_cancelled();
            let sent = reply
                .send(Completion {
                    result,
                    _slots: slots,
                })
                .is_ok();
            if retire || !sent {
                break;
            }
        }
    })?;
    Ok(WorkerThread {
        sender: send,
        join: Arc::new(Mutex::new(Some(handle))),
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[tokio::test]
async fn close_and_join_waits_for_a_retired_handler_to_exit() {
    let (started, entered) = oneshot::channel();
    let started = Mutex::new(Some(started));
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    let worker = TaskWorker::new("held-test-job", "Test job", move |(), _: Vec<()>, _| {
        started.lock().unwrap().take().unwrap().send(()).unwrap();
        held.lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        Ok(())
    });
    let mut job = Box::pin(worker.run((), vec![], None));
    tokio::select! {
        result = &mut job => panic!("job settled before entering: {result:?}"),
        reached = entered => reached.unwrap(),
    }
    drop(job);
    let mut close = Box::pin(worker.close_and_join());
    assert!(futures::poll!(&mut close).is_pending());
    release.send(()).unwrap();
    close.await;
}
