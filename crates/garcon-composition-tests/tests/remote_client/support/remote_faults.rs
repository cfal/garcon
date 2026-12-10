#![expect(
    dead_code,
    reason = "each counterpart uses a different subset of the fixture"
)]

pub mod cli;
mod native_provider;
mod provider;
mod restart_listener;
pub mod turns;
mod watchdog;

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_base::{
    executor_connection_url::create_executor_secret,
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::executors::ExecutorBulkAvailability;
use garcon_executor::testing::{WorkerFixture, WorkerFixtureRelayOptions};
use garcon_interface::{
    execution_runtime::ExecutorAvailability, integration::AgentIntegration,
    resources::AgentResourceScope,
};
use garcon_js::json::parse_transcript_envelope as parse;
use garcon_link::{
    link_handshake::LinkRole,
    message_session::{MessageSession, SessionFaults},
    rpc_lane::RpcLane,
    session_transport::SessionTransport,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    executor_manager_ports::{
        BindReverseRequests, CreateRemoteExecutor, ManagedRemoteExecutor, RemoteExecutorFactory,
    },
    remote_client::{
        AfterInitialize, RemoteExecutorClientFactory, test_client_with_grace,
        test_client_with_initialization_barrier,
    },
};
use serde_json::Value;
use tokio::{
    sync::{Notify, mpsc, oneshot},
    task::LocalSet,
};

pub use native_provider::{NativeProvider, ResumePause, StartPause, assistant_row};
pub use provider::{
    AGENT, Provider, assert_unknown, cancelled, chat, context, context_for_chat, resume, session,
    start, unbound_context,
};
use restart_listener::RestartListener;
use watchdog::enter;
pub use watchdog::{mark, run_guarded};

const ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub const LIMIT: Duration = Duration::from_secs(120);

pub struct FrozenTime {
    _until_drop: oneshot::Sender<()>,
}

impl FrozenTime {
    pub fn new() -> Self {
        tokio::time::pause();
        let (until_drop, dropped) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _ = dropped.blocking_recv();
        });
        Self {
            _until_drop: until_drop,
        }
    }
}

impl Drop for FrozenTime {
    fn drop(&mut self) {
        tokio::time::resume();
    }
}

type ConfigureChildEnvironment = fn(&str, &mut Vec<(OsString, OsString)>);

#[derive(Clone, Copy)]
pub struct FixtureLimits {
    pub timeout: Duration,
    pub reconnect_grace_ms: Option<u64>,
    pub relay: WorkerFixtureRelayOptions,
    pub configure_child_environment: Option<ConfigureChildEnvironment>,
    pub restartable_listener: bool,
}

impl Default for FixtureLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::ZERO,
            reconnect_grace_ms: None,
            relay: WorkerFixtureRelayOptions::default(),
            configure_child_environment: None,
            restartable_listener: false,
        }
    }
}

pub struct Fixture {
    pub client: Rc<dyn ManagedRemoteExecutor>,
    pub controller: Rc<WebSocketLink>,
    pub worker_link: Rc<WebSocketLink>,
    pub provider: Rc<Provider>,
    pub project: String,
    pub from_worker: Wire,
    pub from_controller: Wire,
    pub setup_errors: Rc<RefCell<Vec<String>>>,
    worker: WorkerFixture,
    secret: String,
    listener_address: String,
    restart_listener: Option<RestartListener>,
    controller_dials: bool,
    _project: tempfile::TempDir,
}

impl Fixture {
    async fn start<T>(
        controller_dials: bool,
        limits: FixtureLimits,
        bind_reverse_requests: BindReverseRequests,
        logger: Rc<dyn Logger>,
        after_initialize: Option<AfterInitialize>,
        customize: impl FnOnce(AgentResourceScope, &mut AgentIntegration) -> T,
    ) -> (Self, T) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp
            .path()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let secret = create_executor_secret().unwrap();
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
        options.executor_id = Some(ID.into());
        options.no_tls = true;
        options.redial_delays_ms = Some(vec![25]);
        let from_controller = Wire::new();
        from_controller.install(&mut options);
        let controller = WebSocketLink::new(options).unwrap();
        from_controller.watch_link(&controller);
        let setup_errors = Rc::new(RefCell::new(Vec::new()));
        let client_options = CreateRemoteExecutor {
            executor_id: ID.into(),
            link: controller.clone(),
            previous_inventory: None,
            report_setup_error: Rc::new({
                let setup_errors = setup_errors.clone();
                move |error| {
                    setup_errors.borrow_mut().push(error.to_owned());
                    eprintln!("fixture setup: {error}");
                }
            }),
            bind_reverse_requests,
            logger,
        };
        mark("creating the remote client");
        let client = match (after_initialize, limits.reconnect_grace_ms) {
            (Some(barrier), None) => {
                test_client_with_initialization_barrier(client_options, barrier)
            }
            (None, Some(ms)) => test_client_with_grace(client_options, ms),
            (None, None) => RemoteExecutorClientFactory.create(client_options),
            (Some(_), Some(_)) => unreachable!("the fixture configures only one test hook"),
        }
        .unwrap();
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret.clone());
        options.no_tls = true;
        options.redial_delays_ms = Some(vec![25]);
        let from_worker = Wire::new();
        from_worker.install(&mut options);
        let worker_link = WebSocketLink::new(options).unwrap();
        from_worker.watch_link(&worker_link);
        let mut provider = None;
        let mut data = None;
        let mut environment: Vec<_> = ["PATH", "SystemRoot"]
            .into_iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (name.into(), value)))
            .collect();
        if let Some(configure) = limits.configure_child_environment {
            configure(&project, &mut environment);
        }
        mark("building the worker");
        let worker = WorkerFixture::start(
            worker_link.clone(),
            ID,
            &project,
            environment.into(),
            AGENT,
            limits.relay,
            |host| {
                let scope = host.scope.clone();
                let native = Rc::new(Provider::new(host));
                provider = Some(native.clone());
                let mut integration = native.integration();
                data = Some(customize(scope, &mut integration));
                integration
            },
        )
        .unwrap();
        mark("listening and dialing");
        let (listener, dialer) = if controller_dials {
            (&worker_link, &controller)
        } else {
            (&controller, &worker_link)
        };
        let address = listener.listen(0, "0.0.0.0", None).await.unwrap();
        let (address, restart_listener) = if limits.restartable_listener {
            let (address, relay) = RestartListener::start(&address).await;
            (address, Some(relay))
        } else {
            (address, None)
        };
        dialer.dial(&address).unwrap();
        let fixture = Self {
            client,
            controller,
            worker_link,
            provider: provider.unwrap(),
            project,
            from_worker,
            from_controller,
            setup_errors,
            worker,
            secret,
            listener_address: address,
            restart_listener,
            controller_dials,
            _project: temp,
        };
        (fixture, data.unwrap())
    }

    pub async fn ready_after(&self, prior: Option<&str>) {
        self.wait_for_ready(prior, true).await;
    }

    pub async fn primary_ready_after(&self, prior: &str) {
        self.wait_for_ready(Some(prior), false).await;
    }

    async fn wait_for_ready(&self, prior: Option<&str>, include_bulk: bool) {
        let changed = Rc::new(Notify::new());
        let _availability = Subscription::new(self.client.on_availability_changed(Rc::new({
            let changed = changed.clone();
            move |_| changed.notify_one()
        })));
        let _session = self
            .controller
            .on_session(Rc::new({
                let changed = changed.clone();
                move |_| {
                    changed.notify_one();
                    Ok(())
                }
            }))
            .unwrap();
        let _bulk = include_bulk.then(|| {
            self.client.on_bulk_changed(Rc::new({
                let changed = changed.clone();
                move |_| changed.notify_one()
            }))
        });
        loop {
            let step = if !self
                .controller
                .current()
                .is_some_and(|transport| Some(transport.id.as_str()) != prior)
            {
                "waiting for the expected primary session"
            } else if self.client.availability() != ExecutorAvailability::Ready {
                "waiting for primary readiness"
            } else if include_bulk
                && self.client.bulk_status().availability != ExecutorBulkAvailability::Ready
            {
                "waiting for bulk readiness"
            } else {
                break;
            };
            mark(step);
            changed.notified().await;
        }
    }

    pub async fn integration(&self) -> Rc<AgentIntegration> {
        self.client
            .get_agent_integration(AGENT, None)
            .await
            .unwrap()
    }

    pub async fn hold_primary_replacement(&self) -> (String, Frame) {
        let old = self.controller.current().unwrap();
        let mut holding = self.from_worker.hold("result", "executor.describe");
        old.close(None);
        let replacement = holding.recv().await.unwrap();
        assert_ne!(old.id, replacement.session.id);
        assert_eq!(
            self.client.availability(),
            ExecutorAvailability::Reconnecting
        );
        (old.id.clone(), replacement)
    }

    pub async fn round_trip(&self) {
        mark("waiting for the primary running-sessions round trip");
        self.integration()
            .await
            .execution
            .running_sessions(None)
            .await
            .unwrap();
    }

    pub async fn start_cli_gateway(&self) -> garcon_ipc::Endpoint {
        self.worker.start_cli_gateway(&self.project).await.unwrap()
    }

    pub fn journal_size(&self) -> usize {
        self.worker.journal_size()
    }

    pub fn running_journaled_calls(&self) -> usize {
        self.worker.running_journaled_calls()
    }

    pub fn relay_binding_count(&self) -> usize {
        self.worker.relay_binding_count()
    }

    pub fn hold_redials(&self) -> impl Drop + '_ {
        self.restart_listener.as_ref().unwrap().hold()
    }

    pub async fn stop_worker_for_restart(&self) {
        mark("stopping the old worker before replacement");
        if self.controller_dials {
            self.restart_listener.as_ref().unwrap().pause();
        }
        self.worker_link.dispose().await;
    }

    pub async fn start_replacement_worker(
        &self,
        configure: impl FnOnce(AgentResourceScope, &mut AgentIntegration),
    ) -> WorkerFixture {
        assert!(
            !self
                .worker_link
                .current()
                .is_some_and(|link| link.connected())
        );
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, self.secret.clone());
        options.no_tls = true;
        options.redial_delays_ms = Some(vec![25]);
        let link = WebSocketLink::new(options).unwrap();
        let worker = WorkerFixture::start(
            link.clone(),
            ID,
            &self.project,
            Vec::new().into(),
            AGENT,
            WorkerFixtureRelayOptions::default(),
            |host| {
                let scope = host.scope.clone();
                let provider = Rc::new(Provider::new(host));
                let mut integration = provider.integration();
                configure(scope, &mut integration);
                integration
            },
        )
        .unwrap();
        if self.controller_dials {
            mark("publishing the replacement worker listener through the relay");
            let address = link.listen(0, "0.0.0.0", None).await.unwrap();
            self.restart_listener.as_ref().unwrap().point_at(&address);
        } else {
            link.dial(&self.listener_address).unwrap();
        }
        worker
    }

    pub async fn restart_controller(&self) -> (Rc<dyn ManagedRemoteExecutor>, Rc<WebSocketLink>) {
        mark("disposing the controller link for a restart");
        if !self.controller_dials {
            self.restart_listener.as_ref().unwrap().pause();
        }
        self.controller.dispose().await;
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, self.secret.clone());
        options.executor_id = Some(ID.into());
        options.no_tls = true;
        let link = WebSocketLink::new(options).unwrap();
        let client = RemoteExecutorClientFactory
            .create(CreateRemoteExecutor {
                executor_id: ID.into(),
                link: link.clone(),
                previous_inventory: None,
                report_setup_error: Rc::new(|error| {
                    panic!("replacement controller setup: {error}")
                }),
                bind_reverse_requests: Rc::new(|_| {}),
                logger: default_logger(),
            })
            .unwrap();
        mark("dialing the replacement controller");
        if self.controller_dials {
            link.dial(&self.listener_address).unwrap();
        } else {
            let address = link.listen(0, "0.0.0.0", None).await.unwrap();
            self.restart_listener.as_ref().unwrap().point_at(&address);
        }
        let changed = Rc::new(Notify::new());
        let _off = Subscription::new(client.on_availability_changed(Rc::new({
            let changed = changed.clone();
            move |_| changed.notify_one()
        })));
        mark("waiting for the replacement controller to be ready");
        while client.availability() != ExecutorAvailability::Ready {
            changed.notified().await;
        }
        (client, link)
    }

    async fn dispose(self) {
        mark("disposing the remote client");
        self.client.dispose().await.unwrap();
        mark("disposing the worker");
        self.worker.dispose().await;
    }
}

pub async fn in_both_directions(mut test: impl AsyncFnMut(&Fixture)) {
    in_both_directions_with_provider(|_, _| (), async |fixture, ()| test(fixture).await).await;
}

pub async fn in_both_directions_with_provider<T>(
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    in_both_directions_with_grace(None, configure, test).await;
}

pub async fn in_both_directions_with_restarts<T>(
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    in_both_directions_with_limits(
        FixtureLimits {
            restartable_listener: true,
            ..Default::default()
        },
        configure,
        test,
    )
    .await;
}

pub async fn in_both_directions_with_grace<T>(
    grace_ms: Option<u64>,
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    in_both_directions_with_limits(
        FixtureLimits {
            reconnect_grace_ms: grace_ms,
            relay: WorkerFixtureRelayOptions {
                grace_ms,
                ..Default::default()
            },
            ..Default::default()
        },
        configure,
        test,
    )
    .await;
}

pub async fn in_both_directions_with_limits<T>(
    limits: FixtureLimits,
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    run_both_directions(limits, Rc::new(|_| {}), default_logger(), configure, test).await;
}

pub async fn in_both_directions_with_reverse_requests(
    bind: BindReverseRequests,
    mut test: impl AsyncFnMut(&Fixture),
) {
    in_both_directions_with_ports(bind, |_, _| (), async |fixture, ()| test(fixture).await).await;
}

pub async fn in_both_directions_with_ports<T>(
    bind: BindReverseRequests,
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    run_both_directions(
        FixtureLimits::default(),
        bind,
        default_logger(),
        configure,
        test,
    )
    .await;
}

pub async fn in_both_directions_with_logger<T>(
    logger: Rc<dyn Logger>,
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    test: impl AsyncFnMut(&Fixture, T),
) {
    run_both_directions(
        FixtureLimits::default(),
        Rc::new(|_| {}),
        logger,
        configure,
        test,
    )
    .await;
}

fn default_logger() -> Rc<dyn Logger> {
    Rc::new(create_logger("remote-fault-test"))
}

async fn run_both_directions<T>(
    limits: FixtureLimits,
    bind: BindReverseRequests,
    logger: Rc<dyn Logger>,
    configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    mut test: impl AsyncFnMut(&Fixture, T),
) {
    run_from_dial(
        limits,
        bind,
        logger,
        None,
        configure,
        async |fixture, data| {
            fixture.ready_after(None).await;
            watchdog::phase("body");
            test(fixture, data).await;
        },
    )
    .await;
}

pub async fn in_both_directions_from_dial(mut test: impl AsyncFnMut(&Fixture)) {
    run_from_dial(
        FixtureLimits::default(),
        Rc::new(|_| {}),
        default_logger(),
        None,
        |_, _| (),
        async |fixture, ()| {
            watchdog::phase("body");
            test(fixture).await;
        },
    )
    .await;
}

pub async fn in_both_directions_with_initialization_barrier(
    barrier: AfterInitialize,
    mut test: impl AsyncFnMut(&Fixture),
) {
    run_from_dial(
        FixtureLimits::default(),
        Rc::new(|_| {}),
        default_logger(),
        Some(barrier),
        |_, _| (),
        async |fixture, ()| {
            watchdog::phase("body");
            test(fixture).await;
        },
    )
    .await;
}

async fn run_from_dial<T>(
    limits: FixtureLimits,
    bind: BindReverseRequests,
    logger: Rc<dyn Logger>,
    after_initialize: Option<AfterInitialize>,
    mut configure: impl FnMut(AgentResourceScope, &mut AgentIntegration) -> T,
    mut test: impl AsyncFnMut(&Fixture, T),
) {
    let local = LocalSet::new();
    local
        .run_until(async {
            for controller_dials in [true, false] {
                enter(
                    format!(
                        "direction {} of 2 (controller dials: {controller_dials})",
                        usize::from(!controller_dials) + 1
                    ),
                    limits.timeout,
                );
                let (fixture, data) = Fixture::start(
                    controller_dials,
                    limits,
                    bind.clone(),
                    logger.clone(),
                    after_initialize.clone(),
                    &mut configure,
                )
                .await;
                test(&fixture, data).await;
                watchdog::phase("dispose");
                fixture.dispose().await;
            }
        })
        .await;
    watchdog::teardown();
    mark("dropping the LocalSet");
    drop(local);
}

type Rule = Box<dyn Fn(&Frame) -> Option<Action>>;

#[derive(Clone, Copy)]
enum Action {
    Hold,
    Disconnect,
}

pub struct Frames {
    kind: &'static str,
    method: &'static str,
    receive: mpsc::UnboundedReceiver<Frame>,
}

impl Frames {
    pub async fn recv(&mut self) -> Option<Frame> {
        mark(format!(
            "waiting for a '{}' frame for '{}'",
            self.kind, self.method
        ));
        self.receive.recv().await
    }

    pub fn try_recv(&mut self) -> Result<Frame, mpsc::error::TryRecvError> {
        self.receive.try_recv()
    }
}

pub struct Frame {
    pub session: Rc<SessionTransport>,
    pub body: Value,
    pub method: String,
    encoded: String,
    faults: Rc<WireFaults>,
}

impl Frame {
    pub fn release(self) {
        self.faults.resend(&self.session.channel, self.encoded);
    }

    pub fn replay_on(self, replacement: &SessionTransport) {
        self.faults.resend(&replacement.channel, self.encoded);
    }

    pub fn release_edited(self, edit: impl FnOnce(&mut Value)) {
        let mut body = self.body;
        edit(&mut body);
        self.faults
            .resend(&self.session.channel, serde_json::to_string(&body).unwrap());
    }
}

type FramePredicate = Rc<dyn Fn(&str) -> bool>;
type RequestMethods = Rc<RefCell<HashMap<String, String>>>;

struct WireSession {
    transport: Weak<SessionTransport>,
    methods: RequestMethods,
}

#[derive(Default)]
pub struct WireFaults {
    me: RefCell<Weak<WireFaults>>,
    rules: RefCell<Vec<Rule>>,
    sessions: RefCell<Vec<WireSession>>,
    passing: RefCell<Vec<(*const MessageSession, String)>>,
    admissions: RefCell<Vec<(*const MessageSession, FramePredicate)>>,
}

impl WireFaults {
    fn new() -> Rc<Self> {
        let faults = Rc::new(Self::default());
        faults.me.replace(Rc::downgrade(&faults));
        faults
    }

    pub fn refuse_admission_once(
        &self,
        channel: &Rc<MessageSession>,
        refuse: impl Fn(&str) -> bool + 'static,
    ) {
        self.admissions
            .borrow_mut()
            .push((Rc::as_ptr(channel), Rc::new(refuse)));
    }

    fn resend(&self, channel: &Rc<MessageSession>, body: String) {
        self.passing
            .borrow_mut()
            .push((Rc::as_ptr(channel), body.clone()));
        channel.send(body).unwrap();
    }

    fn transport(
        &self,
        session: &MessageSession,
    ) -> Option<(Rc<SessionTransport>, RequestMethods)> {
        self.sessions.borrow().iter().find_map(|entry| {
            let transport = entry.transport.upgrade()?;
            std::ptr::eq(Rc::as_ptr(&transport.channel), session)
                .then(|| (transport, entry.methods.clone()))
        })
    }
}

impl SessionFaults for WireFaults {
    fn intercepts_send(&self, session: &MessageSession, body: &str) -> bool {
        {
            let mut passing = self.passing.borrow_mut();
            if let Some(index) = passing
                .iter()
                .position(|(channel, held)| std::ptr::eq(*channel, session) && held == body)
            {
                passing.remove(index);
                return false;
            }
        }
        let Some((session, methods)) = self.transport(session) else {
            return false;
        };
        let Ok(value) = parse(body) else {
            return false;
        };
        let method = match value["type"].as_str() {
            Some("request") => value["method"].as_str().unwrap().into(),
            Some("result" | "error") => methods
                .borrow_mut()
                .remove(value["id"].as_str().unwrap())
                .unwrap_or_default(),
            Some("producer") => value["notification"]["event"]["type"]
                .as_str()
                .unwrap()
                .into(),
            _ => String::new(),
        };
        let frame = Frame {
            session,
            body: value,
            method,
            encoded: body.into(),
            faults: self.me.borrow().upgrade().unwrap(),
        };
        let action = self.rules.borrow().iter().find_map(|rule| rule(&frame));
        match action {
            Some(Action::Hold) => true,
            Some(Action::Disconnect) => {
                tokio::task::spawn_local(async move { frame.session.close(None) });
                true
            }
            None => false,
        }
    }

    fn refuses_admission(&self, session: &MessageSession, body: &str) -> bool {
        let mut admissions = self.admissions.borrow_mut();
        let Some(index) = admissions
            .iter()
            .position(|(channel, refuse)| std::ptr::eq(*channel, session) && refuse(body))
        else {
            return false;
        };
        admissions.remove(index);
        true
    }
}

pub struct Wire {
    faults: Rc<WireFaults>,
    links: RefCell<Vec<Subscription>>,
    sessions: Rc<RefCell<Vec<Subscription>>>,
}

impl Wire {
    pub fn new() -> Self {
        Self {
            faults: WireFaults::new(),
            links: RefCell::default(),
            sessions: Rc::default(),
        }
    }

    pub fn install(&self, options: &mut WebSocketLinkOptions) {
        options.session_faults = Some(self.faults.clone());
    }

    pub fn watch_link(&self, link: &WebSocketLink) {
        let setup = Rc::new({
            let faults = Rc::downgrade(&self.faults);
            let sessions = self.sessions.clone();
            move |session: Rc<SessionTransport>| {
                let methods = Rc::new(RefCell::new(HashMap::<String, String>::new()));
                sessions.borrow_mut().push(session.on_message(Rc::new({
                    let methods = methods.clone();
                    move |body| {
                        let Ok(frame) = parse(body) else {
                            return Ok(());
                        };
                        if frame["type"] == "request" {
                            methods.borrow_mut().insert(
                                frame["id"].as_str().unwrap().into(),
                                frame["method"].as_str().unwrap().into(),
                            );
                        }
                        Ok(())
                    }
                })));
                if let Some(faults) = faults.upgrade() {
                    faults.sessions.borrow_mut().push(WireSession {
                        transport: Rc::downgrade(&session),
                        methods,
                    });
                }
                Ok(())
            }
        });
        self.links.borrow_mut().extend([
            link.on_session(setup.clone()).unwrap(),
            link.on_bulk_session(setup).unwrap(),
        ]);
    }

    pub fn faults(&self) -> Rc<WireFaults> {
        self.faults.clone()
    }

    pub fn refuse_admission_once(
        &self,
        channel: &Rc<MessageSession>,
        refuse: impl Fn(&str) -> bool + 'static,
    ) {
        self.faults.refuse_admission_once(channel, refuse);
    }

    pub fn observe(&self, kind: &'static str, method: &'static str) -> Frames {
        self.watch(None, kind, method, usize::MAX, None)
    }

    pub fn hold(&self, kind: &'static str, method: &'static str) -> Frames {
        self.watch(Some(Action::Hold), kind, method, usize::MAX, None)
    }

    pub fn hold_bulk(&self, kind: &'static str, method: &'static str) -> Frames {
        self.watch(
            Some(Action::Hold),
            kind,
            method,
            usize::MAX,
            Some(RpcLane::Bulk),
        )
    }

    pub fn disconnect_once(&self, kind: &'static str, method: &'static str) -> Frames {
        self.disconnect(kind, method, 1)
    }

    pub fn disconnect(&self, kind: &'static str, method: &'static str, times: usize) -> Frames {
        self.watch(Some(Action::Disconnect), kind, method, times, None)
    }

    fn watch(
        &self,
        action: Option<Action>,
        kind: &'static str,
        method: &'static str,
        times: usize,
        lane: Option<RpcLane>,
    ) -> Frames {
        let (send, receive) = mpsc::unbounded_channel();
        let remaining = std::cell::Cell::new(times);
        self.faults.rules.borrow_mut().push(Box::new(move |frame| {
            if frame.body["type"] != kind
                || frame.method != method
                || remaining.get() == 0
                || lane.is_some_and(|lane| frame.session.lane != lane)
            {
                return None;
            }
            send.send(Frame {
                session: frame.session.clone(),
                body: frame.body.clone(),
                method: frame.method.clone(),
                encoded: frame.encoded.clone(),
                faults: frame.faults.clone(),
            })
            .ok()?;
            remaining.set(remaining.get() - 1);
            action
        }));
        Frames {
            kind,
            method,
            receive,
        }
    }
}
