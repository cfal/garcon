use std::{
    cell::Cell,
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_base::subscription::Subscription;
use garcon_contract::{
    agent_execution::AgentCredentialReference,
    error_codes::ErrorCode,
    executors::ExecutorError,
    script_permissions::{CliDefaults, CliPermissions, EffectiveCliPermissions},
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_runtime::{
        ApiProviderDiscoveryCredential, ApiProviderDiscoveryCredentialReply,
        ApiProviderDiscoveryRequest, ExecutorAvailability,
    },
};
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::{
    link_handshake::LinkRole,
    message_session::SessionError,
    rpc::{ExecutorRpc, GuardRpcReply, RpcResult},
    rpc_lane::RpcLane,
    rpc_protocol::ExecutorRpcRequest,
    session_transport::SessionTransport,
    websocket_link::{
        LinkClosureCause, WebSocketLink, WebSocketLinkOptions, should_log_link_failure,
    },
};
use garcon_stores::api_providers::access::CredentialRelease;
use serde::Deserialize;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{
    executor_manager_ports::CreateRemoteExecutor,
    remote_client::{
        cli_dispatcher::CliDispatchAccess,
        wire::{decode, encode, own_rpc_error},
    },
};

use super::{
    ExecutorManager, Integrations, ManagedRemote, RemoteExecutorConnection, RemoteInstallation,
    describe_runtime, same_connector,
};
use crate::operation_result::ExecutionOperationResult;

const LINK_FAILURE_NOTICE_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct RemoteEntry {
    manager: Weak<ExecutorManager>,
    entry: Weak<ManagedRemote>,
}

impl RemoteEntry {
    fn new(manager: &Rc<ExecutorManager>, entry: &Rc<ManagedRemote>) -> Self {
        Self {
            manager: Rc::downgrade(manager),
            entry: Rc::downgrade(entry),
        }
    }

    fn upgrade(&self) -> Option<(Rc<ExecutorManager>, Rc<ManagedRemote>)> {
        Some((self.manager.upgrade()?, self.entry.upgrade()?))
    }

    fn current(&self) -> Option<(Rc<ExecutorManager>, Rc<ManagedRemote>)> {
        self.upgrade()
            .filter(|(manager, entry)| manager.current(entry))
    }
}

impl ManagedRemote {
    fn record_error(&self, message: &str) -> bool {
        record_error(&mut self.state.borrow_mut().error, message)
    }
}

impl ExecutorManager {
    pub(super) async fn apply_config(self: &Rc<Self>) -> ExecutionOperationResult<()> {
        let configs = self
            .config
            .list()
            .into_iter()
            .map(|mut config| {
                if !self.config.is_durable(&config.id) {
                    config.enabled = false;
                    config.allow_controller_cli = false;
                    config.allow_executor_management = false;
                    config.cli_permissions = CliPermissions::default();
                    config.script =
                        garcon_contract::script_permissions::ExecutorScriptRules::preset(
                            garcon_contract::script_permissions::ScriptPreset::Off,
                        );
                }
                (config.id.clone(), config)
            })
            .collect::<indexmap::IndexMap<_, _>>();
        let previous = self.remotes.borrow().clone();
        for (id, entry) in &previous {
            if let Some(next) = configs
                .get(id)
                .filter(|next| same_connector(&entry.state.borrow().config, next))
            {
                let old = std::mem::replace(&mut entry.state.borrow_mut().config, next.clone());
                if next.cli_permissions != old.cli_permissions
                    || next.script_policy_revision != old.script_policy_revision
                    || next.allow_controller_cli != old.allow_controller_cli
                    || next.allow_executor_management != old.allow_executor_management
                {
                    entry.rotate_lease();
                }
                continue;
            }
            entry.cancel_lease();
            self.remotes.borrow_mut().shift_remove(id);
            let executor = entry.executor();
            if let Some(executor) = executor {
                executor.dispose().await?;
            }
            if self.disposed.get() {
                return Ok(());
            }
            self.publish_availability(id, ExecutorAvailability::Offline);
        }
        for (id, config) in configs {
            if self.entry(&id).is_some() {
                continue;
            }
            let enabled = config.enabled;
            let entry = Rc::new(ManagedRemote::new(config, previous.get(&id)));
            self.remotes.borrow_mut().insert(id.clone(), entry.clone());
            if !self.config.is_durable(&id) {
                entry.record_error(
                    "Executor configuration durability is unknown. Restart the controller.",
                );
            }
            if enabled {
                self.install_remote(&entry)?;
            }
        }
        Ok(())
    }

    fn install_remote(self: &Rc<Self>, entry: &Rc<ManagedRemote>) -> ExecutionOperationResult<()> {
        let config = entry.state.borrow().config.clone();
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, config.secret);
        options.executor_id = Some(config.id.clone());
        options.no_tls = config.no_tls;
        options.allow_unverified_tls = config.allow_unverified_tls;
        options.socket_admission = Some(self.socket_admission.clone());
        let link = WebSocketLink::new(options)?;
        let captured = RemoteEntry::new(self, entry);
        let subscriptions = observe_link(&link, &captured);
        let previous_inventory = {
            let mut state = entry.state.borrow_mut();
            state.installation = RemoteInstallation::LinkOnly(link.clone());
            state.subscriptions.extend(subscriptions);
            state.inventory.clone()
        };
        let executor = self.remote_factory.create(CreateRemoteExecutor {
            executor_id: config.id,
            link: link.clone(),
            bind_reverse_requests: {
                let captured = captured.clone();
                Rc::new(move |rpc| bind_reverse_requests(&rpc, &captured))
            },
            report_setup_error: {
                let captured = captured.clone();
                Rc::new(move |message| {
                    if let Some((manager, entry)) = captured.current()
                        && entry.record_error(message)
                    {
                        manager.changed();
                    }
                })
            },
            previous_inventory,
            logger: self.logger.clone(),
        })?;
        let previous = std::mem::replace(
            &mut entry.state.borrow_mut().installation,
            RemoteInstallation::Installed {
                executor: executor.clone(),
                link: link.clone(),
            },
        );
        drop(previous);
        let scripts = self.observe_script_failures(&entry.id, &executor);
        let bulk = executor.on_bulk_changed({
            let captured = captured.clone();
            Rc::new(move |_| {
                if let Some((manager, _)) = captured.current() {
                    manager.changed();
                }
            })
        });
        let availability = executor.on_availability_changed(Rc::new(move |availability| {
            let Some((manager, entry)) = captured.current() else {
                return;
            };
            if availability == ExecutorAvailability::Ready {
                let preparation = Rc::new(());
                entry.state.borrow_mut().preparation = Some(preparation.clone());
                tokio::task::spawn_local(async move {
                    manager.prepare(entry, preparation).await;
                });
            } else {
                entry.state.borrow_mut().preparation = None;
                manager.publish_availability(&entry.id, availability);
                manager.changed();
            }
        }));
        entry
            .state
            .borrow_mut()
            .subscriptions
            .extend([bulk, scripts, availability]);
        if let RemoteExecutorConnection::ControllerConnects { target_url } = config.connection {
            link.dial(&target_url).map_err(own_rpc_error)?;
        }
        Ok(())
    }

    async fn prepare(&self, entry: Rc<ManagedRemote>, preparation: Rc<()>) {
        let executor = entry.executor();
        let Some(executor) = executor else {
            return;
        };
        let installed = entry.state.borrow().integrations.clone();
        let current = || {
            self.current(&entry)
                && entry
                    .state
                    .borrow()
                    .preparation
                    .as_ref()
                    .is_some_and(|pending| Rc::ptr_eq(pending, &preparation))
        };
        let result = describe_runtime(executor.as_ref(), installed).await;
        if !current() {
            return;
        }
        let inventory = if result.is_ok() {
            executor.inventory()
        } else {
            None
        };
        let availability = executor.availability();
        let transport = entry.link().and_then(|link| link.current());
        if !current() {
            return;
        }
        match result {
            Ok((info, integrations)) if availability == ExecutorAvailability::Ready => {
                let displaced = {
                    let mut state = entry.state.borrow_mut();
                    state.info = Some(info);
                    state.error = None;
                    state.preparation = None;
                    (
                        state.integrations.replace(integrations.clone()),
                        state.known_integrations.replace(integrations),
                        std::mem::replace(&mut state.inventory, inventory),
                    )
                };
                drop(displaced);
                self.publish_availability(&entry.id, ExecutorAvailability::Ready);
                self.changed();
            }
            Ok(_) => {}
            Err(_) => {
                if entry.record_error("Executor inventory could not be initialized") {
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

fn observe_link(link: &WebSocketLink, captured: &RemoteEntry) -> [Subscription; 2] {
    let show_failure = {
        let captured = captured.clone();
        let notify = throttled_notice(captured.clone());
        Rc::new(move |message: &str, reason: Option<&str>| {
            let Some((_, entry)) = captured.current() else {
                return;
            };
            let formatted;
            let message = match reason.filter(|reason| !reason.is_empty()) {
                Some(reason) => {
                    formatted = format!("{message}: {reason}");
                    &formatted
                }
                None => message,
            };
            if entry.record_error(message) {
                notify();
            }
        })
    };
    let error = link.on_error({
        let captured = captured.clone();
        let show_failure = show_failure.clone();
        Rc::new(move |failure| {
            let Some((manager, entry)) = captured.upgrade() else {
                return;
            };
            if should_log_link_failure(failure) {
                manager
                    .logger
                    .warn(&format!("Executor link failed: {} {failure:?}", entry.id));
            }
            let availability = entry.remote_availability();
            let unclassified_offline = failure.lane.is_none()
                && availability == Some(ExecutorAvailability::Offline)
                && entry.link().is_some_and(|link| link.current().is_none());
            if availability != Some(ExecutorAvailability::Ready)
                && (failure.lane == Some(RpcLane::Primary) || unclassified_offline)
            {
                show_failure(&failure.message, failure.reason.as_deref());
            }
        })
    });
    let captured = captured.clone();
    let closure = link.on_closure(Rc::new(move |closure| {
        let Some((manager, entry)) = captured.upgrade() else {
            return;
        };
        let diagnostics = entry.executor().and_then(|executor| executor.diagnostics());
        manager.logger.warn(&format!(
            "Executor link closed: {} {closure:?} {diagnostics:?}",
            entry.id
        ));
        if closure.lane == RpcLane::Bulk
            || closure.cause == LinkClosureCause::LocalClose
            || (closure.cause == LinkClosureCause::SessionRetired
                && entry.state.borrow().error.is_some())
        {
            return;
        }
        show_failure("Executor connection lost", closure.reason.as_deref());
    }));
    [error, closure]
}

pub(super) fn record_error(slot: &mut Option<ExecutorError>, message: &str) -> bool {
    if slot.as_ref().is_some_and(|error| error.message == message) {
        return false;
    }
    *slot = Some(ExecutorError {
        code: ErrorCode::EXECUTOR_UNAVAILABLE.as_str().into(),
        message: message.into(),
    });
    true
}

fn throttled_notice(captured: RemoteEntry) -> impl Fn() {
    let last_notice = Rc::new(Cell::new(None::<Instant>));
    let pending = Rc::new(Cell::new(false));
    move || {
        if pending.get() {
            return;
        }
        let now = Instant::now();
        if let Some(due) = last_notice
            .get()
            .map(|last| last + LINK_FAILURE_NOTICE_INTERVAL)
            .filter(|due| *due > now)
        {
            pending.set(true);
            let (captured, pending, last_notice) =
                (captured.clone(), pending.clone(), last_notice.clone());
            tokio::task::spawn_local(async move {
                sleep_until(due).await;
                pending.set(false);
                last_notice.set(Some(Instant::now()));
                if let Some((manager, _)) = captured.current() {
                    manager.changed();
                }
            });
        } else {
            last_notice.set(Some(now));
            if let Some((manager, _)) = captured.current() {
                manager.changed();
            }
        }
    }
}

fn bind_reverse_requests(rpc: &Rc<ExecutorRpc>, captured: &RemoteEntry) {
    let rpc_weak = Rc::downgrade(rpc);
    let captured = captured.clone();
    rpc.handle(Rc::new(
        move |call, signal, guard_reply, _observe_undelivered| {
            let rpc = rpc_weak.upgrade();
            let captured = captured.clone();
            Box::pin(async move {
                if matches!(
                    call.method,
                    RpcMethod::ControllerCliDescribe | RpcMethod::ControllerCliRequest
                ) {
                    let rpc = rpc.ok_or_else(|| shared_domain(cli_unavailable()))?;
                    return dispatch_cli(&captured, &rpc, &call, signal, &guard_reply).await;
                }
                let (manager, entry) = captured.current().ok_or_else(credential_denied)?;
                let transport = rpc
                    .map(|rpc| rpc.transport.clone())
                    .ok_or_else(credential_denied)?;
                let session = ReverseSession::new(transport, {
                    let captured = captured.clone();
                    move || {
                        captured
                            .current()
                            .filter(|(manager, _)| !manager.disposed.get())
                            .and_then(|(_, entry)| entry.link())
                    }
                });
                if !(session.current)() {
                    return Err(credential_denied());
                }
                let integrations = entry.state.borrow().integrations.clone();
                resolve_provider_call(
                    &manager,
                    &entry.id,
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

pub(super) struct ReverseSession {
    primary_session_id: String,
    pub(super) current: Rc<dyn Fn() -> bool>,
}

impl ReverseSession {
    pub(super) fn new(
        transport: Rc<SessionTransport>,
        link: impl Fn() -> Option<Rc<WebSocketLink>> + 'static,
    ) -> Self {
        Self {
            primary_session_id: transport.id.clone(),
            current: Rc::new(move || {
                link()
                    .and_then(|link| link.current())
                    .is_some_and(|primary| Rc::ptr_eq(&primary, &transport))
            }),
        }
    }
}

fn guard_release(
    guard_reply: &GuardRpcReply,
    session: Rc<dyn Fn() -> bool>,
    credential: Rc<dyn Fn() -> bool>,
) {
    guard_reply(Rc::new(move |_| {
        if session() && credential() {
            Ok(())
        } else {
            Err(credential_denied())
        }
    }));
}

pub(super) async fn resolve_provider_call(
    manager: &ExecutorManager,
    executor_id: &str,
    integrations: Option<Integrations>,
    call: &ExecutorRpcRequest,
    signal: CancellationToken,
    session: ReverseSession,
    guard_reply: &GuardRpcReply,
) -> RpcResult {
    if call.method == RpcMethod::CredentialsResolveDiscovery {
        return resolve_discovery_call(manager, executor_id, call, signal, session, guard_reply)
            .await;
    }
    let integration = integrations
        .and_then(|integrations| integrations.get(&call.integration_id).cloned())
        .ok_or_else(credential_denied)?;
    let reply = match call.method {
        RpcMethod::AgentProxyResolve => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ProxyRequest {}
            let _: ProxyRequest = decode(Some(&call.request)).map_err(SessionError::from)?;
            let policy = manager
                .config
                .agent_proxy(executor_id, &call.integration_id)
                .map_err(|error| SessionError::from(Box::<dyn std::error::Error>::from(error)))?;
            encode(policy)
        }
        RpcMethod::CredentialsResolve => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct CredentialRequest {
                reference: AgentCredentialReference,
            }
            let CredentialRequest { reference } =
                decode(Some(&call.request)).map_err(SessionError::from)?;
            let release = manager
                .credentials
                .resolve_integration(
                    executor_id,
                    &integration.descriptor.supported_endpoint_protocols,
                    &reference,
                    signal,
                )
                .await
                .map_err(SessionError::from)?;
            guard_release(guard_reply, session.current, release.current);
            encode(Some(release.value))
        }
        _ => return Err(credential_denied()),
    };
    reply.map(Some).map_err(SessionError::from)
}

async fn resolve_discovery_call(
    manager: &ExecutorManager,
    executor_id: &str,
    call: &ExecutorRpcRequest,
    signal: CancellationToken,
    session: ReverseSession,
    guard_reply: &GuardRpcReply,
) -> RpcResult {
    if !call.integration_id.is_empty() {
        return Err(credential_denied());
    }
    let request: ApiProviderDiscoveryRequest =
        decode(Some(&call.request)).map_err(SessionError::from)?;
    let release = match &request.credential {
        ApiProviderDiscoveryCredential::Saved { reference } => manager
            .credentials
            .resolve_saved_discovery(executor_id, reference, &request.target, signal)
            .await
            .map_err(SessionError::from)?,
        ApiProviderDiscoveryCredential::Draft { grant } => CredentialRelease {
            value: manager
                .discovery_grants
                .take(
                    grant,
                    executor_id,
                    &session.primary_session_id,
                    &request.target,
                )
                .ok_or_else(credential_denied)?,
            current: Rc::new(|| true),
        },
        ApiProviderDiscoveryCredential::None => return Err(credential_denied()),
    };
    guard_release(guard_reply, session.current, release.current);
    encode(ApiProviderDiscoveryCredentialReply {
        api_key: release.value.expose().to_owned(),
    })
    .map(Some)
    .map_err(SessionError::from)
}

async fn dispatch_cli(
    captured: &RemoteEntry,
    rpc: &ExecutorRpc,
    call: &ExecutorRpcRequest,
    signal: CancellationToken,
    guard_reply: &GuardRpcReply,
) -> RpcResult {
    let (manager, entry) = captured
        .current()
        .ok_or_else(|| shared_domain(cli_unavailable()))?;
    let lease = entry.state.borrow().cli_lease.clone();
    let current_permissions = {
        let (captured, transport, lease) = (captured.clone(), rpc.transport.clone(), lease.clone());
        let has_integration = !call.integration_id.is_empty();
        Rc::new(move || current_cli_permissions(&captured, &transport, &lease, has_integration))
    };
    current_permissions().map_err(shared_domain)?;
    let dispatcher = manager.cli_dispatcher.borrow().clone().ok_or_else(|| {
        shared_domain(DomainError::new(
            ErrorCode::CLI_CONTROLLER_UNAVAILABLE,
            "Controller CLI is initializing",
            503,
            true,
        ))
    })?;
    let combined = lease.child_token();
    if signal.is_cancelled() {
        combined.cancel();
    }
    let access = CliDispatchAccess::from_rpc(rpc, combined.clone(), current_permissions);
    if call.method == RpcMethod::ControllerCliDescribe {
        if !call.request.as_value().is_null() {
            return Err(shared_domain(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                "Invalid CLI context request",
                400,
                false,
            )));
        }
        let context = dispatcher
            .describe(&access, guard_reply)
            .map_err(shared_domain)?;
        return encode(context).map(Some).map_err(SessionError::from);
    }
    let mut request =
        std::pin::pin!(dispatcher.request(call.request.as_value(), &access, guard_reply));
    let reply = tokio::select! {
        biased;
        () = signal.cancelled() => { combined.cancel(); request.await }
        result = &mut request => result,
    }
    .map_err(SessionError::from)?;
    encode(reply).map(Some).map_err(SessionError::from)
}

fn current_cli_permissions(
    captured: &RemoteEntry,
    transport: &Rc<SessionTransport>,
    lease: &Rc<CancellationToken>,
    has_integration: bool,
) -> Result<EffectiveCliPermissions, DomainError> {
    let (manager, entry) = captured.current().ok_or_else(cli_unavailable)?;
    let link = entry.link().ok_or_else(cli_unavailable)?;
    let primary = link.current();
    let lane = if transport.lane == RpcLane::Primary {
        primary.clone()
    } else {
        link.bulk()
    };
    if manager.quiescing.get()
        || !lane.is_some_and(|lane| Rc::ptr_eq(&lane, transport))
        || !primary.is_some_and(|primary| primary.id == transport.primary_session_id)
        || !manager.is_ready(&entry.id)
    {
        return Err(cli_unavailable());
    }
    if has_integration
        || lease.is_cancelled()
        || !Rc::ptr_eq(&entry.state.borrow().cli_lease, lease)
    {
        return Err(cli_access_denied());
    }
    effective_cli_permissions(&manager, &entry)
}

fn effective_cli_permissions(
    manager: &ExecutorManager,
    entry: &ManagedRemote,
) -> Result<EffectiveCliPermissions, DomainError> {
    if !manager.config.is_durable(&entry.id) {
        return Err(cli_access_denied());
    }
    let config = manager
        .config
        .get(&entry.id)
        .ok_or_else(cli_access_denied)?;
    let state = entry.state.borrow();
    let admitted_config = &state.config;
    if config.cli_permissions != admitted_config.cli_permissions
        || config.script_policy_revision != admitted_config.script_policy_revision
        || config.allow_executor_management != admitted_config.allow_executor_management
    {
        return Err(cli_access_denied());
    }
    let permissions = config
        .cli_permissions
        .resolve(&CliDefaults::default(), config.allow_executor_management);
    if !permissions.has_actions() {
        return Err(cli_access_denied());
    }
    Ok(permissions)
}

pub(super) fn cli_access_denied() -> DomainError {
    DomainError::new(
        ErrorCode::CLI_ACCESS_DENIED,
        "Workspace CLI access is not enabled for this executor",
        403,
        false,
    )
}

pub(super) fn credential_denied() -> SessionError {
    Rc::new(AgentCallError::new(
        AgentDeliveryOutcome::Rejected,
        "Operation is not permitted on the controller",
    ))
}

pub(super) fn shared_domain(error: DomainError) -> SessionError {
    Rc::new(error)
}

fn cli_unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::CLI_CONTROLLER_UNAVAILABLE,
        "Controller CLI connection is unavailable",
        503,
        true,
    )
}
