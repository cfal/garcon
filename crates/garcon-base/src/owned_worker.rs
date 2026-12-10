use std::{
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    log::create_logger,
    panic_containment::{contain_sync, defer},
    runtime_thread::SERVER_STACK_BYTES,
};

#[derive(Debug)]
pub enum Refused {
    Cancelled,
    Closed,
}

type Job<R, P> = Box<dyn FnOnce(&R) -> Finished<P> + Send>;
type Reply = Box<dyn FnOnce(OwnedSemaphorePermit) + Send>;
type Queued<T> = (OwnedSemaphorePermit, T);
type JobSender<R, P> = mpsc::Sender<Queued<Job<R, P>>>;
type Shared<T> = Arc<Mutex<Option<T>>>;

struct Finished<P> {
    published: Option<P>,
    reply: Reply,
}

struct Inbox<R, P> {
    pending: Mutex<Option<JobSender<R, P>>>,
    pools: Box<[Arc<Semaphore>]>,
    sealed: CancellationToken,
}

impl<R, P> Inbox<R, P> {
    fn seal(&self) {
        lock(&self.pending).take();
        for pool in &self.pools {
            pool.close();
        }
        self.sealed.cancel();
    }
}

pub struct OwnedWorker<R, P> {
    inbox: Arc<Inbox<R, P>>,
    thread: Shared<thread::JoinHandle<()>>,
    joining: Arc<Mutex<()>>,
    detached: bool,
    closed: Shared<io::Result<()>>,
    completions: TaskTracker,
}

pub struct Permit<R, P> {
    inbox: Arc<Inbox<R, P>>,
    permit: OwnedSemaphorePermit,
    cancel: CancellationToken,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Custody {
    Joined,
    Detaching,
}

impl<R: 'static, P: Send + 'static> OwnedWorker<R, P> {
    pub async fn open<M: Send + 'static>(
        name: &'static str,
        pools: &[usize],
        open: impl FnOnce() -> Option<(R, M)> + Send + 'static,
        available: impl Fn(&R) -> bool + Send + 'static,
        close: impl FnOnce(R) -> io::Result<()> + Send + 'static,
        publish: impl FnMut(P) + 'static,
    ) -> io::Result<(Self, Option<M>)> {
        Self::start(
            Custody::Joined,
            name,
            pools,
            open,
            available,
            close,
            publish,
        )
        .await
    }

    pub async fn open_detaching<M: Send + 'static>(
        name: &'static str,
        pools: &[usize],
        open: impl FnOnce() -> Option<(R, M)> + Send + 'static,
        available: impl Fn(&R) -> bool + Send + 'static,
        close: impl FnOnce(R) -> io::Result<()> + Send + 'static,
        publish: impl FnMut(P) + 'static,
    ) -> io::Result<(Self, Option<M>)> {
        Self::start(
            Custody::Detaching,
            name,
            pools,
            open,
            available,
            close,
            publish,
        )
        .await
    }

    async fn start<M: Send + 'static>(
        custody: Custody,
        name: &'static str,
        pools: &[usize],
        open: impl FnOnce() -> Option<(R, M)> + Send + 'static,
        available: impl Fn(&R) -> bool + Send + 'static,
        close: impl FnOnce(R) -> io::Result<()> + Send + 'static,
        mut publish: impl FnMut(P) + 'static,
    ) -> io::Result<(Self, Option<M>)> {
        let capacity = pools.iter().sum::<usize>().max(1);
        let (pending, mut jobs) = mpsc::channel::<Queued<Job<R, P>>>(capacity);
        let (settled, mut finished) = mpsc::channel::<Queued<Finished<P>>>(capacity);
        let (opened, ready) = oneshot::channel();
        let inbox = Arc::new(Inbox {
            pending: Mutex::new(Some(pending)),
            pools: pools
                .iter()
                .map(|&permits| Arc::new(Semaphore::new(permits)))
                .collect(),
            sealed: CancellationToken::new(),
        });
        let closed: Shared<io::Result<()>> = Arc::new(Mutex::new(None));
        let thread = thread::Builder::new()
            .name(name.into())
            .stack_size(SERVER_STACK_BYTES)
            .spawn({
                let (inbox, closed) = (inbox.clone(), closed.clone());
                move || {
                    let _seal = defer(|| inbox.seal());
                    let Some((resource, metadata)) =
                        contained(name, "Owned worker panicked opening its resource.", open)
                            .flatten()
                    else {
                        return;
                    };
                    if opened.send(metadata).is_ok() {
                        serve(name, &inbox, &resource, &mut jobs, &settled, &available);
                    }
                    let outcome =
                        contained(name, "Owned worker panicked closing its resource.", || {
                            close(resource)
                        })
                        .unwrap_or_else(|| {
                            Err(io::Error::other(format!(
                                "{name} panicked closing its resource"
                            )))
                        });
                    lock(&closed).replace(outcome);
                }
            })?;
        let worker = Self {
            inbox,
            thread: Arc::new(Mutex::new(Some(thread))),
            joining: Arc::default(),
            detached: false,
            closed,
            completions: TaskTracker::new(),
        };
        worker.completions.spawn_local(async move {
            while let Some((permit, outcome)) = finished.recv().await {
                if let Some(published) = outcome.published {
                    contained(name, "Owned worker publication panicked.", || {
                        publish(published)
                    });
                }
                (outcome.reply)(permit);
            }
        });
        let release_if_cancelled = defer({
            let (inbox, thread) = (worker.inbox.clone(), worker.thread.clone());
            move || {
                if custody == Custody::Detaching {
                    release(&inbox, &thread);
                }
            }
        });
        let metadata = ready.await.ok();
        release_if_cancelled.disarm();
        Ok((worker, metadata))
    }

    pub async fn reserve(
        &self,
        pool: usize,
        cancel: &CancellationToken,
    ) -> Result<Permit<R, P>, Refused> {
        if self.is_sealed() {
            return Err(Refused::Closed);
        }
        let pool = self.inbox.pools.get(pool).ok_or(Refused::Closed)?;
        let permit = tokio::select! {
            biased;
            permit = pool.clone().acquire_owned() => permit.map_err(|_| Refused::Closed)?,
            () = cancel.cancelled() => return Err(Refused::Cancelled),
        };
        if cancel.is_cancelled() {
            return Err(Refused::Cancelled);
        }
        Ok(Permit {
            inbox: self.inbox.clone(),
            permit,
            cancel: cancel.clone(),
        })
    }

    pub async fn close(&self) -> io::Result<()> {
        self.inbox.seal();
        let (thread, joining) = (self.thread.clone(), self.joining.clone());
        let joined = tokio::task::spawn_blocking(move || join(&thread, &joining));
        self.completions.close();
        self.completions.wait().await;
        let _ = joined.await;
        match &*lock(&self.closed) {
            Some(Err(error)) => Err(io::Error::new(error.kind(), error.to_string())),
            Some(Ok(())) | None => Ok(()),
        }
    }
}

impl<R, P> OwnedWorker<R, P> {
    pub fn sealed(&self) -> &CancellationToken {
        &self.inbox.sealed
    }

    pub fn is_sealed(&self) -> bool {
        self.sealed().is_cancelled()
    }

    pub fn close_blocking(&self) {
        self.inbox.seal();
        join(&self.thread, &self.joining);
    }

    pub fn detach_without_joining(mut self) {
        release(&self.inbox, &self.thread);
        self.detached = true;
    }
}

impl<R, P> Drop for OwnedWorker<R, P> {
    fn drop(&mut self) {
        if !self.detached {
            self.close_blocking();
        }
    }
}

impl<R: 'static, P: Send + 'static> Permit<R, P> {
    pub async fn call<T: Send + 'static>(
        self,
        call: impl FnOnce(&R) -> (T, Option<P>) + Send + 'static,
    ) -> Result<T, Refused> {
        self.submit(call, None::<()>)?.await
    }

    pub fn submit<T: Send + 'static>(
        self,
        call: impl FnOnce(&R) -> (T, Option<P>) + Send + 'static,
        delivery_guard: Option<impl Send + 'static>,
    ) -> Result<impl Future<Output = Result<T, Refused>>, Refused> {
        let (send, receive) = oneshot::channel();
        let job: Job<R, P> = Box::new(move |resource| {
            let (result, published) = call(resource);
            Finished {
                published,
                reply: Box::new(move |permit| {
                    let _delivery_guard = delivery_guard;
                    let _ = send.send((permit, result));
                }),
            }
        });
        {
            let pending = lock(&self.inbox.pending);
            let pending = pending.as_ref().ok_or(Refused::Closed)?;
            if self.cancel.is_cancelled() {
                return Err(Refused::Cancelled);
            }
            pending
                .try_send((self.permit, job))
                .map_err(|_| Refused::Closed)?;
        }
        Ok(async move {
            let (_permit, result) = receive.await.map_err(|_| {
                self.inbox.seal();
                Refused::Closed
            })?;
            Ok(result)
        })
    }
}

fn serve<R, P>(
    name: &'static str,
    inbox: &Inbox<R, P>,
    resource: &R,
    jobs: &mut mpsc::Receiver<Queued<Job<R, P>>>,
    settled: &mpsc::Sender<Queued<Finished<P>>>,
    available: &impl Fn(&R) -> bool,
) {
    while let Some((permit, job)) = jobs.blocking_recv() {
        let Some(outcome) = contained(name, "Owned worker job panicked; resource fenced.", || {
            job(resource)
        }) else {
            inbox.seal();
            return;
        };
        let available = contained(
            name,
            "Owned worker availability check panicked; resource fenced.",
            || available(resource),
        )
        .unwrap_or(false);
        if !available {
            inbox.seal();
        }
        if settled.try_send((permit, outcome)).is_err() || !available {
            return;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn release<R, P>(inbox: &Inbox<R, P>, thread: &Mutex<Option<thread::JoinHandle<()>>>) {
    inbox.seal();
    lock(thread).take();
}

fn join(thread: &Mutex<Option<thread::JoinHandle<()>>>, joining: &Mutex<()>) {
    let _joining = lock(joining);
    let handle = lock(thread).take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

fn contained<T>(name: &'static str, message: &str, work: impl FnOnce() -> T) -> Option<T> {
    contain_sync(name, work)
        .map_err(|report| report.log(&create_logger(name), message))
        .ok()
}

#[cfg(test)]
mod tests;
