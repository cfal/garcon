//! One blocking SQLite owner with ordered delivery back to the LocalSet.

use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use garcon_base::{
    log::create_logger,
    panic_containment::{contain_sync, defer},
    runtime_thread::SERVER_STACK_BYTES,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Clone, Copy)]
pub(crate) enum Class {
    Normal,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Reserved for internal lifecycle callers.")
    )]
    Lifecycle,
}

#[derive(Debug)]
pub(crate) enum Refused {
    Cancelled,
    Closed,
}

type Job<D, C> = Box<dyn FnOnce(&D) -> Finished<C> + Send>;
type Reply = Box<dyn FnOnce(OwnedSemaphorePermit) + Send>;
// On abandonment, release the FIFO slot before anything the job or reply owns.
type Queued<T> = (OwnedSemaphorePermit, T);
type JobSender<D, C> = mpsc::Sender<Queued<Job<D, C>>>;

struct Finished<C> {
    committed: Option<C>,
    reply: Reply,
}

struct Inbox<D, C> {
    pending: Mutex<Option<JobSender<D, C>>>,
    normal: Arc<Semaphore>,
    lifecycle: Arc<Semaphore>,
    sealed: CancellationToken,
}

impl<D, C> Inbox<D, C> {
    fn seal(&self) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.normal.close();
        self.lifecycle.close();
        self.sealed.cancel();
    }
}

pub(crate) struct Worker<D, C> {
    inbox: Arc<Inbox<D, C>>,
    thread: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    completions: TaskTracker,
}

pub(crate) struct Permit<D, C> {
    inbox: Arc<Inbox<D, C>>,
    permit: OwnedSemaphorePermit,
    cancel: CancellationToken,
}

impl<D: 'static, C: Send + 'static> Worker<D, C> {
    pub(crate) async fn open<M: Send + 'static>(
        name: &'static str,
        capacity: (usize, usize),
        open: impl FnOnce() -> Option<(D, M)> + Send + 'static,
        available: impl Fn(&D) -> bool + Send + 'static,
        mut publish: impl FnMut(C) + 'static,
    ) -> io::Result<(Self, Option<M>)> {
        let (normal, lifecycle) = capacity;
        let (pending, mut jobs) = mpsc::channel::<Queued<Job<D, C>>>(normal + lifecycle);
        let (settled, mut finished) = mpsc::channel::<Queued<Finished<C>>>(normal + lifecycle);
        let (opened, ready) = oneshot::channel();
        let inbox = Arc::new(Inbox {
            pending: Mutex::new(Some(pending)),
            normal: Arc::new(Semaphore::new(normal)),
            lifecycle: Arc::new(Semaphore::new(lifecycle)),
            sealed: CancellationToken::new(),
        });
        let thread = thread::Builder::new()
            .name(name.into())
            .stack_size(SERVER_STACK_BYTES)
            .spawn({
                let inbox = inbox.clone();
                move || {
                    let _seal = defer(|| inbox.seal());
                    let Some((db, metadata)) =
                        contained(name, "SQLite worker panicked opening storage.", open).flatten()
                    else {
                        return;
                    };
                    if opened.send(metadata).is_err() {
                        return;
                    }
                    while let Some((permit, job)) = jobs.blocking_recv() {
                        let Some(outcome) =
                            contained(name, "SQLite worker panicked; storage fenced.", || job(&db))
                        else {
                            inbox.seal();
                            break;
                        };
                        let available = available(&db);
                        if !available {
                            inbox.seal();
                        }
                        // The same permit covers the command and its completion, so delivery cannot block the worker.
                        if settled.try_send((permit, outcome)).is_err() || !available {
                            break;
                        }
                    }
                }
            })?;
        let worker = Self {
            inbox,
            thread: Arc::new(Mutex::new(Some(thread))),
            completions: TaskTracker::new(),
        };
        worker.completions.spawn_local(async move {
            while let Some((permit, outcome)) = finished.recv().await {
                if let Some(committed) = outcome.committed {
                    contained(name, "SQLite commit publication panicked.", || {
                        publish(committed)
                    });
                }
                (outcome.reply)(permit);
            }
        });
        Ok((worker, ready.await.ok()))
    }

    pub(crate) async fn reserve(
        &self,
        class: Class,
        cancel: &CancellationToken,
    ) -> Result<Permit<D, C>, Refused> {
        if self.is_sealed() {
            return Err(Refused::Closed);
        }
        let pool = match class {
            Class::Normal => &self.inbox.normal,
            Class::Lifecycle => &self.inbox.lifecycle,
        };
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

    pub(crate) async fn close(&self) {
        self.inbox.seal();
        let thread = self.thread.clone();
        let joined = tokio::task::spawn_blocking(move || join(&thread));
        self.completions.close();
        self.completions.wait().await;
        let _ = joined.await;
    }
}

impl<D, C> Worker<D, C> {
    pub(crate) fn sealed(&self) -> &CancellationToken {
        &self.inbox.sealed
    }

    pub(crate) fn is_sealed(&self) -> bool {
        self.sealed().is_cancelled()
    }

    pub(crate) fn close_blocking(&self) {
        self.inbox.seal();
        join(&self.thread);
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn normal_quota_for_test(&self) -> Arc<Semaphore> {
        self.inbox.normal.clone()
    }
}

impl<D: 'static, C: Send + 'static> Permit<D, C> {
    pub(crate) async fn call<T: Send + 'static>(
        self,
        call: impl FnOnce(&D) -> (T, Option<C>) + Send + 'static,
    ) -> Result<T, Refused> {
        self.submit(call, None::<()>)?.await
    }

    pub(crate) fn submit<T: Send + 'static>(
        self,
        call: impl FnOnce(&D) -> (T, Option<C>) + Send + 'static,
        delivery_guard: Option<impl Send + 'static>,
    ) -> Result<impl Future<Output = Result<T, Refused>>, Refused> {
        let (send, receive) = oneshot::channel();
        let job: Job<D, C> = Box::new(move |db| {
            let (result, committed) = call(db);
            Finished {
                committed,
                reply: Box::new(move |permit| {
                    let _delivery_guard = delivery_guard;
                    let _ = send.send((permit, result));
                }),
            }
        });
        {
            let pending = self
                .inbox
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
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

impl<D, C> Drop for Worker<D, C> {
    fn drop(&mut self) {
        // Fallback only for an abandoned owner, before its workspace lease can drop.
        self.close_blocking();
    }
}

fn join(thread: &Mutex<Option<thread::JoinHandle<()>>>) {
    let mut thread = thread.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(thread) = thread.take() {
        let _ = thread.join();
    }
}

fn contained<T>(name: &'static str, message: &str, work: impl FnOnce() -> T) -> Option<T> {
    contain_sync(name, work)
        .map_err(|report| report.log(&create_logger(name), message))
        .ok()
}

#[cfg(test)]
mod tests;
