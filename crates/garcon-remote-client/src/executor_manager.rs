mod credentials;
mod local;
mod remote;
mod snapshot_wire;

pub use credentials::{
    ApiProviderCredentialAuthority, DeniedExecutorCredentials, DiscoveryGrant,
    ExecutorCredentialAuthority,
};
pub use snapshot_wire::ExecutorSnapshotWire;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    future::Future,
    rc::Rc,
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared, join_all, try_join_all},
};
use garcon_base::{
    listener_set::ListenerSet,
    log::Logger,
    panic_containment::{contain_future, contain_sync, defer, test_fault},
    reference_retention::RetainReferences,
    subscription::Subscription,
};
use garcon_contract::{
    api_providers::ApiProtocol,
    error_codes::ErrorCode,
    executors::{
        AgentExecutionTarget, ExecutorBulkAvailability, ExecutorBulkStatus, ExecutorDirection,
        ExecutorError, ExecutorKind, ExecutorServices, ExecutorSnapshot,
        ExecutorSnapshotAvailability, LOCAL_EXECUTOR_ID, LOCAL_EXECUTOR_LABEL,
        effective_executor_id,
    },
    project_resolution::ProjectResolution,
    script::{ScriptStepReply, ScriptStepRequest},
    script_permissions::{ExecutorScriptPolicySnapshot, SetExecutorScriptPermissionsRequest},
};
use garcon_interface::{
    domain_error::DomainError,
    errors::AgentIntegrationErrorCode,
    execution_runtime::{
        ExecutionProjectInspectRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ResolveFileMentionsRequest,
    },
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_link::{socket_admission::ExecutorSocketAdmission, websocket_link::WebSocketLink};
use garcon_stores::executors::config_store::{
    ExecutorConfigStore, RemoteExecutorConfig, RemoteExecutorConnection,
};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use self::local::LocalSlot;
use crate::operation_result::{ExecutionOperationResult, contained_result};
use crate::{
    directory::ExecutionIntegrationDirectory,
    executor_manager_ports::{
        ManagedRemoteExecutor, RemoteExecutorFactory, RemoteExecutorInventory,
    },
    reference_writes::ExecutorReferenceWrites,
    remote_client::cli_dispatcher::ControllerCliDispatcher,
};

type Integrations = Rc<IndexMap<String, Rc<AgentIntegration>>>;
type MutationTail = Shared<LocalBoxFuture<'static, ()>>;
type ChangedListener = dyn Fn();
type AvailabilityListener = dyn Fn(&str, ExecutorAvailability);
type AssertExecutorAuthority = Rc<dyn Fn() -> Result<(), DomainError>>;
pub(crate) type AssertExecutorConfig = Rc<dyn Fn(&str) -> ExecutionOperationResult<()>>;

pub struct ExecutorManagerOptions {
    pub config: Rc<ExecutorConfigStore>,
    pub remote_factory: Rc<dyn RemoteExecutorFactory>,
    pub credentials: Rc<dyn ExecutorCredentialAuthority>,
    pub logger: Rc<dyn Logger>,
}

pub struct ExecutorConfigGuards {
    pub assert_idle: AssertExecutorConfig,
    pub assert_removable: AssertExecutorConfig,
}

impl Default for ExecutorConfigGuards {
    fn default() -> Self {
        Self {
            assert_idle: Rc::new(|_| Ok(())),
            assert_removable: Rc::new(|_| Ok(())),
        }
    }
}

enum RemoteInstallation {
    Uninstalled,
    LinkOnly(Rc<WebSocketLink>),
    Installed {
        executor: Rc<dyn ManagedRemoteExecutor>,
        link: Rc<WebSocketLink>,
    },
}

impl RemoteInstallation {
    fn executor(&self) -> Option<&Rc<dyn ManagedRemoteExecutor>> {
        match self {
            Self::Installed { executor, .. } => Some(executor),
            Self::Uninstalled | Self::LinkOnly(_) => None,
        }
    }

    fn link(&self) -> Option<&Rc<WebSocketLink>> {
        match self {
            Self::LinkOnly(link) | Self::Installed { link, .. } => Some(link),
            Self::Uninstalled => None,
        }
    }
}

struct ManagedRemote {
    id: String,
    state: RefCell<ManagedRemoteState>,
}

struct ManagedRemoteState {
    config: RemoteExecutorConfig,
    installation: RemoteInstallation,
    subscriptions: Vec<Subscription>,
    integrations: Option<Integrations>,
    known_integrations: Option<Integrations>,
    inventory: Option<RemoteExecutorInventory>,
    info: Option<ExecutorInfo>,
    error: Option<ExecutorError>,
    preparation: Option<Rc<()>>,
    cli_lease: Rc<CancellationToken>,
}

impl ManagedRemote {
    fn new(config: RemoteExecutorConfig, known: Option<&Rc<Self>>) -> Self {
        let known = known.map(|entry| entry.state.borrow());
        Self {
            id: config.id.clone(),
            state: RefCell::new(ManagedRemoteState {
                config,
                installation: RemoteInstallation::Uninstalled,
                subscriptions: Vec::new(),
                integrations: None,
                known_integrations: known
                    .as_ref()
                    .and_then(|state| state.known_integrations.clone()),
                inventory: known.as_ref().and_then(|state| state.inventory.clone()),
                info: known.as_ref().and_then(|state| state.info.clone()),
                error: None,
                preparation: None,
                cli_lease: Rc::default(),
            }),
        }
    }

    fn rotate_lease(&self) {
        let old = std::mem::take(&mut self.state.borrow_mut().cli_lease);
        old.cancel();
    }

    fn cancel_lease(&self) {
        let lease = self.state.borrow().cli_lease.clone();
        lease.cancel();
    }

    fn admitted(&self) -> bool {
        let state = self.state.borrow();
        state.config.enabled && state.integrations.is_some()
    }

    fn executor(&self) -> Option<Rc<dyn ManagedRemoteExecutor>> {
        self.state.borrow().installation.executor().cloned()
    }

    fn link(&self) -> Option<Rc<WebSocketLink>> {
        self.state.borrow().installation.link().cloned()
    }

    fn remote_availability(&self) -> Option<ExecutorAvailability> {
        self.executor().map(|executor| executor.availability())
    }
}

pub struct PinnedScriptWorker {
    executor_id: String,
    instance: String,
    worker: Rc<dyn ManagedRemoteExecutor>,
}

impl PinnedScriptWorker {
    pub fn is_current(&self, manager: &ExecutorManager, executor_id: &str) -> bool {
        executor_id == self.executor_id
            && manager.is_script_ready(executor_id)
            && manager
                .ready_instance_id(executor_id)
                .is_ok_and(|instance| instance == self.instance)
            && manager
                .managed_executor(executor_id)
                .is_some_and(|worker| Rc::ptr_eq(&worker, &self.worker))
    }

    pub async fn step(
        &self,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply> {
        self.worker
            .step_script(&self.instance, request, Some(options))
            .await
    }
}

pub struct ExecutorManager {
    local: LocalSlot,
    pub config: Rc<ExecutorConfigStore>,
    remotes: RefCell<IndexMap<String, Rc<ManagedRemote>>>,
    socket_admission: Rc<ExecutorSocketAdmission>,
    changes: ListenerSet<ChangedListener>,
    availability: ListenerSet<AvailabilityListener>,
    changing: RefCell<HashSet<String>>,
    reference_writes: Rc<ExecutorReferenceWrites>,
    mutations: RefCell<Option<MutationTail>>,
    mutation_admission: garcon_stores::persistence::Persistence,
    mutation_tasks: TaskTracker,
    catalog_probes: RefCell<IndexMap<String, tokio::time::Instant>>,
    disposed: Cell<bool>,
    quiescing: Cell<bool>,
    cli_dispatcher: RefCell<Option<Rc<ControllerCliDispatcher>>>,
    cli_settings: RefCell<Option<Rc<garcon_stores::settings::SettingsStore>>>,
    guards: RefCell<ExecutorConfigGuards>,
    remote_factory: Rc<dyn RemoteExecutorFactory>,
    credentials: Rc<dyn ExecutorCredentialAuthority>,
    discovery_grants: Rc<credentials::DiscoveryGrants>,
    logger: Rc<dyn Logger>,
}

impl ExecutorManager {
    pub async fn start_without_local(
        options: ExecutorManagerOptions,
    ) -> ExecutionOperationResult<Rc<Self>> {
        Self::initialize(options, LocalSlot::default())
            .apply_initial_config()
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn start_with_test_local(
        options: ExecutorManagerOptions,
        local: Rc<dyn ExecutionRuntimeApi>,
    ) -> ExecutionOperationResult<Rc<Self>> {
        let described = if local.availability() == ExecutorAvailability::Ready {
            match describe_runtime(local.as_ref(), None).await {
                Ok(described) => Some(described),
                Err(error) => {
                    local.dispose().await?;
                    return Err(error);
                }
            }
        } else {
            None
        };
        Self::initialize(options, LocalSlot::test_double(local, described))
            .apply_initial_config()
            .await
    }

    async fn apply_initial_config(self: Rc<Self>) -> ExecutionOperationResult<Rc<Self>> {
        if let Err(error) = self.apply_config().await {
            self.dispose().await?;
            return Err(error);
        }
        Ok(self)
    }

    fn initialize(options: ExecutorManagerOptions, local: LocalSlot) -> Rc<Self> {
        let manager = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let owner = weak.clone();
            let config = options.config;
            Self {
                local,
                config,
                remotes: RefCell::default(),
                socket_admission: Rc::default(),
                changes: ListenerSet::default(),
                availability: ListenerSet::default(),
                changing: RefCell::default(),
                reference_writes: Rc::new(ExecutorReferenceWrites::new(move |id| {
                    let manager = owner.upgrade().ok_or_else(reference_unavailable)?;
                    if manager.disposed.get() || manager.quiescing.get() || manager.is_changing(id)
                    {
                        return Err(reference_unavailable().into());
                    }
                    manager.config.require(id)?;
                    Ok(())
                })),
                mutations: RefCell::default(),
                mutation_admission: Default::default(),
                mutation_tasks: TaskTracker::new(),
                catalog_probes: RefCell::default(),
                disposed: Cell::default(),
                quiescing: Cell::default(),
                cli_dispatcher: RefCell::default(),
                cli_settings: RefCell::default(),
                guards: RefCell::default(),
                remote_factory: options.remote_factory,
                credentials: options.credentials,
                discovery_grants: Rc::default(),
                logger: options.logger,
            }
        });
        manager.observe_local();
        manager
    }

    pub fn set_guards(&self, guards: ExecutorConfigGuards) {
        self.guards.replace(guards);
    }

    pub fn set_cli_dispatcher(&self, dispatcher: Rc<ControllerCliDispatcher>) {
        self.cli_dispatcher.replace(Some(dispatcher));
    }

    pub fn set_cli_permission_settings(
        self: &Rc<Self>,
        settings: Rc<garcon_stores::settings::SettingsStore>,
    ) {
        self.revoke_cli_authorizations();
        self.cli_settings.replace(Some(settings));
    }

    fn revoke_cli_authorizations(&self) {
        let entries: Vec<_> = self.remotes.borrow().values().cloned().collect();
        for entry in entries {
            entry.rotate_lease();
        }
    }

    pub fn retain_references(&self) -> RetainReferences {
        self.reference_writes.retention_callback()
    }

    pub fn is_ready(&self, executor_id: &str) -> bool {
        if self.disposed.get() || self.is_changing(executor_id) {
            return false;
        }
        if executor_id == LOCAL_EXECUTOR_ID {
            return self.local.is_ready();
        }
        self.entry(executor_id).is_some_and(|entry| {
            let published = {
                let state = entry.state.borrow();
                state.config.enabled && state.preparation.is_none() && state.integrations.is_some()
            };
            published && entry.remote_availability() == Some(ExecutorAvailability::Ready)
        })
    }

    pub fn local_project_base_path(&self) -> Option<&str> {
        self.local
            .project_base_path
            .get()
            .filter(|_| self.is_ready(LOCAL_EXECUTOR_ID))
            .map(String::as_str)
    }

    pub fn is_bulk_ready(&self, executor_id: &str) -> bool {
        if self.quiescing.get() || !self.is_ready(executor_id) {
            return false;
        }
        self.managed_executor(executor_id).is_some_and(|executor| {
            executor.bulk_status().availability == ExecutorBulkAvailability::Ready
        })
    }

    pub async fn ensure_script_ready(&self, executor_id: &str) -> bool {
        self.is_script_ready(executor_id) || self.refresh_script_ready(executor_id).await
    }

    fn observe_script_failures(
        self: &Rc<Self>,
        executor_id: &str,
        worker: &Rc<dyn ManagedRemoteExecutor>,
    ) -> Subscription {
        let owner = Rc::downgrade(self);
        let executor_id = executor_id.to_owned();
        let source = Rc::downgrade(worker);
        worker.on_script_unavailable(Rc::new(move |instance| {
            let Some(manager) = owner.upgrade() else {
                return;
            };
            let Some(worker) = source.upgrade() else {
                return;
            };
            if !manager
                .managed_executor(&executor_id)
                .is_some_and(|current| Rc::ptr_eq(&worker, &current))
                || !manager.publish_script_capability(&executor_id, instance, false)
            {
                return;
            }
            let executor_id = executor_id.clone();
            let instance = instance.to_owned();
            tokio::task::spawn_local(async move {
                if manager
                    .managed_executor(&executor_id)
                    .is_some_and(|current| Rc::ptr_eq(&worker, &current))
                    && manager
                        .instance_id(&executor_id)
                        .is_ok_and(|current| current == instance)
                {
                    manager.refresh_script_ready(&executor_id).await;
                }
            });
        }))
    }

    pub async fn refresh_script_ready(&self, executor_id: &str) -> bool {
        if !self.is_bulk_ready(executor_id) {
            return false;
        }
        let Some(worker) = self.managed_executor(executor_id) else {
            return false;
        };
        let Ok(instance) = self.instance_id(executor_id) else {
            return false;
        };
        let Some(ready) = worker.refresh_script_evaluation().await else {
            return false;
        };
        if !self.is_bulk_ready(executor_id)
            || !self
                .managed_executor(executor_id)
                .is_some_and(|current| Rc::ptr_eq(&worker, &current))
        {
            return false;
        }
        self.publish_script_capability(executor_id, &instance, ready)
            && ready
            && self.is_script_ready(executor_id)
    }

    fn publish_script_capability(&self, executor_id: &str, instance: &str, ready: bool) -> bool {
        if self.disposed.get() || self.quiescing.get() {
            return false;
        }
        let update = |info: &mut Option<ExecutorInfo>| {
            let info = info.as_mut().filter(|info| info.instance_id == instance)?;
            Some(std::mem::replace(&mut info.services.script_evaluation, ready) != ready)
        };
        let changed = if executor_id == LOCAL_EXECUTOR_ID {
            update(&mut self.local.state.borrow_mut().info)
        } else {
            self.entry(executor_id)
                .and_then(|entry| update(&mut entry.state.borrow_mut().info))
        };
        if changed == Some(true) {
            self.changed();
        }
        changed.is_some()
    }

    pub fn refresh_script_catalog(self: &Rc<Self>, only: Option<&str>) {
        const CATALOG_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(5);
        let now = tokio::time::Instant::now();
        let mut recent = self.catalog_probes.borrow_mut();
        recent.retain(|_, last| now.duration_since(*last) < CATALOG_COOLDOWN);
        for id in self.list().into_iter().map(|snapshot| snapshot.id) {
            if only.is_some_and(|target| target != id)
                || recent.contains_key(&id)
                || !self.is_bulk_ready(&id)
            {
                continue;
            }
            recent.insert(id.clone(), now);
            let owner = Rc::downgrade(self);
            tokio::task::spawn_local(async move {
                if let Some(manager) = owner.upgrade() {
                    manager.refresh_script_ready(&id).await;
                }
            });
        }
    }

    pub fn is_script_ready(&self, executor_id: &str) -> bool {
        if !self.is_bulk_ready(executor_id) {
            return false;
        }
        let supports_scripts = |info: &ExecutorInfo| info.services.script_evaluation;
        if executor_id == LOCAL_EXECUTOR_ID {
            self.local
                .state
                .borrow()
                .info
                .as_ref()
                .is_some_and(supports_scripts)
        } else {
            self.entry(executor_id).is_some_and(|entry| {
                entry
                    .state
                    .borrow()
                    .info
                    .as_ref()
                    .is_some_and(supports_scripts)
            })
        }
    }

    fn managed_executor(&self, executor_id: &str) -> Option<Rc<dyn ManagedRemoteExecutor>> {
        if executor_id == LOCAL_EXECUTOR_ID {
            self.local.managed_executor()
        } else {
            self.entry(executor_id)?.executor()
        }
    }

    pub fn is_reconnecting(&self, executor_id: &str) -> bool {
        let availability = if executor_id == LOCAL_EXECUTOR_ID {
            self.local.availability()
        } else {
            self.entry(executor_id)
                .and_then(|entry| entry.remote_availability())
        };
        !self.disposed.get() && availability == Some(ExecutorAvailability::Reconnecting)
    }

    pub fn pin_script_worker(&self, executor_id: &str) -> Result<PinnedScriptWorker, DomainError> {
        if !self.is_script_ready(executor_id) {
            return Err(unavailable());
        }
        Ok(PinnedScriptWorker {
            executor_id: executor_id.to_owned(),
            instance: self.ready_instance_id(executor_id)?,
            worker: self.managed_executor(executor_id).ok_or_else(unavailable)?,
        })
    }

    pub fn ready_instance_id(&self, executor_id: &str) -> Result<String, DomainError> {
        if !self.is_ready(executor_id) {
            return Err(unavailable());
        }
        self.instance_id(executor_id)
    }

    pub fn instance_id(&self, executor_id: &str) -> Result<String, DomainError> {
        self.require_executor(executor_id)?;
        let id = if executor_id == LOCAL_EXECUTOR_ID {
            self.local
                .state
                .borrow()
                .info
                .as_ref()
                .map(|info| info.instance_id.clone())
        } else {
            self.entry(executor_id).and_then(|entry| {
                entry
                    .state
                    .borrow()
                    .info
                    .as_ref()
                    .map(|info| info.instance_id.clone())
            })
        };
        id.filter(|id| !id.is_empty()).ok_or_else(unavailable)
    }

    pub fn require_executor(
        &self,
        executor_id: &str,
    ) -> Result<Rc<dyn ExecutionRuntimeApi>, DomainError> {
        if !self.is_ready(executor_id) && !self.holds_calls(executor_id) {
            return Err(unavailable());
        }
        if executor_id == LOCAL_EXECUTOR_ID {
            return self.local.runtime().ok_or_else(unavailable);
        }
        self.entry(executor_id)
            .and_then(|entry| entry.executor())
            .map(|executor| executor as Rc<dyn ExecutionRuntimeApi>)
            .ok_or_else(unavailable)
    }

    fn integrations(&self, executor_id: &str) -> Result<Integrations, DomainError> {
        self.require_executor(executor_id)?;
        if executor_id == LOCAL_EXECUTOR_ID {
            return self
                .local
                .state
                .borrow()
                .integrations
                .clone()
                .ok_or_else(unavailable);
        }
        self.entry(executor_id)
            .and_then(|entry| entry.state.borrow().integrations.clone())
            .ok_or_else(unavailable)
    }

    pub async fn project_service(
        &self,
        executor_id: &str,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.require_executor(executor_id)?
            .get_project_service(None)
            .await
    }

    pub async fn inspect_project(
        &self,
        project_path: String,
        executor_id: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ProjectResolution> {
        Ok(self
            .project_service(&effective_executor_id(executor_id))
            .await?
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path,
                    include_git_repository: None,
                },
                options,
            )
            .await?
            .resolution)
    }

    pub async fn resolve_file_mentions(
        &self,
        command: String,
        project_path: String,
        executor_id: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        self.project_service(&effective_executor_id(executor_id))
            .await?
            .resolve_file_mentions(
                ResolveFileMentionsRequest {
                    project_path,
                    command,
                },
                options,
            )
            .await
    }

    pub fn list(&self) -> Vec<ExecutorSnapshot> {
        let availability = self.snapshot_availability(LOCAL_EXECUTOR_ID);
        let local_state = self.local.state.borrow();
        let info = &local_state.info;
        let local_info = info
            .as_ref()
            .filter(|_| availability != ExecutorSnapshotAvailability::Offline);
        let local = ExecutorSnapshot {
            id: LOCAL_EXECUTOR_ID.into(),
            label: LOCAL_EXECUTOR_LABEL.into(),
            kind: ExecutorKind::Local,
            enabled: true,
            direction: None,
            allow_controller_cli: true,
            allow_executor_management: true,
            availability,
            project_base_path: local_info.map(|info| info.project_base_path.clone()),
            instance_id: local_info.map(|info| info.instance_id.clone()),
            bulk: None,
            last_error: match availability {
                ExecutorSnapshotAvailability::Ready => None,
                ExecutorSnapshotAvailability::Reconnecting => local_state.error.clone(),
                ExecutorSnapshotAvailability::Offline => {
                    Some(local_state.error.clone().unwrap_or_else(|| ExecutorError {
                        code: AgentIntegrationErrorCode::UNAVAILABLE.as_str().into(),
                        message: "Local executor is unavailable".into(),
                    }))
                }
            },
            executor_services: ExecutorServices {
                files: local_info.is_some(),
                git: local_info.is_some(),
                gh: local_info.is_some(),
                terminals: local_info.is_some(),
                directory_creation: local_info.is_some_and(|info| info.services.directory_creation),
                browser: local_info.is_some_and(|info| info.services.browser),
                script_evaluation: local_info.is_some_and(|info| info.services.script_evaluation),
            },
        };
        drop(local_state);
        let entries: Vec<_> = self.remotes.borrow().values().cloned().collect();
        std::iter::once(local)
            .chain(entries.into_iter().map(|entry| {
                let availability = self.snapshot_availability(&entry.id);
                let bulk = entry
                    .executor()
                    .map(|executor| executor.bulk_status())
                    .unwrap_or(ExecutorBulkStatus {
                        availability: ExecutorBulkAvailability::Offline,
                        last_error: None,
                    });
                let state = entry.state.borrow();
                let config = &state.config;
                let info = &state.info;
                let services = info.as_ref().map(|info| &info.services);
                ExecutorSnapshot {
                    id: entry.id.clone(),
                    label: config.label.clone(),
                    kind: ExecutorKind::Remote,
                    enabled: config.enabled,
                    allow_controller_cli: config.allow_controller_cli,
                    allow_executor_management: config.allow_executor_management,
                    direction: Some(match &config.connection {
                        RemoteExecutorConnection::ExecutorConnects { .. } => {
                            ExecutorDirection::ExecutorConnects
                        }
                        RemoteExecutorConnection::ControllerConnects { .. } => {
                            ExecutorDirection::ControllerConnects
                        }
                    }),
                    availability,
                    project_base_path: info.as_ref().map(|info| info.project_base_path.clone()),
                    instance_id: info.as_ref().map(|info| info.instance_id.clone()),
                    last_error: state.error.clone(),
                    bulk: Some(bulk),
                    executor_services: ExecutorServices {
                        files: services.is_some_and(|s| s.files),
                        git: services.is_some_and(|s| s.git),
                        gh: services.is_some_and(|s| s.gh),
                        terminals: services.is_some_and(|s| s.terminals),
                        directory_creation: services.is_some_and(|s| s.directory_creation),
                        browser: services.is_some_and(|s| s.browser),
                        script_evaluation: services.is_some_and(|s| s.script_evaluation),
                    },
                }
            }))
            .collect()
    }

    pub fn inbound_link(&self, executor_id: &str) -> Option<Rc<WebSocketLink>> {
        if self.disposed.get() || self.is_changing(executor_id) {
            return None;
        }
        let entry = self.entry(executor_id)?;
        let state = entry.state.borrow();
        let config = &state.config;
        if !config.enabled
            || !matches!(
                config.connection,
                RemoteExecutorConnection::ExecutorConnects { .. }
            )
        {
            return None;
        }
        drop(state);
        entry.link().filter(|link| link.accepts_socket())
    }

    pub fn on_changed(&self, listener: Rc<ChangedListener>) -> Subscription {
        self.changes.subscribe_unique(listener)
    }

    pub fn on_availability_changed(&self, listener: Rc<AvailabilityListener>) -> Subscription {
        self.availability.subscribe_unique(listener)
    }

    pub fn create(
        self: &Rc<Self>,
        request: Value,
        public_base: Option<garcon_stores::executors::config_store::ExecutorPublicBase>,
        assert_current: Option<AssertExecutorAuthority>,
    ) -> impl Future<Output = ExecutionOperationResult<RemoteExecutorConfig>> + use<> {
        self.mutate(assert_current, move |manager, _| async move {
            let initial = manager
                .cli_settings
                .borrow()
                .as_ref()
                .map(|settings| {
                    settings.script_policy().ok_or_else(|| {
                        DomainError::new(
                            ErrorCode::SCRIPT_POLICY_UNAVAILABLE,
                            "Executor defaults unavailable",
                            503,
                            true,
                        )
                    })
                })
                .transpose()?;
            Ok(manager
                .config
                .create_with_defaults(request, public_base, initial)
                .await?)
        })
    }

    pub fn update(
        self: &Rc<Self>,
        id: String,
        request: Value,
        assert_current: Option<AssertExecutorAuthority>,
    ) -> impl Future<Output = ExecutionOperationResult<RemoteExecutorConfig>> + use<> {
        self.update_with_public_base(id, request, None, assert_current)
    }

    pub fn update_with_public_base(
        self: &Rc<Self>,
        id: String,
        request: Value,
        public_base: Option<garcon_stores::executors::config_store::DerivedPublicBase>,
        assert_current: Option<AssertExecutorAuthority>,
    ) -> impl Future<Output = ExecutionOperationResult<RemoteExecutorConfig>> + use<> {
        self.mutate(assert_current, move |manager, changing| async move {
            let owner = manager.clone();
            Ok(manager
                .config
                .update_with_public_base(
                    id,
                    request,
                    public_base,
                    Some(Box::new(move |previous, next| {
                        if !same_connector(previous, next) {
                            owner.require_idle(&previous.id, &changing)?;
                        }
                        Ok(())
                    })),
                )
                .await?)
        })
    }

    pub fn remove(
        self: &Rc<Self>,
        id: String,
        assert_current: Option<AssertExecutorAuthority>,
    ) -> impl Future<Output = ExecutionOperationResult<()>> + use<> {
        self.mutate(assert_current, move |manager, changing| async move {
            manager.require_idle(&id, &changing)?;
            manager.reference_writes.assert_no_writes(&id)?;
            let assert_removable = manager.guards.borrow().assert_removable.clone();
            assert_removable(&id)?;
            Ok(manager.config.remove(id).await?)
        })
    }

    pub fn set_script_policy(
        self: &Rc<Self>,
        id: String,
        request: SetExecutorScriptPermissionsRequest,
        assert_current: AssertExecutorAuthority,
    ) -> impl Future<Output = ExecutionOperationResult<ExecutorScriptPolicySnapshot>> + use<> {
        let operation = self.mutate(Some(assert_current.clone()), move |manager, _| async move {
            Ok(manager.config.set_script_policy(id, request).await?)
        });
        async move {
            let snapshot = operation.await?;
            assert_current()?;
            Ok(snapshot)
        }
    }

    fn mutate<
        T: 'static,
        F: Future<Output = ExecutionOperationResult<T>> + 'static,
        O: FnOnce(Rc<Self>, Rc<RefCell<Option<String>>>) -> F + 'static,
    >(
        self: &Rc<Self>,
        assert_current: Option<AssertExecutorAuthority>,
        operation: O,
    ) -> impl Future<Output = ExecutionOperationResult<T>> + use<T, F, O> {
        let (finished, wait) = oneshot::channel::<()>();
        let previous = self.mutations.replace(Some(
            async move {
                let _ = wait.await;
            }
            .boxed_local()
            .shared(),
        ));
        let manager = self.clone();
        let task = self.mutation_tasks.spawn_local(async move {
            let _finished = finished;
            let body = async {
                if let Some(previous) = previous {
                    manager.mutation_admission.acquire(previous).await?;
                }
                if manager.disposed.get() || manager.quiescing.get() {
                    return Err(DomainError::new(
                        ErrorCode::SERVER_SHUTTING_DOWN,
                        "Executors are stopping",
                        503,
                        false,
                    )
                    .into());
                }
                if let Some(assert_current) = assert_current {
                    assert_current()?;
                }
                let changing = Rc::new(RefCell::new(None));
                let exited = Cell::new(false);
                let cleanup = defer(|| {
                    let id = changing.take();
                    if let Some(id) = &id {
                        manager.changing.borrow_mut().remove(id);
                    }
                    if !exited.get() {
                        let notified = contain_sync("execution.executor_mutation.notify", || {
                            manager.notify_mutation(id.as_deref());
                        });
                        if let Err(report) = notified {
                            report.log(manager.logger.as_ref(), "executor configuration failed");
                        }
                    }
                });
                let result = manager
                    .contain_mutation("execution.executor_mutation.operation", async {
                        operation(manager.clone(), changing.clone()).await
                    })
                    .await;
                let applied = if manager.disposed.get() {
                    Ok(())
                } else {
                    manager
                        .contain_mutation("execution.executor_mutation.reconcile", async {
                            test_fault::maybe_panic("execution.executor_mutation.reconcile");
                            manager.apply_config().await
                        })
                        .await
                };
                let id = changing.borrow().clone();
                test_fault::maybe_panic("execution.executor_mutation.cleanup");
                exited.set(true);
                cleanup.run_now();
                manager
                    .contain_mutation("execution.executor_mutation.notify", async {
                        manager.notify_mutation(id.as_deref());
                        Ok(())
                    })
                    .await?;
                applied?;
                result
            };
            manager
                .contain_mutation("execution.executor_mutation", body)
                .await
        });
        async move { task.await? }
    }

    async fn contain_mutation<T>(
        &self,
        site: &'static str,
        operation: impl Future<Output = ExecutionOperationResult<T>>,
    ) -> ExecutionOperationResult<T> {
        contained_result(
            self.logger.as_ref(),
            "executor configuration failed",
            contain_future(site, operation).await,
        )
    }

    fn require_idle(
        &self,
        id: &str,
        changing: &RefCell<Option<String>>,
    ) -> ExecutionOperationResult<()> {
        self.config.require(id)?;
        let assert_idle = self.guards.borrow().assert_idle.clone();
        assert_idle(id)?;
        self.changing.borrow_mut().insert(id.to_owned());
        changing.replace(Some(id.to_owned()));
        test_fault::maybe_panic("execution.executor_mutation.changing");
        Ok(())
    }

    pub async fn dispose(self: &Rc<Self>) -> ExecutorResult<()> {
        self.dispose_inner(true).await
    }

    pub async fn dispose_after_mutation_drain(self: &Rc<Self>) -> ExecutorResult<()> {
        self.dispose_inner(false).await
    }

    async fn dispose_inner(self: &Rc<Self>, drain_mutations: bool) -> ExecutorResult<()> {
        if self.disposed.replace(true) {
            return Ok(());
        }
        self.cli_dispatcher.borrow_mut().take();
        let entries: Vec<_> = self.remotes.borrow().values().cloned().collect();
        for entry in entries {
            entry.cancel_lease();
        }
        let manager = self.clone();
        tokio::task::spawn_local(async move {
            if drain_mutations {
                manager.drain_mutations().await;
            }
            let remotes: Vec<_> = manager
                .remotes
                .borrow()
                .values()
                .filter_map(|entry| entry.executor())
                .collect();
            join_all(remotes.iter().map(|executor| executor.dispose())).await;
            let entries = std::mem::take(&mut *manager.remotes.borrow_mut());
            drop(entries);
            manager.local.clear_subscriptions();
            if let Some(local) = manager.local.runtime() {
                local.dispose().await?;
            }
            manager.changes.clear();
            manager.availability.clear();
            Ok(())
        })
        .await?
    }

    pub async fn drain_mutations(&self) {
        self.mutation_tasks.close();
        self.mutation_tasks.wait().await;
    }

    pub fn cancel_mutation_waits(&self) {
        self.mutation_admission.seal();
    }

    pub fn quiesce(&self) {
        self.quiescing.set(true);
        let remotes: Vec<_> = self.remotes.borrow().values().cloned().collect();
        for entry in remotes {
            entry.cancel_lease();
            let link = entry.link();
            if let Some(link) = link {
                link.quiesce();
            }
        }
        if let Some(link) = self.local.link() {
            link.quiesce();
        }
    }

    fn holds_calls(&self, executor_id: &str) -> bool {
        if self.disposed.get() || self.is_changing(executor_id) {
            return false;
        }
        if executor_id == LOCAL_EXECUTOR_ID {
            return self.local.holds_calls();
        }
        self.entry(executor_id).is_some_and(|entry| {
            entry.admitted()
                && matches!(
                    entry.remote_availability(),
                    Some(ExecutorAvailability::Reconnecting | ExecutorAvailability::Ready)
                )
        })
    }

    fn entry(&self, id: &str) -> Option<Rc<ManagedRemote>> {
        self.remotes.borrow().get(id).cloned()
    }

    pub fn grant_discovery_credential(
        &self,
        executor_id: &str,
        target: &garcon_interface::execution_runtime::ApiProviderDiscoveryTarget,
        key: garcon_base::sensitive::SensitiveString,
    ) -> Result<DiscoveryGrant, DomainError> {
        let link = if executor_id == LOCAL_EXECUTOR_ID {
            self.local.link()
        } else {
            self.entry(executor_id).and_then(|entry| entry.link())
        };
        let primary = link
            .and_then(|link| link.current())
            .filter(|_| !self.disposed.get() && self.is_ready(executor_id))
            .ok_or_else(unavailable)?;
        self.discovery_grants
            .issue(executor_id, &primary.id, target, key)
    }

    pub fn known_agent_support(&self, agent_id: &str, executor_id: Option<&str>) -> Option<bool> {
        self.known_integrations(executor_id.unwrap_or(LOCAL_EXECUTOR_ID))
            .map(|integrations| integrations.contains_key(agent_id))
    }

    pub fn known_endpoint_protocols(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> Result<Vec<ApiProtocol>, DomainError> {
        Ok(self
            .known_integrations(executor_id)
            .ok_or_else(unavailable)?
            .get(agent_id)
            .map(|integration| integration.descriptor.supported_endpoint_protocols.clone())
            .unwrap_or_default())
    }

    fn known_integrations(&self, executor_id: &str) -> Option<Integrations> {
        if executor_id == LOCAL_EXECUTOR_ID {
            return self.local.state.borrow().integrations.clone();
        }
        self.entry(executor_id)?
            .state
            .borrow()
            .known_integrations
            .clone()
    }

    fn is_changing(&self, id: &str) -> bool {
        self.changing.borrow().contains(id)
    }

    fn current(&self, entry: &Rc<ManagedRemote>) -> bool {
        !self.disposed.get()
            && self
                .entry(&entry.id)
                .is_some_and(|current| Rc::ptr_eq(&current, entry))
    }

    fn notify_mutation(&self, id: Option<&str>) {
        if let Some(id) = id
            && self.is_ready(id)
        {
            self.publish_availability(id, ExecutorAvailability::Ready);
        }
        self.changed();
    }

    fn changed(&self) {
        if !self.disposed.get() {
            self.changes.iter_live().for_each(|listener| listener());
        }
    }

    fn publish_availability(&self, id: &str, value: ExecutorAvailability) {
        if !self.disposed.get() && !self.quiescing.get() {
            self.availability
                .iter_live()
                .for_each(|listener| listener(id, value));
        }
    }

    fn snapshot_availability(&self, id: &str) -> ExecutorSnapshotAvailability {
        if self.is_ready(id) {
            ExecutorSnapshotAvailability::Ready
        } else if self.is_reconnecting(id) || self.holds_calls(id) {
            ExecutorSnapshotAvailability::Reconnecting
        } else {
            ExecutorSnapshotAvailability::Offline
        }
    }
}

impl ExecutionIntegrationDirectory for ExecutorManager {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        self.integrations(&target.executor_id)?
            .get(&target.agent_id)
            .cloned()
            .ok_or_else(|| format!("Unsupported agent integration: {}", target.agent_id).into())
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.known_integrations(&target.executor_id)?
            .get(&target.agent_id)
            .cloned()
    }

    fn integrations_for(
        &self,
        executor_id: &str,
    ) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(self.integrations(executor_id)?.values().cloned().collect())
    }

    fn is_ready(&self, executor_id: &str) -> bool {
        Self::is_ready(self, executor_id)
    }
}

async fn describe_runtime(
    executor: &dyn ExecutionRuntimeApi,
    installed: Option<Integrations>,
) -> ExecutorResult<(ExecutorInfo, Integrations)> {
    let info = executor.get_info(None).await?;
    let integrations = match installed {
        Some(integrations) => integrations,
        None => load_integrations(executor, &info).await?,
    };
    Ok((info, integrations))
}

async fn load_integrations(
    executor: &dyn ExecutionRuntimeApi,
    info: &ExecutorInfo,
) -> ExecutorResult<Integrations> {
    let mut integrations = IndexMap::new();
    for integration in try_join_all(
        info.integration_ids
            .iter()
            .map(|id| executor.get_agent_integration(id, None)),
    )
    .await?
    {
        let id = &integration.descriptor.id;
        if integrations.contains_key(id) {
            return Err(format!("Duplicate agent integration ID: {id}").into());
        }
        integration.validate_contract(id)?;
        if garcon_js::trim(&integration.descriptor.label).is_empty() {
            return Err(format!("Agent integration {id} has an empty label").into());
        }
        let mut keys = HashSet::new();
        for entry in &integration.descriptor.configuration {
            if garcon_js::trim(&entry.key).is_empty() {
                return Err(format!(
                    "Agent integration {id} has an invalid configuration descriptor"
                )
                .into());
            }
            if !keys.insert(&entry.key) {
                return Err(format!(
                    "Agent integration {id} declares configuration {} twice",
                    entry.key
                )
                .into());
            }
        }
        let defaults = integration.settings.defaults()?;
        if defaults.owner_id != *id || defaults.schema_version < 1 {
            return Err(format!("Agent integration {id} returned invalid default settings").into());
        }
        integrations.insert(id.clone(), integration);
    }
    Ok(Rc::new(integrations))
}

fn same_connector(left: &RemoteExecutorConfig, right: &RemoteExecutorConfig) -> bool {
    left.enabled == right.enabled
        && left.secret == right.secret
        && left.no_tls == right.no_tls
        && left.allow_unverified_tls == right.allow_unverified_tls
        && match (&left.connection, &right.connection) {
            (
                RemoteExecutorConnection::ExecutorConnects { .. },
                RemoteExecutorConnection::ExecutorConnects { .. },
            ) => true,
            (
                RemoteExecutorConnection::ControllerConnects { target_url: left },
                RemoteExecutorConnection::ControllerConnects { target_url: right },
            ) => left == right,
            _ => false,
        }
}

fn unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "Executor is unavailable",
        503,
        true,
    )
}

fn reference_unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::EXECUTOR_IN_USE,
        "This executor is being changed. Try saving again after the change finishes.",
        409,
        true,
    )
}
