use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_base::performance_clock::performance_now_ms;
use garcon_base::{errors::abort_error, log::Logger, panic_containment::test_fault};
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::{ExecutorBulkAvailability, ExecutorBulkStatus, ExecutorError},
    script::{ScriptStepReply, ScriptStepRequest},
    ticket_responses::parse_ticket_project_default,
    tickets::TicketProjectDefault,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    browser::ExecutionBrowserService,
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest,
        ExecutionProjectInspectResponse, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ResolveFileMentionsRequest, SCRIPT_STEP_TIMEOUT_MS,
        ScriptExportReceipt, TicketProjectDefaultRequest,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};
use garcon_js::json::Opaque;
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::{
    bulk_connection::{BulkConnectionStatus, BulkPhase},
    failure_reason::{Failure, failure_reason},
    limits::EXECUTOR_RECONNECT_GRACE_MS,
    message_session::SessionError,
    rpc::{ParkedRpcCalls, RpcCallOptions},
    rpc_connection::{
        ExecutorRpcConnection, ParkedRpcLanes, RpcConnectionDiagnostics, RpcConnectionOptions,
    },
    rpc_lane::RpcLane,
    rpc_protocol::{ExecutorDescription, IntegrationManifest},
    script_protocol::{ScriptReplyShape, encode_request as encode_script_request},
    session_transport::SessionTransport,
    websocket_link::WebSocketLink,
};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::executor_manager_ports::{
    BindReverseRequests, CreateRemoteExecutor, ManagedRemoteExecutor, RemoteBulkListener,
    RemoteExecutorFactory, RemoteExecutorInventory, ReportRemoteSetupError,
};
use crate::fault_points::CANDIDATE_INITIALIZED;

use super::{
    remote_agent_integration::RemoteAgentIntegration,
    remote_browser::RemoteBrowserService,
    remote_files::RemoteFilesService,
    remote_git::RemoteGitServices,
    remote_terminals::RemoteTerminalService,
    sessions::{HeldCallOptions, RemoteSessionBacking, RemoteSessions, not_dispatched},
    wire::{decode, encode, own_rpc_error},
};

struct RemoteExecutorClientOptions {
    reconnect_grace_ms: u64,
    expected_inventory: Option<RemoteExecutorInventory>,
    report_error: ReportRemoteSetupError,
    setup_rpc: BindReverseRequests,
    logger: Rc<dyn Logger>,
}

type Integrations = IndexMap<String, Rc<RemoteAgentIntegration>>;
type ManifestMap = IndexMap<String, IntegrationManifest>;

pub struct RemoteExecutorClientFactory;

impl RemoteExecutorFactory for RemoteExecutorClientFactory {
    fn create(
        &self,
        options: CreateRemoteExecutor,
    ) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
        create_client(options, EXECUTOR_RECONNECT_GRACE_MS)
    }
}

#[cfg(feature = "test-support")]
pub fn test_client_with_grace(
    options: CreateRemoteExecutor,
    reconnect_grace_ms: u64,
) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
    create_client(options, reconnect_grace_ms)
}

fn create_client(
    options: CreateRemoteExecutor,
    reconnect_grace_ms: u64,
) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
    Ok(RemoteExecutorClient::new(
        options.executor_id,
        options.link,
        RemoteExecutorClientOptions {
            expected_inventory: options.previous_inventory,
            report_error: options.report_setup_error,
            setup_rpc: options.bind_reverse_requests,
            logger: options.logger,
            reconnect_grace_ms,
        },
    )?)
}

struct ScriptProbe {
    bulk: std::rc::Weak<RemoteSessionBacking>,
    result: Shared<LocalBoxFuture<'static, bool>>,
}

enum SessionWatch {
    Installing,
    Listening(Subscription),
    Retired,
}

struct ClientState {
    watch: SessionWatch,
    integrations: Option<Integrations>,
    connection: Option<Rc<ExecutorRpcConnection>>,
    instance_id: Option<String>,
    primary_reconnect: Option<CancellationToken>,
    bulk_reconnect: Option<CancellationToken>,
    bulk_activated: bool,
    script_ready: Option<bool>,
    script_probe: std::rc::Weak<ScriptProbe>,
    bulk_status: ExecutorBulkStatus,
}

impl ClientState {
    fn timer(&mut self, lane: RpcLane) -> &mut Option<CancellationToken> {
        match lane {
            RpcLane::Primary => &mut self.primary_reconnect,
            RpcLane::Bulk => &mut self.bulk_reconnect,
        }
    }
}

struct RemoteExecutorClient {
    state: RefCell<ClientState>,
    id: String,
    link: Rc<WebSocketLink>,
    options: RemoteExecutorClientOptions,
    sessions: Rc<RemoteSessions>,
    parked_primary: Rc<ParkedRpcCalls>,
    parked_bulk: Rc<ParkedRpcCalls>,
    script_unavailable: ListenerSet<dyn Fn(&str)>,
    availability_listeners: ListenerSet<dyn Fn(ExecutorAvailability)>,
    bulk_listeners: ListenerSet<dyn Fn(ExecutorBulkStatus)>,
    projects: Rc<RemoteProjects>,
    files: Rc<RemoteFilesService>,
    git: Rc<RemoteGitServices>,
    terminals: Rc<RemoteTerminalService>,
    browser: Rc<RemoteBrowserService>,
}

impl RemoteExecutorClient {
    fn new(
        id: String,
        link: Rc<WebSocketLink>,
        options: RemoteExecutorClientOptions,
    ) -> ExecutorResult<Rc<Self>> {
        let sessions = Rc::new(RemoteSessions::default());
        let client = Rc::new(Self {
            id,
            link,
            options,
            projects: Rc::new(RemoteProjects(sessions.clone())),
            files: Rc::new(RemoteFilesService(sessions.clone())),
            git: Rc::new(RemoteGitServices(sessions.clone())),
            terminals: Rc::new(RemoteTerminalService::new(sessions.clone())),
            browser: Rc::new(RemoteBrowserService::new(sessions.clone())),
            sessions,
            state: RefCell::new(ClientState {
                watch: SessionWatch::Installing,
                integrations: None,
                connection: None,
                instance_id: None,
                primary_reconnect: None,
                bulk_reconnect: None,
                bulk_activated: false,
                script_ready: None,
                script_probe: Default::default(),
                bulk_status: ExecutorBulkStatus {
                    availability: ExecutorBulkAvailability::Offline,
                    last_error: None,
                },
            }),
            parked_primary: Rc::default(),
            parked_bulk: Rc::default(),
            script_unavailable: ListenerSet::default(),
            availability_listeners: ListenerSet::default(),
            bulk_listeners: ListenerSet::default(),
        });
        let weak = Rc::downgrade(&client);
        let unsubscribe = client
            .link
            .on_session(Rc::new(move |transport| {
                if let Some(client) = weak.upgrade() {
                    client.begin_install(transport)?;
                }
                Ok(())
            }))
            .map_err(own_rpc_error)?;
        client.state.borrow_mut().watch = SessionWatch::Listening(unsubscribe);
        Ok(client)
    }

    fn begin_install(self: &Rc<Self>, transport: Rc<SessionTransport>) -> Result<(), SessionError> {
        let id = self.id.clone();
        let logger = self.options.logger.clone();
        let connection = ExecutorRpcConnection::new(
            self.link.clone(),
            transport.clone(),
            RpcConnectionOptions {
                admission: self.sessions.admission.clone(),
                parked: Some(ParkedRpcLanes {
                    primary: self.parked_primary.clone(),
                    bulk: self.parked_bulk.clone(),
                }),
                bulk_failed: Some(Rc::new(move |failure| {
                    if failure
                        .failure
                        .retries
                        .checked_add(1)
                        .is_some_and(usize::is_power_of_two)
                    {
                        logger.warn(&format!(
                            "Executor bulk setup or recovery failed ({id}): {failure:?}"
                        ));
                    }
                })),
                ..Default::default()
            },
        )?;
        let previous = self
            .state
            .borrow_mut()
            .connection
            .replace(connection.clone());
        drop(previous);
        let weak = Rc::downgrade(self);
        let candidate = Rc::downgrade(&connection);
        let failure = transport.on_failure(Rc::new(move |_| {
            if let Some((client, candidate)) = weak.upgrade().zip(candidate.upgrade())
                && client.owns_connection(&candidate)
            {
                client.terminals.disconnect();
                client.browser.disconnect();
                client.sessions.set_backing(RpcLane::Primary, None);
                client.sessions.set_backing(RpcLane::Bulk, None);
                if client.availability() == ExecutorAvailability::Ready {
                    client.begin_reconnecting();
                }
            }
        }));
        let terminal_rpc = Rc::downgrade(&connection.primary);
        let terminals = Rc::downgrade(&self.terminals);
        connection
            .primary
            .set_terminal_handler(Rc::new(move |frame| {
                if let Some((terminals, rpc)) = terminals.upgrade().zip(terminal_rpc.upgrade()) {
                    terminals.receive(frame, &rpc).map_err(Rc::from)?;
                }
                Ok(())
            }));
        let browser_rpc = Rc::downgrade(&connection.primary);
        let browser = Rc::downgrade(&self.browser);
        connection
            .primary
            .set_browser_handler(Rc::new(move |notification| {
                if let Some((browser, rpc)) = browser.upgrade().zip(browser_rpc.upgrade()) {
                    browser.receive(notification, &rpc);
                }
                Ok(())
            }));
        let setup = self.options.setup_rpc.clone();
        let browser = Rc::downgrade(&self.browser);
        let endpoint = connection.on_endpoint(Rc::new(move |endpoint| {
            if endpoint.transport.lane == RpcLane::Bulk {
                let browser = browser.clone();
                let source = Rc::downgrade(&endpoint);
                endpoint.set_browser_frame_handler(Rc::new(move |notification| {
                    if let (Some(browser), Some(source)) = (browser.upgrade(), source.upgrade()) {
                        browser.receive_frame(notification, &source);
                    }
                    Ok(())
                }));
            }
            setup(endpoint);
            Ok(())
        }))?;
        let (weak, candidate) = (Rc::downgrade(self), Rc::downgrade(&connection));
        let bulk = connection.on_bulk_changed(Rc::new(move |status| {
            if let Some((client, candidate)) = weak.upgrade().zip(candidate.upgrade())
                && client.owns_connection(&candidate)
            {
                client.change_bulk(&candidate, status);
            }
        }));
        for subscription in [failure, endpoint, bulk] {
            connection.retain_subscription(subscription);
        }
        let client = self.clone();
        tokio::task::spawn_local(async move {
            let stage = Cell::new("describe");
            if let Err(error) = client.install(&connection, &stage).await {
                if client.owns_connection(&connection) {
                    let cause = transport.channel.failure().unwrap_or_else(|| error.clone());
                    let diagnostics = connection.diagnostics();
                    client.options.logger.warn(&format!(
                        "Executor session setup failed ({}, stage={}, lane=primary, session={}): {}; queues={:?}, diagnostics={diagnostics:?}",
                        client.id, stage.get(), transport.id, failure_reason(Failure::Error(cause.as_ref())), transport.channel.queue_snapshot(),
                    ));
                    let report = error.downcast_ref::<ExecutorConfigurationError>().map_or(
                        "Executor initialization failed; check worker configuration and matching builds",
                        |error| error.0.as_str(),
                    );
                    (client.options.report_error)(report);
                }
                transport.close(Some(error));
            }
        });
        Ok(())
    }

    async fn install(
        self: &Rc<Self>,
        connection: &Rc<ExecutorRpcConnection>,
        stage: &Cell<&'static str>,
    ) -> Result<(), SessionError> {
        let rpc = &connection.primary;
        rpc.transport.ready().await?;
        self.assert_candidate(connection)?;
        let reply = rpc
            .call(
                "",
                RpcMethod::ExecutorDescribe,
                Opaque::from_value(Value::Null),
                RpcCallOptions::default(),
            )
            .await?;
        self.assert_candidate(connection)?;
        let (info, manifests) = self
            .describe(&rpc.transport, reply.as_ref())
            .map_err(Rc::from)?;
        if self
            .state
            .borrow()
            .instance_id
            .as_ref()
            .is_some_and(|id| id != &info.instance_id)
            && self.availability() == ExecutorAvailability::Reconnecting
        {
            self.abandon_bindings();
        }
        let initial = self.state.borrow().integrations.is_none();
        let integrations = self.candidate_integrations(manifests).map_err(Rc::from)?;
        let backing = Rc::new(RemoteSessionBacking {
            rpc: rpc.clone(),
            info: Rc::new(info),
        });
        stage.set("start-integrations");
        for integration in integrations.values() {
            integration
                .initialize_replacement(&backing, initial)
                .await?;
            self.assert_candidate(connection)?;
        }
        test_fault::reach(CANDIDATE_INITIALIZED, &backing.info.project_base_path).await;
        self.assert_candidate(connection)?;
        if initial {
            let previous = self
                .state
                .borrow_mut()
                .integrations
                .replace(integrations.clone());
            drop(previous);
        }
        let session = Rc::downgrade(&backing);
        let client = Rc::downgrade(self);
        let candidate = Rc::downgrade(connection);
        rpc.set_producer_handler(Rc::new(move |frame| {
            if let Some(((client, session), candidate)) = client
                .upgrade()
                .zip(session.upgrade())
                .zip(candidate.upgrade())
                && client.owns_connection(&candidate)
            {
                let integration = frame.binding["integrationId"]
                    .as_str()
                    .and_then(|id| {
                        client
                            .state
                            .borrow()
                            .integrations
                            .as_ref()?
                            .get(id)
                            .cloned()
                    })
                    .ok_or_else(|| {
                        Rc::new(SessionInstallError("Unknown producer integration")) as SessionError
                    })?;
                integration.receive(frame, &session)?;
            }
            Ok(())
        }));
        stage.set("resume-bindings");
        let (reconciled, ()) = tokio::try_join!(biased;
            async { Ok::<_, SessionError>(rpc.reconcile_parked().await) },
            async {
                for integration in integrations.values() { integration.resume(&backing).await?; }
                Ok(())
            },
        )?;
        reconciled?;
        self.assert_candidate(connection)?;
        stage.set("activate");
        self.state.borrow_mut().instance_id = Some(backing.info.instance_id.clone());
        self.cancel_timer(RpcLane::Primary);
        self.state.borrow_mut().script_ready = Some(backing.info.services.script_evaluation);
        self.state.borrow_mut().script_probe = Default::default();
        self.sessions.set_backing(RpcLane::Primary, Some(backing));
        self.set_availability(ExecutorAvailability::Ready);
        self.assert_candidate(connection)?;
        connection.activate()
    }

    fn script_probe(
        &self,
        primary: &Rc<RemoteSessionBacking>,
        bulk: &Rc<RemoteSessionBacking>,
    ) -> Rc<ScriptProbe> {
        let active = &mut self.state.borrow_mut().script_probe;
        if let Some(probe) = active.upgrade()
            && probe.result.peek().is_none()
            && probe
                .bulk
                .upgrade()
                .is_some_and(|current| Rc::ptr_eq(&current, bulk))
        {
            return probe.clone();
        }
        let rpc = primary.rpc.clone();
        let expected = primary.info.clone();
        let result = async move {
            let reply = rpc
                .call(
                    "",
                    RpcMethod::ExecutorDescribe,
                    Opaque::from_value(Value::Null),
                    RpcCallOptions {
                        timeout: garcon_link::rpc::RpcTimeout::Milliseconds(5000),
                        ..Default::default()
                    },
                )
                .await;
            let Ok(Some(reply)) = reply else {
                return false;
            };
            let Ok(description) = decode::<ExecutorDescription>(Some(&reply)) else {
                return false;
            };
            let info = description.info;
            info.executor_id == expected.executor_id
                && info.instance_id == expected.instance_id
                && info.services.script_evaluation
        }
        .boxed_local()
        .shared();
        let probe = Rc::new(ScriptProbe {
            bulk: Rc::downgrade(bulk),
            result,
        });
        *active = Rc::downgrade(&probe);
        probe
    }

    fn describe(
        &self,
        transport: &SessionTransport,
        reply: Option<&Opaque>,
    ) -> ExecutorResult<(ExecutorInfo, ManifestMap)> {
        let raw = reply.map_or(&Value::Null, Opaque::as_value);
        let info = &raw["info"];
        if let Some(id) = info["executorId"].as_str()
            && (id != self.id || transport.executor_id != self.id)
        {
            return Err(ExecutorConfigurationError(format!(
                "Executor identity mismatch: worker serves {id}; restart the worker to serve {}",
                self.id
            ))
            .into());
        }
        if !info["projectBasePath"]
            .as_str()
            .is_some_and(|path| !path.is_empty())
        {
            return Err(
                ExecutorConfigurationError("Executor project base is missing".into()).into(),
            );
        }
        if [
            "files",
            "git",
            "gh",
            "terminals",
            "directoryCreation",
            "browser",
            "scriptEvaluation",
        ]
        .into_iter()
        .any(|key| !info["services"][key].is_boolean())
        {
            return Err(ExecutorConfigurationError(
                "Executor service capabilities are invalid".into(),
            )
            .into());
        }
        let ExecutorDescription { info, integrations } = decode(reply)?;
        let mut manifests = IndexMap::with_capacity(integrations.len());
        for manifest in integrations {
            let id = &manifest.descriptor.id;
            if manifest.scope.executor_id != info.executor_id
                || manifest.scope.instance_id != info.instance_id
                || manifest.scope.integration_id != *id
                || manifests.contains_key(id)
            {
                return Err(ExecutorConfigurationError(
                    "Executor integration scope mismatch".into(),
                )
                .into());
            }
            manifests.insert(id.clone(), manifest);
        }
        if manifests.len() != info.integration_ids.len()
            || info
                .integration_ids
                .iter()
                .any(|id| !manifests.contains_key(id))
        {
            return Err(ExecutorConfigurationError(
                "Executor integration inventory mismatch".into(),
            )
            .into());
        }
        if self
            .options
            .expected_inventory
            .as_ref()
            .is_some_and(|expected| {
                manifests.len() != expected.integrations.len()
                    || expected.integrations.iter().any(|expected| {
                        !manifests
                            .get(&expected.descriptor.id)
                            .is_some_and(|replacement| same_manifest(expected, replacement))
                    })
            })
        {
            return Err(ExecutorConfigurationError(INVENTORY_CHANGED.into()).into());
        }
        Ok((info, manifests))
    }

    fn candidate_integrations(&self, manifests: ManifestMap) -> ExecutorResult<Integrations> {
        if let Some(existing) = self.state.borrow().integrations.as_ref() {
            if existing.len() != manifests.len() {
                return Err(ExecutorConfigurationError(INVENTORY_CHANGED.into()).into());
            }
            if existing.iter().any(|(id, integration)| {
                !manifests
                    .get(id)
                    .is_some_and(|incoming| same_manifest(integration.manifest(), incoming))
            }) {
                return Err(ExecutorConfigurationError(
                    "Executor provider capabilities changed; restart the controller to accept them"
                        .into(),
                )
                .into());
            }
            return Ok(existing.clone());
        }
        manifests
            .into_iter()
            .map(|(id, manifest)| {
                let integration = RemoteAgentIntegration::new(
                    manifest,
                    self.sessions.clone(),
                    self.options.logger.clone(),
                )?;
                Ok((id, integration))
            })
            .collect()
    }

    fn owns_connection(&self, candidate: &Rc<ExecutorRpcConnection>) -> bool {
        self.availability() != ExecutorAvailability::Disposed
            && self
                .state
                .borrow()
                .connection
                .as_ref()
                .is_some_and(|active| Rc::ptr_eq(active, candidate))
    }

    fn assert_candidate(&self, candidate: &Rc<ExecutorRpcConnection>) -> Result<(), SessionError> {
        if self.owns_connection(candidate) && candidate.primary.transport.connected() {
            Ok(())
        } else {
            Err(Rc::new(SessionInstallError(
                "Executor candidate session retired",
            )))
        }
    }

    fn begin_reconnecting(self: &Rc<Self>) {
        self.set_availability(ExecutorAvailability::Reconnecting);
        self.arm_timer(RpcLane::Primary, |client| {
            if client.availability() == ExecutorAvailability::Reconnecting {
                client.abandon_bindings();
            }
        });
    }

    fn abandon_bindings(&self) {
        self.cancel_timer(RpcLane::Primary);
        self.retire_integrations();
        self.parked_primary.reject_all();
        self.parked_bulk.reject_all();
        self.cancel_timer(RpcLane::Bulk);
        self.set_availability(ExecutorAvailability::Offline);
    }

    fn retire_integrations(&self) {
        let integrations = self.state.borrow().integrations.clone();
        if let Some(integrations) = integrations {
            for integration in integrations.values() {
                integration.retire();
            }
        }
    }

    fn change_bulk(
        self: &Rc<Self>,
        connection: &ExecutorRpcConnection,
        status: &BulkConnectionStatus,
    ) {
        let previous = self.sessions.current(RpcLane::Bulk).take();
        if status.phase == BulkPhase::Ready
            && let Some(primary) = self.sessions.current(RpcLane::Primary).borrow().as_ref()
            && let Some(rpc) = connection.bulk.current()
        {
            self.sessions.set_backing(
                RpcLane::Bulk,
                Some(Rc::new(RemoteSessionBacking {
                    rpc: Rc::clone(&rpc),
                    info: primary.info.clone(),
                })),
            );
            self.cancel_timer(RpcLane::Bulk);
            self.browser.bulk_ready(rpc);
        } else if previous.is_some() && self.state.borrow().bulk_reconnect.is_none() {
            self.arm_timer(RpcLane::Bulk, |client| {
                client.state.borrow_mut().bulk_reconnect.take();
                client.link.fence_bulk();
                client.parked_bulk.reject_all();
            });
        }
        let availability = match status.phase {
            BulkPhase::Ready => {
                self.state.borrow_mut().bulk_activated = true;
                ExecutorBulkAvailability::Ready
            }
            BulkPhase::Offline => ExecutorBulkAvailability::Offline,
            _ if self.state.borrow().bulk_activated => ExecutorBulkAvailability::Reconnecting,
            _ => ExecutorBulkAvailability::Connecting,
        };
        let last_error = if availability == ExecutorBulkAvailability::Ready {
            None
        } else {
            status
                .error
                .as_ref()
                .map(|error| ExecutorError {
                    code: "EXECUTOR_BULK_UNAVAILABLE".into(),
                    message: failure_reason(Failure::Error(error.as_ref())),
                })
                .or_else(|| self.state.borrow().bulk_status.last_error.clone())
        };
        let next = ExecutorBulkStatus {
            availability,
            last_error,
        };
        let previous = std::mem::replace(&mut self.state.borrow_mut().bulk_status, next.clone());
        if previous != next {
            self.bulk_listeners
                .iter_live()
                .for_each(|listener| listener(next.clone()));
        }
    }

    fn cancel_timer(&self, lane: RpcLane) {
        let timer = self.state.borrow_mut().timer(lane).take();
        if let Some(stop) = timer {
            stop.cancel();
        }
    }

    fn arm_timer(self: &Rc<Self>, lane: RpcLane, expired: fn(&Self)) {
        self.cancel_timer(lane);
        let stop = CancellationToken::new();
        *self.state.borrow_mut().timer(lane) = Some(stop.clone());
        let delay = Duration::from_millis(self.options.reconnect_grace_ms);
        let client = Rc::downgrade(self);
        tokio::task::spawn_local(async move {
            tokio::select! {
                biased;
                () = stop.cancelled() => {},
                () = sleep(delay) => {
                    if let Some(client) = client.upgrade() { expired(&client); }
                }
            }
        });
    }

    fn set_availability(&self, value: ExecutorAvailability) {
        if self.sessions.set_availability(value) {
            self.availability_listeners
                .iter_live()
                .for_each(|listener| listener(value));
        }
    }

    fn check_service(
        &self,
        options: Option<ExecutorCallOptions>,
        name: &str,
        available: impl FnOnce(&ExecutorInfo) -> bool,
    ) -> ExecutorResult<()> {
        check_cancelled(options)?;
        let backing = self.sessions.latest()?;
        if available(&backing.info) {
            Ok(())
        } else {
            Err(unsupported(format!("Executor {name} service is unavailable")).into())
        }
    }
}

impl ManagedRemoteExecutor for RemoteExecutorClient {
    fn refresh_script_evaluation(&self) -> LocalBoxFuture<'_, Option<bool>> {
        Box::pin(async move {
            let primary = self.sessions.current(RpcLane::Primary).borrow().clone()?;
            let bulk = self.sessions.current(RpcLane::Bulk).borrow().clone()?;
            if !self.sessions.owns_script_sessions(&primary, &bulk) {
                return None;
            }
            let mut probe = self.script_probe(&primary, &bulk);
            loop {
                let ready = probe.result.clone().await;
                if !self.sessions.owns_script_sessions(&primary, &bulk) {
                    return None;
                }
                let Some(active) = self.state.borrow().script_probe.upgrade() else {
                    return self.state.borrow().script_ready;
                };
                if Rc::ptr_eq(&probe, &active) {
                    self.state.borrow_mut().script_ready = Some(ready);
                    return Some(ready);
                }
                probe = active;
            }
        })
    }

    fn on_script_unavailable(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.script_unavailable.subscribe_unique(listener)
    }

    fn inventory(&self) -> Option<RemoteExecutorInventory> {
        self.state
            .borrow()
            .integrations
            .as_ref()
            .map(|integrations| RemoteExecutorInventory {
                integrations: integrations
                    .values()
                    .map(|integration| integration.manifest().clone())
                    .collect(),
            })
    }

    fn bulk_status(&self) -> ExecutorBulkStatus {
        self.state.borrow().bulk_status.clone()
    }

    fn diagnostics(&self) -> Option<RpcConnectionDiagnostics> {
        self.state
            .borrow()
            .connection
            .as_ref()
            .map(|connection| connection.diagnostics())
    }

    fn on_bulk_changed(&self, listener: RemoteBulkListener) -> Subscription {
        self.bulk_listeners.subscribe_unique(listener)
    }

    fn worker_process_exited(&self, expected_instance_id: Option<&str>) -> bool {
        if self.availability() == ExecutorAvailability::Disposed
            || expected_instance_id.is_some_and(|expected| {
                self.state.borrow().instance_id.as_deref() != Some(expected)
            })
        {
            return false;
        }
        let connection = {
            let mut state = self.state.borrow_mut();
            state.instance_id = None;
            state.connection.take()
        };
        self.terminals.disconnect();
        self.sessions.set_backing(RpcLane::Primary, None);
        self.sessions.set_backing(RpcLane::Bulk, None);
        if let Some(connection) = connection {
            connection
                .primary
                .transport
                .close(Some(Rc::new(std::io::Error::other(
                    "Executor worker process exited",
                ))));
        }
        self.abandon_bindings();
        true
    }
}

async fn write_script_export(
    sessions: &RemoteSessions,
    instance: &str,
    name: &str,
    document: String,
    current: Rc<dyn Fn() -> bool>,
    signal: CancellationToken,
) -> Result<ScriptExportReceipt, AgentDeliveryOutcome> {
    use AgentDeliveryOutcome::{Rejected, Unknown};
    use garcon_link::rpc_protocol::{ScriptExportPublished, ScriptExportRemove, ScriptExportWrite};
    let options = HeldCallOptions {
        instance_id: Some(instance.to_owned()),
        signal: Some(signal.clone()),
        ..Default::default()
    };
    let held = sessions
        .acquire(RpcLane::Bulk, &options)
        .await
        .map_err(|_| Rejected)?;
    let rpc = &held.backing.rpc;
    let complete = Rc::new(Cell::new(false));
    let remove = {
        let rpc = rpc.clone();
        let payload = encode(ScriptExportRemove {
            name: name.to_owned(),
        })
        .map_err(|_| Rejected)?;
        move || {
            rpc.call(
                "",
                RpcMethod::ScriptExportRemove,
                payload.clone(),
                Default::default(),
            )
        }
    };
    let cleanup = Subscription::new({
        let complete = complete.clone();
        let remove = remove.clone();
        move || {
            if !complete.get() {
                drop(remove());
            }
        }
    });
    let mut offset = 0;
    loop {
        if signal.is_cancelled() || !current() {
            return Err(Rejected);
        }
        let end = document.floor_char_boundary((offset + 128 * 1024).min(document.len()));
        let last = end == document.len();
        let piece = ScriptExportWrite {
            name: name.to_owned(),
            offset: garcon_contract::js_safe_u64::JsSafeU64::saturating_from_usize(offset),
            data: document[offset..end].to_owned(),
            last,
        };
        let payload = Opaque::from_value(serde_json::to_value(piece).map_err(|_| Rejected)?);
        let answer = rpc
            .call(
                "",
                RpcMethod::ScriptExportWrite,
                payload,
                held.rpc_options(&options),
            )
            .await
            .map_err(|error| {
                if last
                    && error
                        .downcast_ref::<AgentCallError>()
                        .is_none_or(|cause| cause.outcome == Unknown)
                {
                    Unknown
                } else {
                    Rejected
                }
            })?;
        if last {
            let published: ScriptExportPublished = decode(answer.as_ref()).map_err(|_| Unknown)?;
            if signal.is_cancelled() || !current() {
                let removed = remove().await;
                complete.set(true);
                return Err(if removed.is_ok() { Rejected } else { Unknown });
            }
            return Ok(ScriptExportReceipt {
                path: published.path,
                expires_at: garcon_js::clock::to_iso_string(
                    i64::try_from(published.expires_at).map_err(|_| Unknown)?,
                )
                .map_err(|_| Unknown)?,
                confirm: Box::new(move || {
                    complete.set(true);
                    drop(cleanup);
                }),
            });
        }
        offset = end;
    }
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for RemoteExecutorClient {
    fn id(&self) -> &str {
        &self.id
    }

    fn availability(&self) -> ExecutorAvailability {
        self.sessions.availability()
    }

    async fn get_info(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        check_cancelled(options)?;
        let mut info = (*self.sessions.latest()?.info).clone();
        info.services.script_evaluation = self.state.borrow().script_ready.unwrap_or(false);
        Ok(info)
    }

    async fn write_script_export(
        &self,
        instance: &str,
        name: &str,
        document: String,
        current: Rc<dyn Fn() -> bool>,
        signal: CancellationToken,
    ) -> Result<ScriptExportReceipt, AgentDeliveryOutcome> {
        write_script_export(&self.sessions, instance, name, document, current, signal).await
    }

    async fn step_script(
        &self,
        expected_instance_id: &str,
        request: ScriptStepRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ScriptStepReply> {
        let started = performance_now_ms();
        let options = options.unwrap_or_default();
        let timeout_ms = options.timeout_ms.unwrap_or(SCRIPT_STEP_TIMEOUT_MS as f64);
        if !timeout_ms.is_finite()
            || timeout_ms <= 0.0
            || options
                .dispatch_deadline
                .is_some_and(|deadline| !deadline.is_finite())
        {
            return Err(not_dispatched("Invalid script step deadline").into());
        }
        let deadline = started + timeout_ms.min(SCRIPT_STEP_TIMEOUT_MS as f64);
        let dispatch_deadline = options
            .dispatch_deadline
            .map_or(deadline, |limit| limit.min(deadline));
        let primary = self
            .sessions
            .current(RpcLane::Primary)
            .borrow()
            .as_ref()
            .filter(|session| session.rpc.active())
            .cloned()
            .ok_or_else(|| not_dispatched("Script step requires an active primary session"))?;
        if self.state.borrow().script_ready != Some(true) {
            return Err(not_dispatched("Script evaluation is unavailable.").into());
        }
        if primary.info.instance_id != expected_instance_id {
            return Err(
                not_dispatched("The executor restarted before the script step was sent.").into(),
            );
        }
        let signal = options
            .signal
            .as_ref()
            .map_or_else(CancellationToken::new, CancellationToken::child_token);
        let _cancel_on_drop = signal.clone().drop_guard();
        let shape = ScriptReplyShape::for_request(&request);
        let payload = encode_script_request(&request)
            .map_err(|_| not_dispatched("Invalid script step request"))?;
        let held_options = HeldCallOptions {
            signal: Some(signal),
            timeout_ms: Some((deadline - performance_now_ms()).ceil().max(1.0)),
            dispatch_deadline: Some(dispatch_deadline),
            instance_id: Some(expected_instance_id.to_owned()),
        };
        let mut bulk = self.sessions.acquire(RpcLane::Bulk, &held_options).await?;
        if self.state.borrow().script_ready != Some(true)
            || !self.sessions.owns_script_sessions(&primary, &bulk.backing)
        {
            return Err(not_dispatched("Script step session retired before dispatch").into());
        }
        let now = performance_now_ms();
        if now >= dispatch_deadline {
            return Err(not_dispatched("Script step deadline expired before dispatch").into());
        }
        bulk.timeout_ms = Some((deadline - now).ceil());
        let reply = bulk
            .backing
            .rpc
            .call(
                "",
                RpcMethod::ScriptStep,
                payload,
                bulk.rpc_options(&held_options),
            )
            .await
            .map_err(own_rpc_error);
        let current = self.sessions.owns_script_sessions(&primary, &bulk.backing);
        if current
            && let Err(error) = &reply
            && garcon_link::script_protocol::evaluator_unavailable(error.as_ref())
            && self.state.borrow().script_ready == Some(true)
        {
            self.state.borrow_mut().script_ready = None;
            self.state.borrow_mut().script_probe = Default::default();
            for listener in self.script_unavailable.iter_live() {
                listener(expected_instance_id);
            }
        }
        if !current
            || held_options
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                "Script step session retired or request cancelled",
            )
            .into());
        }
        let reply = reply?;
        if performance_now_ms() >= deadline {
            return Err(AgentCallError::with_code(
                AgentDeliveryOutcome::Unknown,
                "Script step timed out",
                AgentIntegrationErrorCode::TIMEOUT,
            )
            .into());
        }
        reply
            .as_ref()
            .and_then(|reply| shape.decode(reply).ok())
            .ok_or_else(|| {
                AgentCallError::new(AgentDeliveryOutcome::Unknown, "Invalid script step reply")
                    .into()
            })
    }

    async fn get_agent_integration(
        &self,
        agent_id: &str,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        check_cancelled(options)?;
        self.sessions.latest()?;
        self.state
            .borrow()
            .integrations
            .as_ref()
            .and_then(|integrations| integrations.get(agent_id))
            .map(|integration| integration.api())
            .ok_or_else(|| unsupported("Integration is unavailable on this executor").into())
    }

    async fn get_project_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.check_service(options, "projects", |_| true)?;
        Ok(self.projects.clone())
    }

    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        let mut options = options.unwrap_or_default();
        options.timeout_ms.get_or_insert(15_000.0);
        let reply = self
            .sessions
            .call(
                "",
                RpcMethod::ApiProvidersDiscoverModels,
                encode(request)?,
                Some(options).into(),
            )
            .await?;
        decode(reply.as_ref())
    }

    async fn get_files_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.check_service(options, "files", |info| info.services.files)?;
        Ok(self.files.clone())
    }

    async fn get_git_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        self.check_service(options, "git", |info| info.services.git)?;
        Ok(self.git.clone())
    }

    async fn get_gh_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.check_service(options, "gh", |info| info.services.gh)?;
        Ok(self.git.clone())
    }

    async fn get_terminal_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        self.check_service(options, "terminals", |info| info.services.terminals)?;
        Ok(self.terminals.clone())
    }

    async fn get_browser_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionBrowserService>> {
        check_cancelled(options)?;
        if !self.sessions.latest()?.info.services.browser {
            return Err(browser_unsupported().into());
        }
        Ok(self.browser.clone())
    }

    fn on_availability_changed(&self, listener: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        self.availability_listeners.subscribe_unique(listener)
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        if self.availability() == ExecutorAvailability::Disposed {
            return Ok(());
        }
        self.cancel_timer(RpcLane::Primary);
        self.set_availability(ExecutorAvailability::Disposed);
        let watch = std::mem::replace(&mut self.state.borrow_mut().watch, SessionWatch::Retired);
        if let SessionWatch::Listening(subscription) = watch {
            drop(subscription);
        }
        self.terminals.disconnect();
        self.sessions.set_backing(RpcLane::Primary, None);
        self.sessions.set_backing(RpcLane::Bulk, None);
        self.cancel_timer(RpcLane::Bulk);
        self.parked_primary.close();
        self.parked_bulk.close();
        self.retire_integrations();
        self.link.dispose().await;
        self.availability_listeners.clear();
        self.bulk_listeners.clear();
        self.script_unavailable.clear();
        Ok(())
    }
}

const INVENTORY_CHANGED: &str =
    "Executor provider inventory changed; restart the controller to accept it";

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ExecutorConfigurationError(String);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct SessionInstallError(&'static str);

fn same_manifest(expected: &IntegrationManifest, incoming: &IntegrationManifest) -> bool {
    let mut incoming = incoming.clone();
    incoming.scope = expected.scope.clone();
    expected == &incoming
}

fn check_cancelled(options: Option<ExecutorCallOptions>) -> ExecutorResult<()> {
    if options
        .and_then(|options| options.signal)
        .is_some_and(|signal| signal.is_cancelled())
    {
        Err(abort_error())
    } else {
        Ok(())
    }
}

pub(crate) fn browser_unsupported() -> garcon_interface::domain_error::DomainError {
    let message = "Executor browser service is unavailable";
    garcon_interface::domain_error::DomainError::new(
        garcon_contract::error_codes::ErrorCode::BROWSER_UNSUPPORTED,
        message,
        501,
        false,
    )
    .with_cause(Box::new(unsupported(message)))
}

fn unsupported(message: impl Into<String>) -> AgentCallError {
    AgentCallError::with_code(
        AgentDeliveryOutcome::NotDispatched,
        message,
        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
    )
}

struct RemoteProjects(Rc<RemoteSessions>);

impl RemoteProjects {
    async fn call(
        &self,
        method: RpcMethod,
        request: impl Serialize,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<Opaque>> {
        self.0
            .call("", method, encode(request)?, options.into())
            .await
    }
}

#[async_trait(?Send)]
impl ExecutionProjectService for RemoteProjects {
    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        let signal = options.as_ref().and_then(|options| options.signal.as_ref());
        if let Some(signal) = signal {
            signal.throw_if_aborted()?;
        }
        let reply = self
            .call(
                RpcMethod::ProjectsTicketProjectDefault,
                request,
                options.as_ref().map(ExecutorCallOptions::token_options),
            )
            .await
            .map_err(|error| {
                signal
                    .and_then(AbortSignal::reason)
                    .map_or(error, Into::into)
            })?;
        Ok(parse_ticket_project_default(
            reply.as_deref().unwrap_or(&Value::Null),
        )?)
    }

    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        let reply = self
            .call(RpcMethod::ProjectsInspect, request, options)
            .await?;
        decode(reply.as_ref())
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        let reply = self
            .call(RpcMethod::ProjectsResolveFileMentions, request, options)
            .await?;
        decode(reply.as_ref())
    }
}

#[cfg(test)]
mod tests;
