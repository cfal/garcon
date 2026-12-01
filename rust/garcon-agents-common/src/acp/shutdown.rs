use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::Future,
    rc::Rc,
};

use garcon_interface::resources::ExecutorResult;
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use crate::lifecycle::{
    process_control::TerminationSignal,
    process_exit_fence::{ProcessExitFence, TerminatingProcess},
};

/// Fences process launches and joins pending native work for one integration.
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
    process: Rc<dyn TerminatingProcess>,
    exits: Rc<ProcessExitFence>,
    retiring: Cell<bool>,
}

impl AcpChild {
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
        // The caller can disappear while its filesystem or pipe write is in progress.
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
            key: id.to_string(),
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

    pub(crate) async fn drain(&self) {
        self.0.exits.drain().await;
        self.0.pending.wait().await;
        // A pipe failure can send KILL before shutdown. A failed exit observation
        // must keep that child fenced, just like a failed graceful retirement.
        if !self.0.live.borrow().is_empty() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{pin::pin, rc::Rc};

    use futures::future::LocalBoxFuture;
    use serde_json::json;
    use tokio::{sync::oneshot, task::LocalSet};

    use super::*;
    use crate::acp::{
        testing::FakeAcpProcess,
        transport::{AcpSpawnSpec, AcpTransport, AcpTransportOptions, StdinReport},
    };

    #[tokio::test]
    async fn shutdown_keeps_a_force_killed_child_with_an_unconfirmed_exit_fenced() {
        struct LostExit;

        impl TerminatingProcess for LostExit {
            fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
                Box::pin(std::future::ready(Err(())))
            }

            fn kill(&self, _: TerminationSignal) -> std::io::Result<()> {
                Ok(())
            }
        }

        LocalSet::new()
            .run_until(async {
                let scope = AcpShutdown::default();
                let child = scope.register(Rc::new(LostExit));
                child.terminate(TerminationSignal::Sigkill);
                scope.seal();
                scope.terminate_children();
                scope.0.pending.wait().await;

                let mut drain = pin!(scope.drain());
                assert!(futures::poll!(&mut drain).is_pending());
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
                shutdown.await;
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
                transport.connect(&AcpSpawnSpec::default()).unwrap();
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
                scope.0.exits.drain().await;
                while !scope.0.live.borrow().is_empty() {
                    tokio::task::yield_now().await;
                }
                let mut shutdown = pin!(scope.drain());
                assert!(
                    futures::poll!(&mut shutdown).is_pending(),
                    "child exit must not discard an admitted write"
                );
                release.send(()).expect("shutdown must not abort the write");
                shutdown.await;
            })
            .await;
    }
}
