use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
    future::Future,
    rc::Rc,
    time::Duration,
};

use garcon_interface::resources::ExecutorResult;
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use garcon_agents_common::lifecycle::{
    process_control::TerminationSignal,
    process_exit_fence::{
        DEFAULT_TIMINGS, ProcessExitFence, TerminatingProcess, UnconfirmedProcessExit,
    },
};

const EXIT_CONFIRM_LIMIT: Duration =
    Duration::from_millis(DEFAULT_TIMINGS.term_ms + DEFAULT_TIMINGS.kill_ms + 1_000);

pub(crate) async fn confirm_exit<T, E>(
    key: String,
    exited: impl Future<Output = Result<T, E>>,
) -> Result<(), UnconfirmedProcessExit> {
    match tokio::time::timeout(EXIT_CONFIRM_LIMIT, exited).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(UnconfirmedProcessExit::new(vec![key])),
    }
}

#[derive(Clone, Default)]
pub struct AcpShutdown(Rc<Shutdown>);

#[derive(Default)]
struct Shutdown {
    signal: RefCell<CancellationToken>,
    pending: TaskTracker,
    exits: Rc<ProcessExitFence>,
    live: RefCell<BTreeMap<u64, Rc<AcpChild>>>,
    next_child: Cell<u64>,
}

pub(crate) struct AcpChild {
    key: String,
    session_id: OnceCell<String>,
    process: Rc<dyn TerminatingProcess>,
    exits: Rc<ProcessExitFence>,
    retiring: Cell<bool>,
}

impl AcpChild {
    pub(crate) fn bind_session(&self, id: &str) {
        self.session_id.get_or_init(|| id.to_owned());
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn terminate(&self, signal: TerminationSignal) {
        if signal == TerminationSignal::Sigkill {
            let _ = self.process.kill(signal);
            self.retiring.set(true);
            return;
        }
        if !self.retiring.replace(true) {
            drop(self.exits.terminate(&self.key, self.process.clone(), || {}));
        }
    }
}

impl AcpShutdown {
    pub fn signal(&self) -> CancellationToken {
        self.0.signal.borrow().clone()
    }

    pub fn assert_open(&self) -> ExecutorResult<()> {
        if self.0.signal.borrow().is_cancelled() {
            return Err("ACP integration is shutting down.".into());
        }
        Ok(())
    }

    pub fn admit(&self) -> ExecutorResult<TaskTrackerToken> {
        self.assert_open()?;
        Ok(self.0.pending.token())
    }

    pub async fn run_owned<T: 'static>(
        owner: Option<&Self>,
        operation: impl Future<Output = ExecutorResult<T>> + 'static,
    ) -> ExecutorResult<T> {
        let Some(owner) = owner else {
            return operation.await;
        };
        let admitted = owner.admit()?;
        let lifetime = owner.signal();
        tokio::task::spawn_local(async move {
            let _admitted = admitted;
            if lifetime.is_cancelled() {
                return Err("ACP integration is shutting down.".into());
            }
            operation.await
        })
        .await?
    }

    pub(crate) fn register(&self, process: Rc<dyn TerminatingProcess>) -> Rc<AcpChild> {
        let id = self.0.next_child.get();
        self.0.next_child.set(id + 1);
        let child = Rc::new(AcpChild {
            key: format!("ACP child {id}"),
            session_id: OnceCell::new(),
            process: process.clone(),
            exits: self.0.exits.clone(),
            retiring: Cell::new(false),
        });
        self.0.live.borrow_mut().insert(id, child.clone());
        let owner = Rc::downgrade(&self.0);
        let exited = process.exited();
        self.0.pending.spawn_local(async move {
            if exited.await.is_ok()
                && let Some(owner) = owner.upgrade()
            {
                owner.live.borrow_mut().remove(&id);
            }
        });
        child
    }

    pub(crate) async fn wait_for_retiring_session(
        &self,
        id: &str,
    ) -> Result<(), UnconfirmedProcessExit> {
        let retiring: Vec<_> = self
            .0
            .live
            .borrow()
            .values()
            .filter(|child| {
                child.retiring.get() && child.session_id.get().is_some_and(|session| session == id)
            })
            .map(|child| confirm_exit(child.key.clone(), child.process.exited()))
            .collect();
        futures::future::try_join_all(retiring).await?;
        Ok(())
    }

    pub(crate) fn seal(&self) {
        self.0.signal.borrow().cancel();
        self.0.pending.close();
    }

    pub(crate) fn restart(&self) {
        if self.0.pending.is_closed()
            && self.0.pending.is_empty()
            && self.0.live.borrow().is_empty()
        {
            self.0.signal.replace(CancellationToken::new());
            self.0.pending.reopen();
        }
    }

    pub(crate) fn terminate_children(&self) {
        let live = self.0.live.borrow().values().cloned().collect::<Vec<_>>();
        for child in live {
            child.terminate(TerminationSignal::Sigterm);
        }
    }

    pub fn stop(&self) -> impl Future<Output = Result<(), UnconfirmedProcessExit>> + use<> {
        self.seal();
        self.terminate_children();
        let shutdown = self.clone();
        async move { shutdown.drain().await }
    }

    pub(crate) async fn drain(&self) -> Result<(), UnconfirmedProcessExit> {
        let (retirements, ()) = tokio::join!(self.0.exits.drain(), self.0.pending.wait());
        let mut children: Vec<_> = self
            .0
            .live
            .borrow()
            .values()
            .map(|child| child.key.clone())
            .collect();
        if let Err(error) = retirements {
            children.extend_from_slice(error.keys());
        }
        if children.is_empty() {
            Ok(())
        } else {
            Err(UnconfirmedProcessExit::new(children))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{pin::pin, rc::Rc, time::Duration};

    use futures::future::LocalBoxFuture;
    use serde_json::json;
    use tokio::{sync::oneshot, task::LocalSet};

    use super::*;
    use crate::{
        testing::{Deferred, FakeAcpProcess},
        transport::{AcpSpawnSpec, AcpTransport, AcpTransportOptions, StdinReport},
    };

    #[tokio::test(start_paused = true)]
    async fn shutdown_reports_every_failed_exit_after_other_children_and_work_drain() {
        #[derive(Default)]
        struct Child {
            exit: Deferred<Result<(), ()>>,
            signals: RefCell<Vec<TerminationSignal>>,
        }

        impl TerminatingProcess for Child {
            fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
                let exit = self.exit.shared();
                Box::pin(async move { exit.await.unwrap() })
            }

            fn kill(&self, signal: TerminationSignal) -> std::io::Result<()> {
                self.signals.borrow_mut().push(signal);
                Ok(())
            }
        }

        LocalSet::new()
            .run_until(async {
                let scope = AcpShutdown::default();
                let graceful = Rc::new(Child::default());
                let forced = Rc::new(Child::default());
                let observable = Rc::new(Child::default());
                scope.register(graceful.clone());
                scope
                    .register(forced.clone())
                    .terminate(TerminationSignal::Sigkill);
                scope.register(observable.clone());
                let work = scope.admit().unwrap();
                scope.seal();
                scope.terminate_children();
                let mut drain = pin!(scope.drain());
                assert_eq!(*graceful.signals.borrow(), [TerminationSignal::Sigterm]);
                assert_eq!(*forced.signals.borrow(), [TerminationSignal::Sigkill]);
                assert_eq!(*observable.signals.borrow(), [TerminationSignal::Sigterm]);

                graceful.exit.resolve(Err(()));
                forced.exit.resolve(Err(()));
                tokio::task::yield_now().await;
                assert!(futures::poll!(&mut drain).is_pending());
                observable.exit.resolve(Ok(()));
                tokio::task::yield_now().await;
                assert!(futures::poll!(&mut drain).is_pending());
                drop(work);

                let error = tokio::time::timeout(Duration::from_secs(20), drain)
                    .await
                    .expect("lost exit observations must not deadlock the drain")
                    .unwrap_err();
                assert_eq!(error.keys(), ["ACP child 0", "ACP child 1"]);
                scope.restart();
                assert!(scope.admit().is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_joins_an_owned_file_write_after_the_caller_leaves() {
        LocalSet::new()
            .run_until(async {
                let scope = AcpShutdown::default();
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("owned-write");
                let (started, admitted) = oneshot::channel();
                let (release, held) = oneshot::channel();
                let mut caller = Box::pin(AcpShutdown::run_owned(Some(&scope), {
                    let path = path.clone();
                    async move {
                        started.send(()).unwrap();
                        held.await.unwrap();
                        std::fs::write(path, b"settled")?;
                        Ok(())
                    }
                }));
                assert!(futures::poll!(&mut caller).is_pending());
                admitted.await.unwrap();
                drop(caller);

                scope.seal();
                let mut shutdown = pin!(scope.drain());
                assert!(futures::poll!(&mut shutdown).is_pending());
                assert!(!path.exists());
                release.send(()).unwrap();
                shutdown.await.unwrap();
                assert_eq!(std::fs::read(path).unwrap(), b"settled");
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_joins_an_admitted_session_write_after_child_exit() {
        LocalSet::new()
            .run_until(async {
                let scope = AcpShutdown::default();
                let (process, control) = FakeAcpProcess::create();
                let process = RefCell::new(Some(process));
                let transport = AcpTransport::new(AcpTransportOptions {
                    spawn: Some(Rc::new(move |_| Ok(process.take().unwrap()))),
                    ..Default::default()
                })
                .with_shutdown(scope.clone());
                transport.connect(&AcpSpawnSpec::default()).await.unwrap();
                let (release, held) = oneshot::channel();
                control.report_next_write(StdinReport::Pending(Box::pin(async {
                    held.await.unwrap();
                    Ok(Some(0))
                })));
                let _request =
                    transport.request("session/new", Some(json!({})), Default::default());
                assert!(control.written()[0].contains("session/new"));

                scope.seal();
                transport.close();
                scope.terminate_children();
                scope.0.exits.drain().await.unwrap();
                while !scope.0.live.borrow().is_empty() {
                    tokio::task::yield_now().await;
                }
                let mut shutdown = pin!(scope.drain());
                assert!(
                    futures::poll!(&mut shutdown).is_pending(),
                    "child exit must not discard an admitted write"
                );
                release.send(()).expect("shutdown must not abort the write");
                shutdown.await.unwrap();
            })
            .await;
    }
}
