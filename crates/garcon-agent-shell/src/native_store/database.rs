use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use garcon_interface::resources::ExecutorResult;
use rusqlite::{Connection, OpenFlags};
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};

use super::unavailable;

#[derive(Default)]
pub(super) struct Session {
    lock: Arc<Mutex<()>>,
    close_failed: AtomicBool,
}

impl Session {
    pub(super) fn close_failed(&self) -> bool {
        self.close_failed.load(Ordering::Acquire)
    }

    pub(super) async fn acquire(self: Arc<Self>) -> ExecutorResult<Arc<SessionGuard>> {
        let guard = self.lock.clone().lock_owned().await;
        if self.close_failed() {
            return Err(unavailable().into());
        }
        Ok(Arc::new(SessionGuard {
            session: self,
            lock: Some(guard),
        }))
    }
}

pub(super) struct SessionGuard {
    session: Arc<Session>,
    lock: Option<OwnedMutexGuard<()>>,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // The session stays visible to the store until the lock is released.
        drop(self.lock.take());
    }
}

impl SessionGuard {
    pub(super) fn require_released(&self) -> ExecutorResult<()> {
        if self.session.close_failed() {
            return Err(unavailable().into());
        }
        Ok(())
    }
}

type Job = Box<dyn FnOnce(&Connection) + Send>;

/// A single worker owns SQLite from open through physical close. Dropping the
/// sender stops it after any admitted request; the session guard outlives close.
pub(super) struct Database {
    jobs: mpsc::Sender<Job>,
    closed: oneshot::Receiver<rusqlite::Result<()>>,
}

impl Database {
    pub(super) async fn open(
        path: String,
        guard: Arc<SessionGuard>,
        setup: impl FnOnce(&Connection) -> rusqlite::Result<bool> + Send + 'static,
    ) -> ExecutorResult<Self> {
        #[cfg(test)]
        let close_hook = testing::close_hook();
        let (jobs, receive) = mpsc::channel::<Job>();
        let (ready, opening) = oneshot::channel();
        let (closed, closing) = oneshot::channel();
        thread::Builder::new()
            .name("shell-native-sqlite".to_owned())
            .spawn(move || {
                let db = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                {
                    Ok(db) => db,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let close_connection = |db| {
                    #[cfg(test)]
                    if let Some(hook) = &close_hook {
                        hook(testing::CloseBoundary::Before);
                    }
                    let result = close(db, &guard);
                    #[cfg(test)]
                    if result.is_ok()
                        && let Some(hook) = &close_hook
                    {
                        hook(testing::CloseBoundary::After);
                    }
                    result
                };
                let setup = db.busy_timeout(Duration::ZERO).and_then(|()| setup(&db));
                if matches!(setup, Ok(true)) {
                    if ready.send(setup).is_ok() {
                        for job in receive {
                            job(&db);
                        }
                    }
                    let result = close_connection(db);
                    drop(guard);
                    let _ = closed.send(result);
                } else {
                    let _ = close_connection(db);
                    drop(guard);
                    let _ = ready.send(setup);
                }
            })?;
        if !opening.await?? {
            return Err(unavailable().into());
        }
        Ok(Self {
            jobs,
            closed: closing,
        })
    }

    pub(super) async fn query<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> ExecutorResult<T> {
        let (send, receive) = oneshot::channel();
        self.submit(Box::new(move |db| {
            let _ = send.send(work(db));
        }))?;
        Ok(receive.await??)
    }

    fn submit(&self, job: Job) -> io::Result<()> {
        self.jobs
            .send(job)
            .map_err(|_| io::Error::other("Shell native log worker stopped"))
    }

    pub(super) async fn close(self) -> ExecutorResult<()> {
        let Self { jobs, closed } = self;
        drop(jobs);
        Ok(closed.await??)
    }

    #[cfg(test)]
    pub(super) fn query_for_test<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> rusqlite::Result<T> {
        let (send, receive) = mpsc::sync_channel(1);
        self.submit(Box::new(move |db| {
            let _ = send.send(work(db));
        }))
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        receive
            .recv()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
    }
}

fn close(db: Connection, guard: &SessionGuard) -> rusqlite::Result<()> {
    db.close().map_err(|(_db, error)| {
        guard.session.close_failed.store(true, Ordering::Release);
        error
    })
}

#[cfg(test)]
pub(super) mod testing {
    use std::{cell::RefCell, sync::Arc};

    #[derive(Clone, Copy)]
    pub(in crate::native_store) enum CloseBoundary {
        Before,
        After,
    }

    type Hook = Arc<dyn Fn(CloseBoundary) + Send + Sync>;

    thread_local! {
        static CLOSE_HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(in crate::native_store) fn observe_close(hook: Hook) -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                CLOSE_HOOK.with_borrow_mut(|hook| *hook = None);
            }
        }
        CLOSE_HOOK.with_borrow_mut(|slot| *slot = Some(hook));
        Reset
    }

    pub(super) fn close_hook() -> Option<Hook> {
        CLOSE_HOOK.with_borrow(Clone::clone)
    }
}
