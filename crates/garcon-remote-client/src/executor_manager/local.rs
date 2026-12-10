//! Owns the Local executor slot: a controller-managed worker on a loopback
//! link (ADR-037), whose availability and installed runtime information the
//! slot publishes.

use std::{
    cell::{OnceCell, RefCell},
    rc::{Rc, Weak},
};

use garcon_base::{operation_result::ExecutionOperationResult, subscription::Subscription};
use garcon_contract::executors::{ExecutorError, LOCAL_EXECUTOR_ID};
use garcon_interface::execution_runtime::{
    ExecutionRuntimeApi, ExecutorAvailability, ExecutorInfo,
};
use garcon_link::{rpc::ExecutorRpc, rpc_protocol::method, websocket_link::WebSocketLink};

use crate::executor_manager_ports::{CreateRemoteExecutor, ManagedRemoteExecutor};

use super::{
    ExecutorManager, ExecutorManagerOptions, Integrations, describe_runtime,
    remote::{
        cli_access_denied, credential_denied, record_error, resolve_credential_call, shared_domain,
    },
};

enum LocalRuntime {
    Managed {
        executor: Rc<dyn ManagedRemoteExecutor>,
        link: Rc<WebSocketLink>,
    },
    #[cfg(any(test, feature = "test-support"))]
    TestDouble(Rc<dyn ExecutionRuntimeApi>),
}

#[derive(Default)]
pub(super) struct LocalSlot {
    runtime: RefCell<Option<LocalRuntime>>,
    pub(super) info: RefCell<Option<ExecutorInfo>>,
    pub(super) integrations: RefCell<Option<Integrations>>,
    pub(super) error: RefCell<Option<ExecutorError>>,
    preparation: RefCell<Option<Rc<()>>>,
    // Controller configuration fixes Local's project base for the manager's
    // lifetime, so the first installed value can be lent out without a borrow.
    pub(super) project_base_path: OnceCell<String>,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl LocalSlot {
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn test_double(
        runtime: Rc<dyn ExecutionRuntimeApi>,
        described: Option<(ExecutorInfo, Integrations)>,
    ) -> Self {
        let slot = Self {
            runtime: RefCell::new(Some(LocalRuntime::TestDouble(runtime))),
            ..Self::default()
        };
        if let Some((info, integrations)) = described {
            slot.install(info, integrations);
        }
        slot
    }

    pub(super) fn runtime(&self) -> Option<Rc<dyn ExecutionRuntimeApi>> {
        self.runtime.borrow().as_ref().map(|runtime| match runtime {
            LocalRuntime::Managed { executor, .. } => {
                executor.clone() as Rc<dyn ExecutionRuntimeApi>
            }
            #[cfg(any(test, feature = "test-support"))]
            LocalRuntime::TestDouble(runtime) => runtime.clone(),
        })
    }

    pub(super) fn link(&self) -> Option<Rc<WebSocketLink>> {
        match self.runtime.borrow().as_ref() {
            Some(LocalRuntime::Managed { link, .. }) => Some(link.clone()),
            #[cfg(any(test, feature = "test-support"))]
            Some(LocalRuntime::TestDouble(_)) => None,
            None => None,
        }
    }

    pub(super) fn availability(&self) -> Option<ExecutorAvailability> {
        self.runtime().map(|runtime| runtime.availability())
    }

    pub(super) fn is_ready(&self) -> bool {
        self.preparation.borrow().is_none()
            && self.integrations.borrow().is_some()
            && self.availability() == Some(ExecutorAvailability::Ready)
    }

    pub(super) fn holds_calls(&self) -> bool {
        self.integrations.borrow().is_some()
            && matches!(
                self.availability(),
                Some(ExecutorAvailability::Ready | ExecutorAvailability::Reconnecting)
            )
    }

    fn install(&self, info: ExecutorInfo, integrations: Integrations) {
        self.project_base_path
            .get_or_init(|| info.project_base_path.clone());
        self.info.replace(Some(info));
        self.integrations.replace(Some(integrations));
        self.error.take();
        self.preparation.take();
    }

    pub(super) fn clear_subscriptions(&self) {
        self.subscriptions.take();
    }
}

impl ExecutorManager {
    /// Starts with Local backed by a controller-managed worker that connects
    /// to `link`. The worker process supervisor reports exits through
    /// [`ExecutorManager::local_worker_exited`].
    pub async fn start_with_managed_local(
        options: ExecutorManagerOptions,
        link: Rc<WebSocketLink>,
    ) -> ExecutionOperationResult<Rc<Self>> {
        let manager = Self::initialize(options, LocalSlot::default());
        if let Err(error) = manager.install_managed_local(link) {
            manager.dispose().await?;
            return Err(error);
        }
        manager.apply_initial_config().await
    }

    /// Records why the managed Local worker exited and settles its session
    /// without waiting for a reconnect that cannot happen.
    pub fn local_worker_exited(&self, reason: &str) {
        self.local_worker_exited_for_instance(None, reason);
    }

    /// Settles the managed Local worker only while `expected_instance_id`, when
    /// given, is still the installed instance. A late or repeated report for a
    /// replaced process leaves the replacement and Local's last error untouched.
    pub fn local_worker_exited_for_instance(
        &self,
        expected_instance_id: Option<&str>,
        reason: &str,
    ) {
        let executor = match self.local.runtime.borrow().as_ref() {
            Some(LocalRuntime::Managed { executor, .. }) => executor.clone(),
            #[cfg(any(test, feature = "test-support"))]
            Some(LocalRuntime::TestDouble(_)) => return,
            None => return,
        };
        // The reason is in place before settling so the offline transition publishes it.
        let previous = self.local.error.borrow().clone();
        let recorded = record_error(&self.local.error, reason);
        let offline = executor.availability() == ExecutorAvailability::Offline;
        if !executor.worker_process_exited(expected_instance_id) {
            self.local.error.replace(previous);
        } else if recorded && offline {
            // An offline client publishes no transition, so the reason needs its own notice.
            self.changed();
        }
    }

    fn install_managed_local(
        self: &Rc<Self>,
        link: Rc<WebSocketLink>,
    ) -> ExecutionOperationResult<()> {
        let owner = Rc::downgrade(self);
        let executor = self.remote_factory.create(CreateRemoteExecutor {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            link: link.clone(),
            bind_reverse_requests: {
                let owner = owner.clone();
                Rc::new(move |rpc| bind_local_reverse_requests(&rpc, &owner))
            },
            report_setup_error: Rc::new(move |message| {
                if let Some(manager) = owner.upgrade().filter(|manager| !manager.disposed.get())
                    && record_error(&manager.local.error, message)
                {
                    manager.changed();
                }
            }),
            previous_inventory: None,
            logger: self.logger.clone(),
        })?;
        self.local
            .runtime
            .replace(Some(LocalRuntime::Managed { executor, link }));
        self.observe_local();
        Ok(())
    }

    pub(super) fn observe_local(self: &Rc<Self>) {
        let Some(runtime) = self.local.runtime() else {
            return;
        };
        let owner = Rc::downgrade(self);
        let unsubscribe = runtime.on_availability_changed(Rc::new(move |availability| {
            let Some(manager) = owner.upgrade().filter(|manager| !manager.disposed.get()) else {
                return;
            };
            if availability == ExecutorAvailability::Ready {
                let preparation = Rc::new(());
                manager.local.preparation.replace(Some(preparation.clone()));
                tokio::task::spawn_local(async move {
                    manager.prepare_local(preparation).await;
                });
            } else {
                manager.local.preparation.take();
                manager.publish_availability(LOCAL_EXECUTOR_ID, availability);
                manager.changed();
            }
        }));
        self.local
            .subscriptions
            .borrow_mut()
            .push(Subscription::new(unsubscribe));
    }

    async fn prepare_local(&self, preparation: Rc<()>) {
        let Some(runtime) = self.local.runtime() else {
            return;
        };
        let installed = self.local.integrations.borrow().clone();
        let result = describe_runtime(runtime.as_ref(), installed).await;
        if self.disposed.get()
            || !self
                .local
                .preparation
                .borrow()
                .as_ref()
                .is_some_and(|current| Rc::ptr_eq(current, &preparation))
        {
            return;
        }
        match result {
            Ok((info, integrations)) if runtime.availability() == ExecutorAvailability::Ready => {
                self.local.install(info, integrations);
                self.publish_availability(LOCAL_EXECUTOR_ID, ExecutorAvailability::Ready);
                self.changed();
            }
            Ok(_) => {}
            Err(_) => {
                if record_error(
                    &self.local.error,
                    "Executor inventory could not be initialized",
                ) {
                    self.changed();
                }
                if let Some(transport) = self.local.link().and_then(|link| link.current()) {
                    transport.close(Some(Rc::new(std::io::Error::other(
                        "Executor inventory initialization failed",
                    ))));
                }
            }
        }
    }
}

fn bind_local_reverse_requests(rpc: &Rc<ExecutorRpc>, owner: &Weak<ExecutorManager>) {
    let rpc_weak = Rc::downgrade(rpc);
    let owner = owner.clone();
    rpc.handle(Rc::new(
        move |call, signal, _guard_reply, _observe_undelivered| {
            let rpc = rpc_weak.upgrade();
            let owner = owner.clone();
            Box::pin(async move {
                // The managed worker runs without a CLI gateway: Local children reach
                // the controller's CLI listener directly with Local authority.
                if matches!(
                    call.method.as_str(),
                    method::CONTROLLER_CLI_DESCRIBE | method::CONTROLLER_CLI_REQUEST
                ) {
                    return Err(shared_domain(cli_access_denied()));
                }
                let manager = owner
                    .upgrade()
                    .filter(|manager| !manager.disposed.get())
                    .ok_or_else(credential_denied)?;
                let primary = manager.local.link().and_then(|link| link.current());
                if call.method != method::CREDENTIALS_RESOLVE
                    || !rpc.is_some_and(|rpc| {
                        primary.is_some_and(|primary| Rc::ptr_eq(&primary, &rpc.transport))
                    })
                {
                    return Err(credential_denied());
                }
                let integrations = manager.local.integrations.borrow().clone();
                resolve_credential_call(&manager, LOCAL_EXECUTOR_ID, integrations, &call, signal)
                    .await
            })
        },
    ));
}
