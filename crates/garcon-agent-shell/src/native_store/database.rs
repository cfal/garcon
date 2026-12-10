use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use garcon_base::owned_worker::{OwnedWorker, Refused};
use garcon_interface::resources::ExecutorResult;
use rusqlite::{Connection, OpenFlags};
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};
use tokio_util::sync::CancellationToken;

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

const QUERY_CAPACITY: usize = 8;

pub(super) struct Database(Option<OwnedWorker<Connection, ()>>);

impl Database {
    pub(super) async fn open(
        path: String,
        guard: Arc<SessionGuard>,
        setup: impl FnOnce(&Connection) -> rusqlite::Result<bool> + Send + 'static,
    ) -> ExecutorResult<Self> {
        #[cfg(test)]
        let close_hook = testing::close_hook();
        let (refused, refusal) = oneshot::channel();
        let (worker, prepared) = OwnedWorker::open_detaching(
            "shell-native-sqlite",
            &[QUERY_CAPACITY],
            move || match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE) {
                Ok(db) => {
                    let setup = db.busy_timeout(Duration::ZERO).and_then(|()| setup(&db));
                    Some((db, setup))
                }
                Err(error) => {
                    let _ = refused.send(error);
                    None
                }
            },
            |_| true,
            move |db| {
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
                drop(guard);
                result.map_err(io::Error::other)
            },
            |()| {},
        )
        .await?;
        let database = Self(Some(worker));
        let failure: Box<dyn std::error::Error> = match prepared {
            Some(Ok(true)) => return Ok(database),
            Some(Ok(false)) => unavailable().into(),
            Some(Err(error)) => error.into(),
            None => match refusal.await {
                Ok(error) => error.into(),
                Err(_) => unavailable().into(),
            },
        };
        let _ = database.close().await;
        Err(failure)
    }

    pub(super) async fn query<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> ExecutorResult<T> {
        let permit = self
            .worker()?
            .reserve(0, &CancellationToken::new())
            .await
            .map_err(stopped)?;
        Ok(permit
            .call(move |db| (work(db), None))
            .await
            .map_err(stopped)??)
    }

    pub(super) async fn close(self) -> ExecutorResult<()> {
        match self.0.as_ref() {
            Some(worker) => Ok(worker.close().await?),
            None => Ok(()),
        }
    }

    fn worker(&self) -> io::Result<&OwnedWorker<Connection, ()>> {
        self.0.as_ref().ok_or_else(|| stopped(Refused::Closed))
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if let Some(worker) = self.0.take() {
            worker.detach_without_joining();
        }
    }
}

fn stopped(_: Refused) -> io::Error {
    io::Error::other("Shell native log worker stopped")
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
