use std::{
    cell::{OnceCell, RefCell},
    rc::{Rc, Weak},
};

use garcon_base::subscription::Subscription;
use garcon_contract::executors::{ExecutorError, LOCAL_EXECUTOR_ID};
use garcon_interface::execution_runtime::{
    ExecutionRuntimeApi, ExecutorAvailability, ExecutorInfo,
};
use garcon_link::{rpc::ExecutorRpc, rpc_protocol::RpcMethod, websocket_link::WebSocketLink};

use crate::executor_manager_ports::{CreateRemoteExecutor, ManagedRemoteExecutor};

use super::{
    ExecutorManager, ExecutorManagerOptions, Integrations, describe_runtime,
    remote::{
        ReverseSession, cli_access_denied, credential_denied, record_error, resolve_provider_call,
        shared_domain,
    },
};
use crate::operation_result::ExecutionOperationResult;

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
    pub(super) project_base_path: OnceCell<String>,
    pub(super) state: RefCell<LocalSlotState>,
}

#[derive(Default)]
pub(super) struct LocalSlotState {
    runtime: Option<LocalRuntime>,
    pub(super) info: Option<ExecutorInfo>,
    pub(super) integrations: Option<Integrations>,
    pub(super) error: Option<ExecutorError>,
    preparation: Option<Rc<()>>,
    subscriptions: Vec<Subscription>,
}

impl LocalSlot {
    fn record_error(&self, message: &str) -> bool {
        record_error(&mut self.state.borrow_mut().error, message)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn test_double(
        runtime: Rc<dyn ExecutionRuntimeApi>,
        described: Option<(ExecutorInfo, Integrations)>,
    ) -> Self {
        let slot = Self {
            state: RefCell::new(LocalSlotState {
                runtime: Some(LocalRuntime::TestDouble(runtime)),
                ..Default::default()
            }),
            ..Self::default()
        };
        if let Some((info, integrations)) = described {
            slot.install(info, integrations);
        }
        slot
    }

    pub(super) fn runtime(&self) -> Option<Rc<dyn ExecutionRuntimeApi>> {
        self.state
            .borrow()
            .runtime
            .as_ref()
            .map(|runtime| match runtime {
                LocalRuntime::Managed { executor, .. } => {
                    executor.clone() as Rc<dyn ExecutionRuntimeApi>
                }
                #[cfg(any(test, feature = "test-support"))]
                LocalRuntime::TestDouble(runtime) => runtime.clone(),
            })
    }

    pub(super) fn link(&self) -> Option<Rc<WebSocketLink>> {
        match self.state.borrow().runtime.as_ref() {
            Some(LocalRuntime::Managed { link, .. }) => Some(link.clone()),
            #[cfg(any(test, feature = "test-support"))]
            Some(LocalRuntime::TestDouble(_)) => None,
            None => None,
        }
    }

    pub(super) fn managed_executor(&self) -> Option<Rc<dyn ManagedRemoteExecutor>> {
        match self.state.borrow().runtime.as_ref() {
            Some(LocalRuntime::Managed { executor, .. }) => Some(executor.clone()),
            _ => None,
        }
    }

    pub(super) fn availability(&self) -> Option<ExecutorAvailability> {
        self.runtime().map(|runtime| runtime.availability())
    }

    pub(super) fn is_ready(&self) -> bool {
        let published = {
            let state = self.state.borrow();
            state.preparation.is_none() && state.integrations.is_some()
        };
        published && self.availability() == Some(ExecutorAvailability::Ready)
    }

    pub(super) fn holds_calls(&self) -> bool {
        let installed = self.state.borrow().integrations.is_some();
        installed
            && matches!(
                self.availability(),
                Some(ExecutorAvailability::Ready | ExecutorAvailability::Reconnecting)
            )
    }

    fn install(&self, info: ExecutorInfo, integrations: Integrations) {
        self.project_base_path
            .get_or_init(|| info.project_base_path.clone());
        let previous = {
            let mut state = self.state.borrow_mut();
            state.info = Some(info);
            state.error = None;
            state.preparation = None;
            state.integrations.replace(integrations)
        };
        drop(previous);
    }

    pub(super) fn clear_subscriptions(&self) {
        let subscriptions = std::mem::take(&mut self.state.borrow_mut().subscriptions);
        drop(subscriptions);
    }
}

impl ExecutorManager {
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

    pub fn local_worker_exited(&self, reason: &str) {
        self.local_worker_exited_for_instance(None, reason);
    }

    pub fn local_worker_exited_for_instance(
        &self,
        expected_instance_id: Option<&str>,
        reason: &str,
    ) {
        let executor = match self.local.state.borrow().runtime.as_ref() {
            Some(LocalRuntime::Managed { executor, .. }) => executor.clone(),
            #[cfg(any(test, feature = "test-support"))]
            Some(LocalRuntime::TestDouble(_)) => return,
            None => return,
        };
        let previous = self.local.state.borrow().error.clone();
        let recorded = self.local.record_error(reason);
        let offline = executor.availability() == ExecutorAvailability::Offline;
        if !executor.worker_process_exited(expected_instance_id) {
            self.local.state.borrow_mut().error = previous;
        } else if recorded && offline {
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
                    && manager.local.record_error(message)
                {
                    manager.changed();
                }
            }),
            previous_inventory: None,
            logger: self.logger.clone(),
        })?;
        let owner = Rc::downgrade(self);
        let bulk = executor.on_bulk_changed(Rc::new(move |_| {
            if let Some(manager) = owner.upgrade().filter(|manager| !manager.disposed.get()) {
                manager.changed();
            }
        }));
        let scripts = self.observe_script_failures(LOCAL_EXECUTOR_ID, &executor);
        {
            let mut state = self.local.state.borrow_mut();
            state.subscriptions.extend([bulk, scripts]);
            state.runtime = Some(LocalRuntime::Managed { executor, link });
        }
        self.observe_local();
        Ok(())
    }

    pub(super) fn observe_local(self: &Rc<Self>) {
        let Some(runtime) = self.local.runtime() else {
            return;
        };
        let owner = Rc::downgrade(self);
        let subscription = runtime.on_availability_changed(Rc::new(move |availability| {
            let Some(manager) = owner.upgrade().filter(|manager| !manager.disposed.get()) else {
                return;
            };
            if availability == ExecutorAvailability::Ready {
                let preparation = Rc::new(());
                manager.local.state.borrow_mut().preparation = Some(preparation.clone());
                tokio::task::spawn_local(async move {
                    manager.prepare_local(preparation).await;
                });
            } else {
                manager.local.state.borrow_mut().preparation = None;
                manager.publish_availability(LOCAL_EXECUTOR_ID, availability);
                manager.changed();
            }
        }));
        self.local
            .state
            .borrow_mut()
            .subscriptions
            .push(subscription);
    }

    async fn prepare_local(&self, preparation: Rc<()>) {
        let Some(runtime) = self.local.runtime() else {
            return;
        };
        let installed = self.local.state.borrow().integrations.clone();
        let current = || {
            !self.disposed.get()
                && self
                    .local
                    .state
                    .borrow()
                    .preparation
                    .as_ref()
                    .is_some_and(|pending| Rc::ptr_eq(pending, &preparation))
        };
        let result = describe_runtime(runtime.as_ref(), installed).await;
        let availability = runtime.availability();
        let transport = self.local.link().and_then(|link| link.current());
        if !current() {
            return;
        }
        match result {
            Ok((info, integrations)) if availability == ExecutorAvailability::Ready => {
                self.local.install(info, integrations);
                self.publish_availability(LOCAL_EXECUTOR_ID, ExecutorAvailability::Ready);
                self.changed();
            }
            Ok(_) => {}
            Err(_) => {
                if self
                    .local
                    .record_error("Executor inventory could not be initialized")
                {
                    self.changed();
                }
                if let Some(transport) = transport
                    && current()
                {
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
        move |call, signal, guard_reply, _observe_undelivered| {
            let rpc = rpc_weak.upgrade();
            let owner = owner.clone();
            Box::pin(async move {
                if matches!(
                    call.method,
                    RpcMethod::ControllerCliDescribe | RpcMethod::ControllerCliRequest
                ) {
                    return Err(shared_domain(cli_access_denied()));
                }
                let manager = owner
                    .upgrade()
                    .filter(|manager| !manager.disposed.get())
                    .ok_or_else(credential_denied)?;
                let transport = rpc
                    .map(|rpc| rpc.transport.clone())
                    .ok_or_else(credential_denied)?;
                let session = ReverseSession::new(transport, {
                    let owner = owner.clone();
                    move || {
                        owner
                            .upgrade()
                            .filter(|manager| !manager.disposed.get())
                            .and_then(|manager| manager.local.link())
                    }
                });
                if !(session.current)() {
                    return Err(credential_denied());
                }
                let integrations = manager.local.state.borrow().integrations.clone();
                resolve_provider_call(
                    &manager,
                    LOCAL_EXECUTOR_ID,
                    integrations,
                    &call,
                    signal,
                    session,
                    &guard_reply,
                )
                .await
            })
        },
    ));
}
