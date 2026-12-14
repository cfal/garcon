use std::{
    cell::{Cell, RefCell},
    error::Error,
    ffi::OsStr,
    io,
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::Duration,
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{signal_group, signal_process};
use garcon_agents_common::lifecycle::process_group::ProcessGroupChild;
use garcon_agents_common::lifecycle::stdout_frame::{StdoutFrameTooLarge, append_stdout_frame};
use garcon_agents_common::lifecycle::{
    process_control::{TerminationSignal, terminate_gracefully},
    process_exit_fence::PreviousProcessNotExited,
};
use garcon_agents_common::spawn_failure::spawn_failure_in_async;
use garcon_base::{
    errors::{NamedError, SharedDiagnosticError},
    listener_set::ListenerSet,
    log::{Logger, create_logger},
    panic_containment::{
        PanicReport, contain_future, contain_sync, defer,
        test_fault::{self, Reached},
    },
    performance_clock::performance_now_ms,
    subscription::Subscription,
};
use garcon_interface::{
    diagnostics::error_metadata,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    resources::ExecutorResult,
};
use garcon_js::{
    Number,
    json::{Opaque, as_number, from_str, stringify},
    math_round, trim,
};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot, watch},
    task::AbortHandle,
    time::Instant,
};

use super::{
    cli::{CodexCommandSource, IncompatibleCodex, ResolvedCodexCli, assert_compatible_codex},
    config_overrides::append_codex_config_args,
    protocol::{
        JsonRpcId, JsonRpcNotification, JsonRpcServerRequest, ThreadItemsListResponse,
        ThreadTurnsListResponse, parse_thread_items_list_response,
        parse_thread_turns_list_response,
    },
};

#[cfg(all(test, unix))]
mod process_tests;

pub const CODEX_STEER_ACKNOWLEDGEMENT_TIMEOUT: Duration = Duration::from_secs(15);
const LOG_SCOPE: &str = "codex-app-server";
const STDOUT_READER_SITE: &str = "codex.app_server.stdout_reader";
const STDOUT_LINE_SITE: &str = "codex.app_server.stdout_line";
const MAX_STDOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;
const STDERR_LINE_SITE: &str = "codex.app_server.stderr_line";
const EXIT_SITE: &str = "codex.app_server.exit";
const START_SITE: &str = "codex.app_server.start";
const SHUTDOWN_SITE: &str = "codex.app_server.shutdown";
const REAP_SITE: &str = "codex.app_server.reap";
const EXIT_OBSERVATION_LOST: &str = "Codex app-server exit observation was lost";

pub(crate) type CodexCliResolver = Rc<
    dyn Fn(&IndexMap<String, String>) -> LocalBoxFuture<'static, ExecutorResult<ResolvedCodexCli>>,
>;
pub type CodexAppServerEventListener = dyn Fn(&CodexAppServerEvent) -> ExecutorResult<()>;
pub type CodexAppServerListener = Rc<CodexAppServerEventListener>;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct CodexAppServerRpcError {
    pub message: String,
    pub code: Number,
    pub data: Option<Opaque>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexDeliveryOutcome {
    NotSent,
    Unknown,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{safe_message}")]
pub struct CodexAppServerDeliveryError {
    pub outcome: CodexDeliveryOutcome,
    pub safe_message: &'static str,
    #[source]
    cause: Rc<dyn Error>,
}

impl CodexAppServerDeliveryError {
    fn new(outcome: CodexDeliveryOutcome, cause: Box<dyn Error>) -> Self {
        let safe_message = match outcome {
            CodexDeliveryOutcome::NotSent => "Codex steering input was not sent",
            CodexDeliveryOutcome::Unknown => "Codex steering outcome could not be confirmed",
        };
        Self {
            outcome,
            safe_message,
            cause: Rc::from(cause),
        }
    }
}

pub struct CodexSteerRequestOptions<'a> {
    pub prepare_delivery: LocalBoxFuture<'a, ExecutorResult<()>>,
    pub acknowledgement_timeout: Option<Duration>,
}

pub struct CodexAppServerClientOptions {
    pub proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
    pub env: IndexMap<String, String>,
    pub config: Option<Value>,
    pub model_catalog_path: Option<String>,
    pub resolve_cli: CodexCliResolver,
    pub client_version: Rc<dyn Fn() -> ExecutorResult<String>>,
    pub shutdown_grace: Duration,
    pub shutdown_terminate: Duration,
    pub shutdown_kill: Duration,
}

impl CodexAppServerClientOptions {
    pub fn new(resolve_cli: CodexCliResolver) -> Self {
        Self {
            proxy: Default::default(),
            env: IndexMap::new(),
            config: None,
            model_catalog_path: None,
            resolve_cli,
            client_version: Rc::new(|| Ok("0.1.0".to_owned())),
            shutdown_grace: Duration::from_secs(2),
            shutdown_terminate: Duration::from_secs(5),
            shutdown_kill: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodexAppServerMetric {
    Startup {
        duration_ms: f64,
        command_source: CodexCommandSource,
    },
    Request {
        duration_ms: f64,
        method: String,
        success: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodexAppServerEvent {
    Notification(JsonRpcNotification),
    ServerRequest(JsonRpcServerRequest),
    Warning(String),
    Stderr(String),
    Exit(CodexAppServerExit),
    Metric(CodexAppServerMetric),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexAppServerExit {
    Exited(i32),
    ObservationLost,
}

impl CodexAppServerExit {
    fn describe(self) -> String {
        match self {
            Self::Exited(code) => format!("Codex app-server exited with code {code}"),
            Self::ObservationLost => EXIT_OBSERVATION_LOST.to_owned(),
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
struct ClientMessage(String);

fn message(text: impl Into<String>) -> Box<dyn Error> {
    Box::new(ClientMessage(text.into()))
}

type SharedResult<T> = Result<T, Rc<dyn Error>>;
type SharedTask<T> = Shared<LocalBoxFuture<'static, SharedResult<T>>>;

struct PendingRequest {
    resolve: oneshot::Sender<ExecutorResult<Opaque>>,
    timeout: Option<AbortHandle>,
    delivery_outcome: Option<CodexDeliveryOutcome>,
}

enum WriterMessage {
    Frame {
        bytes: Vec<u8>,
        request: Option<u64>,
    },
    Close,
}

struct CodexAppServerProcess {
    #[cfg(unix)]
    pid: u32,
    stdin: mpsc::UnboundedSender<WriterMessage>,
    exited: watch::Receiver<Option<i32>>,
    #[cfg(windows)]
    signals: mpsc::UnboundedSender<TerminationSignal>,
}

impl CodexAppServerProcess {
    fn exit_observation_lost(&self) -> bool {
        self.exited.has_changed().is_err() && self.exited.borrow().is_none()
    }

    fn signal(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.exited.borrow().is_some() {
            return Ok(());
        }
        if self.exit_observation_lost() {
            return Err(io::Error::other(EXIT_OBSERVATION_LOST));
        }
        #[cfg(unix)]
        {
            let pid = i32::try_from(self.pid).map_err(io::Error::other)?;
            let result = match signal {
                TerminationSignal::Sigterm => signal_process(pid, signal),
                TerminationSignal::Sigkill => signal_group(pid, signal),
            };
            if let Err(error) = result
                && error.raw_os_error() != Some(libc::ESRCH)
            {
                return Err(error);
            }
        }
        #[cfg(windows)]
        let _ = self.signals.send(signal);
        Ok(())
    }

    async fn exit_by(&self, deadline: Instant) -> io::Result<Option<()>> {
        let mut exited = self.exited.clone();
        match tokio::time::timeout_at(deadline, exited.wait_for(Option::is_some)).await {
            Ok(Ok(_)) => Ok(Some(())),
            Ok(Err(_)) => Err(io::Error::other(EXIT_OBSERVATION_LOST)),
            Err(_) => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_client() -> CodexAppServerClient {
        CodexAppServerClient::new(CodexAppServerClientOptions::new(Rc::new(|_| {
            async { Err(message("unused")) }.boxed_local()
        })))
    }

    fn recorder(
        client: &CodexAppServerClient,
        panic_on: &'static str,
    ) -> (Subscription, Rc<RefCell<Vec<String>>>) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let subscription = client.on_event(Rc::new({
            let seen = seen.clone();
            move |event| {
                let text = match event {
                    CodexAppServerEvent::Notification(notification) => notification.method.clone(),
                    CodexAppServerEvent::Stderr(line) => line.clone(),
                    _ => return Ok(()),
                };
                assert_ne!(text, panic_on, "planted listener panic");
                seen.borrow_mut().push(text);
                Ok(())
            }
        }));
        (subscription, seen)
    }

    #[tokio::test]
    async fn a_panicking_stdout_line_is_contained_and_the_next_line_is_handled() {
        let client = idle_client();
        let (_subscription, seen) = recorder(&client, "first");
        let stdout: &[u8] = b"{\"method\":\"first\"}\n{\"method\":\"second\"}\n";
        client
            .read_stdout(stdout, 0, MAX_STDOUT_FRAME_BYTES)
            .await
            .unwrap();
        assert_eq!(*seen.borrow(), ["second"]);
        let _fault = test_fault::arm_once(STDOUT_LINE_SITE);
        let stdout: &[u8] = b"{\"method\":\"third\"}\n{\"method\":\"fourth\"}\n";
        client
            .read_stdout(stdout, 0, MAX_STDOUT_FRAME_BYTES)
            .await
            .unwrap();
        assert_eq!(*seen.borrow(), ["second", "fourth"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_stdout_fails_pending_calls_and_reaps_the_process() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let client = idle_client();
                let (_notification, seen) = recorder(&client, "not emitted");
                let exited = Rc::new(Cell::new(None));
                let _exit = client.on_event(Rc::new({
                    let exited = exited.clone();
                    move |event| {
                        if let CodexAppServerEvent::Exit(code) = event {
                            exited.set(Some(*code));
                        }
                        Ok(())
                    }
                }));
                let frame = r#"{"method":"within_limit"}"#;
                let output = format!("{frame}\n{}", "x".repeat(frame.len() + 1));
                let script = format!(
                    "process.stdout.write({}); await Bun.stdin.text();",
                    json!(output)
                );
                client
                    .spawn_with_stdout_cap("bun", &["-e".into(), script], frame.len()).await
                    .unwrap();
                let process = client.0.state.borrow().process.clone().unwrap();
                let request = client.pending_request(1, "thread/start", None, None);

                let error = tokio::time::timeout(Duration::from_secs(5), request)
                    .await
                    .unwrap_or_else(|_| panic!(
                        "Codex app-server did not fail the pending call after {} oversized frame bytes without LF",
                        frame.len() + 1
                    ))
                    .unwrap()
                    .unwrap_err();
                let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
                let message = "Codex app-server emitted an oversized JSON frame";
                assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
                assert_eq!(error.message, message);
                assert!(!error.retryable);
                assert_eq!(*seen.borrow(), ["within_limit"]);
                process
                    .exit_by(Instant::now() + Duration::from_secs(5))
                    .await
                    .unwrap()
                    .expect("Codex app-server was not reaped after stdout overflow");
                assert_eq!(client.exit_message(exited.get().unwrap()), message);
                assert!(client.0.state.borrow().process.is_none());
                assert_eq!(client.connect().await.unwrap_err().to_string(), message);
            })
            .await;
    }

    #[tokio::test]
    async fn a_lost_exit_observer_is_not_a_reaped_process() {
        let (exit, exited) = watch::channel(None);
        drop(exit);
        let process = CodexAppServerProcess {
            #[cfg(unix)]
            pid: u32::MAX,
            stdin: mpsc::unbounded_channel().0,
            exited,
            #[cfg(windows)]
            signals: mpsc::unbounded_channel().0,
        };
        assert_eq!(
            process
                .exit_by(Instant::now() + Duration::from_secs(1))
                .await
                .unwrap_err()
                .to_string(),
            EXIT_OBSERVATION_LOST
        );
        assert_eq!(
            process
                .signal(TerminationSignal::Sigkill)
                .unwrap_err()
                .to_string(),
            EXIT_OBSERVATION_LOST
        );
        let client = idle_client();
        let process = Rc::new(process);
        client.0.state.borrow_mut().process = Some(process.clone());
        assert_eq!(
            client.connect().await.unwrap_err().to_string(),
            EXIT_OBSERVATION_LOST
        );
        assert_eq!(
            client
                .notify("initialized", None::<&Value>)
                .unwrap_err()
                .to_string(),
            EXIT_OBSERVATION_LOST
        );
        assert_eq!(
            client
                .shutdown_process(&process)
                .await
                .unwrap_err()
                .to_string(),
            EXIT_OBSERVATION_LOST
        );

        let (exit, exited) = watch::channel(None);
        exit.send(Some(0)).unwrap();
        drop(exit);
        let reaped = CodexAppServerProcess {
            #[cfg(unix)]
            pid: u32::MAX,
            stdin: mpsc::unbounded_channel().0,
            exited,
            #[cfg(windows)]
            signals: mpsc::unbounded_channel().0,
        };
        assert!(
            reaped
                .exit_by(Instant::now() + Duration::from_secs(1))
                .await
                .unwrap()
                .is_some()
        );
        reaped.signal(TerminationSignal::Sigkill).unwrap();
        idle_client().shutdown_process(&reaped).await.unwrap();
    }

    #[tokio::test]
    async fn app_server_exit_sweeps_descendants() {
        use garcon_test_doubles::process_tree::TreeProbe;
        let Some(probe) =
            TreeProbe::bind("app_server::client::tests::app_server_exit_sweeps_descendants").await
        else {
            return;
        };
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(Duration::from_secs(20), async {
                let mut options = CodexAppServerClientOptions::new(Rc::new(|_| {
                    async { Err(message("unused")) }.boxed_local()
                }));
                options.env.extend(probe.environment());
                let client = CodexAppServerClient::new(options);
                client
                    .spawn(
                        std::env::current_exe().unwrap().to_str().unwrap(),
                        &probe.args(),
                    )
                    .await
                    .unwrap();
                let process = client.0.state.borrow().process.clone().unwrap();
                let mut exited = process.exited.clone();
                let descendant = probe.release_leader().await;
                assert_eq!(*exited.wait_for(Option::is_some).await.unwrap(), Some(0));
                descendant.assert_swept().await;
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reaper_observes_a_real_exit_or_reports_loss_on_a_live_child() {
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(Duration::from_secs(10), async {
                #[cfg(unix)]
                let (binary, exit, wait) =
                    ("sh", &["-c", "exit 23"][..], &["-c", "read ignored"][..]);
                #[cfg(windows)]
                let (binary, exit, wait) = (
                    "cmd.exe",
                    &["/D", "/C", "exit 23"][..],
                    &["/D", "/Q", "/K"][..],
                );
                let args =
                    |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
                let control = idle_client();
                control.spawn(binary, &args(exit)).await.unwrap();
                let process = control.0.state.borrow().process.clone().unwrap();
                let mut exited = process.exited.clone();
                assert_eq!(*exited.wait_for(Option::is_some).await.unwrap(), Some(23));
                control.shutdown().await.unwrap();

                let client = idle_client();
                let mut reap = test_fault::hold(REAP_SITE, binary);
                client.spawn(binary, &args(wait)).await.unwrap();
                let process = client.0.state.borrow().process.clone().unwrap();
                reap.entered().await;
                assert!(process.exited.has_changed().is_ok());
                reap.release_failing();
                assert_eq!(
                    process
                        .exit_by(Instant::now() + Duration::from_secs(5))
                        .await
                        .unwrap_err()
                        .to_string(),
                    EXIT_OBSERVATION_LOST
                );
                process.stdin.closed().await;
                assert_eq!(
                    client.shutdown().await.unwrap_err().to_string(),
                    EXIT_OBSERVATION_LOST
                );
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failed_shutdown_fails_every_concurrent_and_later_caller() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let client = idle_client();
                client.on_event_with_client(|_, _| Ok(()));
                let (exit, exited) = watch::channel(None);
                drop(exit);
                client.0.state.borrow_mut().process = Some(Rc::new(CodexAppServerProcess {
                    #[cfg(unix)]
                    pid: u32::MAX,
                    stdin: mpsc::unbounded_channel().0,
                    exited,
                    #[cfg(windows)]
                    signals: mpsc::unbounded_channel().0,
                }));
                let first = client.begin_shutdown();
                let concurrent = client.begin_shutdown();
                let (first, concurrent) = futures::join!(first, concurrent);
                let later = client.shutdown().await;
                for result in [first, concurrent, later] {
                    assert_eq!(result.unwrap_err().to_string(), EXIT_OBSERVATION_LOST);
                }
                assert!(client.0.state.borrow().owned.is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn exit_preserves_stdout_failure_for_a_request_preparing_delivery() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let client = idle_client();
                let (_exit, exited) = watch::channel(None);
                let (stdin, mut writes) = mpsc::unbounded_channel();
                client.0.state.borrow_mut().process = Some(Rc::new(CodexAppServerProcess {
                    #[cfg(unix)]
                    pid: u32::MAX,
                    stdin,
                    exited,
                    #[cfg(windows)]
                    signals: mpsc::unbounded_channel().0,
                }));
                let (prepared, preparing) = oneshot::channel();
                let params = json!({});
                let mut request = std::pin::pin!(
                    client.send_strict_request(
                        "turn/steer",
                        &params,
                        CodexSteerRequestOptions {
                            prepare_delivery: async move {
                                preparing.await?;
                                Ok(())
                            }
                            .boxed_local(),
                            acknowledgement_timeout: None,
                        },
                    )
                );
                assert!(futures::poll!(&mut request).is_pending());
                assert!(client.0.state.borrow().pending.is_empty());
                client.fail_stdout(0, StdoutFrameTooLarge);
                prepared.send(()).unwrap();
                assert!(futures::poll!(&mut request).is_pending());
                assert!(matches!(
                    writes.try_recv().unwrap(),
                    WriterMessage::Frame { .. }
                ));
                client.watch_exit(0, CodexAppServerExit::Exited(1));
                let error = request.await.unwrap_err();
                let delivery = error.downcast_ref::<CodexAppServerDeliveryError>().unwrap();
                assert_eq!(delivery.outcome, CodexDeliveryOutcome::Unknown);
                let failure = delivery
                    .source()
                    .unwrap()
                    .downcast_ref::<AgentIntegrationError>();
                assert_eq!(
                    failure.map(|error| (error.code, error.message.as_str(), error.retryable)),
                    Some((
                        AgentIntegrationErrorCode::PROVIDER_FAILURE,
                        "Codex app-server emitted an oversized JSON frame",
                        false,
                    )),
                    "actual cause: {}",
                    delivery.source().unwrap()
                );
            })
            .await;
    }

    #[tokio::test]
    async fn a_panicking_exit_listener_does_not_skip_a_later_one() {
        let client = idle_client();
        let _first = client.on_event(Rc::new(|event| {
            assert!(
                !matches!(event, CodexAppServerEvent::Exit(_)),
                "planted exit listener panic"
            );
            Ok(())
        }));
        let seen = Rc::new(Cell::new(None));
        let _second = client.on_event(Rc::new({
            let seen = seen.clone();
            move |event| {
                if let CodexAppServerEvent::Exit(code) = event {
                    seen.set(Some(*code));
                }
                Ok(())
            }
        }));
        client.watch_exit(0, CodexAppServerExit::Exited(7));
        assert_eq!(seen.get(), Some(CodexAppServerExit::Exited(7)));
    }

    #[tokio::test]
    async fn a_panicking_stderr_line_is_contained_and_the_next_line_is_delivered() {
        let client = idle_client();
        let (_subscription, seen) = recorder(&client, "first");
        client.read_stderr(&b"first\nsecond\n"[..], 0).await;
        assert_eq!(*seen.borrow(), ["second"]);
        let _fault = test_fault::arm_once(STDERR_LINE_SITE);
        client.read_stderr(&b"third\nfourth\n"[..], 0).await;
        assert_eq!(*seen.borrow(), ["second", "fourth"]);
    }
}

#[derive(Default)]
struct ClientState {
    process: Option<Rc<CodexAppServerProcess>>,
    process_generation: u64,
    pending: IndexMap<u64, PendingRequest>,
    stdout_failure: Option<AgentIntegrationError>,
    exit_observation_lost: bool,
    ready: Option<SharedTask<Opaque>>,
    initialized: bool,
    shutdown: Option<SharedTask<()>>,
    shutdown_requested: bool,
    retire_on_exit: bool,
    owned: Vec<Subscription>,
}

impl ClientState {
    fn require_connectable(&self) -> ExecutorResult<()> {
        self.require_exit_observation()?;
        if self.shutdown_requested {
            return Err(message("Codex app-server client is shut down"));
        }
        if let Some(error) = &self.stdout_failure {
            return Err(error.clone().into());
        }
        Ok(())
    }

    fn require_writable(&self) -> ExecutorResult<()> {
        self.require_exit_observation()?;
        if self.shutdown_requested || self.shutdown.is_some() {
            return Err(stdin_unavailable());
        }
        Ok(())
    }

    fn require_exit_observation(&self) -> ExecutorResult<()> {
        if self.exit_observation_lost
            || self
                .process
                .as_ref()
                .is_some_and(|process| process.exit_observation_lost())
        {
            return Err(message(EXIT_OBSERVATION_LOST));
        }
        Ok(())
    }
}

struct Client {
    options: CodexAppServerClientOptions,
    next_id: Cell<u64>,
    listeners: ListenerSet<CodexAppServerEventListener>,
    state: RefCell<ClientState>,
}

#[derive(Clone)]
pub struct CodexAppServerClient(Rc<Client>);

impl CodexAppServerClient {
    pub(super) fn identity(&self) -> usize {
        Rc::as_ptr(&self.0).addr()
    }

    pub fn new(mut options: CodexAppServerClientOptions) -> Self {
        let mut env: IndexMap<_, _> = std::env::vars_os()
            .filter_map(|(key, value)| {
                Some((
                    key.into_string().ok()?,
                    value.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        env.extend(options.env);
        options.env = env;
        Self(Rc::new(Client {
            options,
            next_id: Cell::new(1),
            listeners: ListenerSet::default(),
            state: RefCell::new(ClientState::default()),
        }))
    }

    pub fn on_event(&self, listener: CodexAppServerListener) -> Subscription {
        self.0.listeners.subscribe(listener)
    }

    pub(crate) fn on_event_with_client(
        &self,
        listener: impl Fn(&Self, &CodexAppServerEvent) -> ExecutorResult<()> + 'static,
    ) {
        let client = Rc::downgrade(&self.0);
        let subscription = self.on_event(Rc::new(move |event| {
            if let Some(client) = client.upgrade() {
                listener(&Self(client), event)?;
            }
            Ok(())
        }));
        self.0.state.borrow_mut().owned.push(subscription);
    }

    pub(super) fn retire_on_confirmed_exit(&self) {
        self.0.state.borrow_mut().retire_on_exit = true;
    }

    pub async fn connect(&self) -> ExecutorResult<Opaque> {
        let ready = {
            let mut state = self.0.state.borrow_mut();
            state.require_connectable()?;
            if let Some(ready) = &state.ready {
                ready.clone()
            } else {
                let client = self.clone();
                let forget = defer({
                    let client = Rc::downgrade(&self.0);
                    move || {
                        if let Some(client) = client.upgrade()
                            && let Ok(mut state) = client.state.try_borrow_mut()
                        {
                            state.ready = None;
                        }
                    }
                });
                let ready = async move {
                    let result = contain_future(START_SITE, client.start())
                        .await
                        .map_or_else(
                            |report| Err(contained_failure(&report)),
                            |result| result.map_err(Rc::from),
                        );
                    if result.is_ok() {
                        forget.disarm();
                    } else if result
                        .as_ref()
                        .is_err_and(|error| error.is::<IncompatibleCodex>())
                    {
                        client.shutdown().await.map_err(Rc::from)?;
                    } else if client.0.state.borrow().process.is_some() {
                        client.stop_current_process().await.map_err(Rc::from)?;
                    }
                    result
                }
                .boxed_local()
                .shared();
                state.ready = Some(ready.clone());
                tokio::task::spawn_local(ready.clone());
                ready
            }
        };
        match ready.await {
            Ok(initialized) => {
                self.0.state.borrow().require_connectable()?;
                Ok(initialized)
            }
            Err(error) => {
                self.require_exit_observation()?;
                Err(shared_error(error))
            }
        }
    }

    pub(super) fn require_exit_observation(&self) -> ExecutorResult<()> {
        self.0.state.borrow().require_exit_observation()
    }

    pub async fn request(
        &self,
        method: &str,
        params: Option<&impl Serialize>,
        timeout: Option<Duration>,
    ) -> ExecutorResult<Opaque> {
        self.connect().await?;
        let started = performance_now_ms();
        let result = self.send_request(method, params, timeout).await;
        self.emit_request_metric(method, started, result.is_ok())?;
        self.require_exit_observation()?;
        result
    }

    pub fn notify(&self, method: &str, params: Option<&impl Serialize>) -> ExecutorResult<()> {
        self.write_frame(&NotificationFrame { method, params }, None)
    }

    pub fn respond(&self, id: &JsonRpcId, result: &impl Serialize) -> ExecutorResult<()> {
        #[derive(Serialize)]
        struct Response<'a, T> {
            id: &'a JsonRpcId,
            result: &'a T,
        }
        self.write_frame(&Response { id, result }, None)
    }

    pub fn reject(&self, id: &JsonRpcId, code: Number, text: &str) -> ExecutorResult<()> {
        #[derive(Serialize)]
        struct Response<'a> {
            id: &'a JsonRpcId,
            error: RpcFailure<'a>,
        }
        #[derive(Serialize)]
        struct RpcFailure<'a> {
            code: Number,
            message: &'a str,
        }
        self.write_frame(
            &Response {
                id,
                error: RpcFailure {
                    code,
                    message: text,
                },
            },
            None,
        )
    }

    pub async fn list_thread_turns(
        &self,
        params: &impl Serialize,
    ) -> ExecutorResult<ThreadTurnsListResponse> {
        let response = self
            .request("thread/turns/list", Some(params), None)
            .await?;
        Ok(parse_thread_turns_list_response(&response)?)
    }

    pub async fn list_thread_items(
        &self,
        params: &impl Serialize,
    ) -> ExecutorResult<ThreadItemsListResponse> {
        let response = self
            .request("thread/items/list", Some(params), None)
            .await?;
        Ok(parse_thread_items_list_response(&response)?)
    }

    pub async fn steer_turn(
        &self,
        params: &impl Serialize,
        options: Option<CodexSteerRequestOptions<'_>>,
    ) -> ExecutorResult<Opaque> {
        let Some(options) = options else {
            return self.request("turn/steer", Some(params), None).await;
        };
        self.connect().await?;
        let started = performance_now_ms();
        let result = self
            .send_strict_request("turn/steer", params, options)
            .await;
        self.emit_request_metric("turn/steer", started, result.is_ok())?;
        result
    }

    pub async fn shutdown(&self) -> ExecutorResult<()> {
        self.begin_shutdown().await
    }

    pub(crate) fn begin_shutdown(&self) -> impl Future<Output = ExecutorResult<()>> + use<> {
        let ready = {
            let mut state = self.0.state.borrow_mut();
            state.shutdown_requested = true;
            state.ready.take()
        };
        drop(ready);
        let task = self.stop_current_process();
        self.release_closed_wiring();
        task
    }

    fn stop_current_process(&self) -> impl Future<Output = ExecutorResult<()>> + use<> {
        let shutdown = {
            let mut state = self.0.state.borrow_mut();
            if let Some(existing) = &state.shutdown {
                Some(existing.clone())
            } else if let Some(proc) = state.process.clone() {
                let client = self.clone();
                let generation = state.process_generation;
                let release = defer({
                    let client = Rc::downgrade(&self.0);
                    move || {
                        if let Some(client) = client.upgrade() {
                            CodexAppServerClient(client).release_closed_wiring();
                        }
                    }
                });
                let task = contain_future(SHUTDOWN_SITE, async move {
                    let result = client.shutdown_process(&proc).await.map_err(Rc::from);
                    if result.is_ok() {
                        client.clear_confirmed_shutdown(generation);
                    }
                    test_fault::maybe_panic(SHUTDOWN_SITE);
                    drop(release);
                    result
                })
                .map(|contained| contained.unwrap_or_else(|report| Err(contained_failure(&report))))
                .boxed_local()
                .shared();
                state.shutdown = Some(task.clone());
                tokio::task::spawn_local(task.clone());
                Some(task)
            } else {
                None
            }
        };
        async move {
            match shutdown {
                Some(task) => task.await.map_err(shared_error),
                None => Ok(()),
            }
        }
    }

    fn clear_confirmed_shutdown(&self, generation: u64) {
        let confirmed = {
            let mut state = self.0.state.borrow_mut();
            if state.process_generation != generation {
                return;
            }
            if state.retire_on_exit {
                state.shutdown_requested = true;
            }
            (state.process.take(), state.shutdown.take())
        };
        drop(confirmed);
    }

    pub(crate) fn has_unconfirmed_exit(&self) -> bool {
        let state = self.0.state.borrow();
        state.process.as_ref().is_some_and(|process| {
            (state.shutdown_requested
                || state.shutdown.is_some()
                || process.exit_observation_lost())
                && process.exited.borrow().is_none()
        })
    }

    pub(super) fn closing_process(
        &self,
    ) -> Result<Option<impl Future<Output = ()> + use<>>, PreviousProcessNotExited> {
        if !self.has_unconfirmed_exit() {
            return Ok(None);
        }
        let state = self.0.state.borrow();
        state
            .require_exit_observation()
            .map_err(|_| PreviousProcessNotExited)?;
        let shutdown = state
            .shutdown
            .as_ref()
            .filter(|shutdown| shutdown.peek().is_none())
            .cloned()
            .ok_or(PreviousProcessNotExited)?;
        Ok(Some(async move {
            let _ = shutdown.await;
        }))
    }

    fn release_closed_wiring(&self) {
        if !self.0.state.borrow().shutdown_requested
            || (self.has_unconfirmed_exit() && self.require_exit_observation().is_ok())
        {
            return;
        }
        let Ok(mut state) = self.0.state.try_borrow_mut() else {
            return;
        };
        let owned = std::mem::take(&mut state.owned);
        drop(state);
        drop(owned);
    }

    async fn start(&self) -> ExecutorResult<Opaque> {
        let started = performance_now_ms();
        let options = &self.0.options;
        let resolved = (options.resolve_cli)(&options.env).await?;
        self.check_spawn()?;
        let mut args = vec!["app-server".into(), "--listen".into(), "stdio://".into()];
        append_codex_config_args(&mut args, options.config.as_ref())?;
        for flag in [
            "features.goals=false",
            "features.wake_on_agent_messages=false",
            "features.default_mode_request_user_input=true",
        ] {
            args.extend(["--config".into(), flag.into()]);
        }
        if let Some(path) = options
            .model_catalog_path
            .as_ref()
            .filter(|path| !path.is_empty())
        {
            args.extend([
                "--config".into(),
                format!("model_catalog_json={}", serde_json::to_string(path)?),
            ]);
        }
        self.spawn(&resolved.command, &args).await?;
        let initialization = json!({
            "clientInfo":{"name":"garcon","title":"Garcon","version":(options.client_version)()?},
            "capabilities":{"experimentalApi":true,"requestAttestation":false}
        });
        let initialized = self
            .send_request("initialize", Some(&initialization), None)
            .await?;
        self.require_exit_observation()?;
        assert_compatible_codex(initialized["userAgent"].as_str().unwrap_or_default())?;
        test_fault::maybe_panic(START_SITE);
        self.emit(CodexAppServerEvent::Metric(CodexAppServerMetric::Startup {
            duration_ms: math_round(performance_now_ms() - started),
            command_source: resolved.source,
        }))?;
        self.notify("initialized", None::<&Value>)?;
        self.0.state.borrow_mut().initialized = true;
        Ok(initialized)
    }

    async fn send_request(
        &self,
        method: &str,
        params: Option<&impl Serialize>,
        timeout: Option<Duration>,
    ) -> ExecutorResult<Opaque> {
        let id = self.next_id();
        let respond = self.pending_request(id, method, timeout, None);
        if let Err(error) = self.write_frame(&RequestFrame { id, method, params }, Some(id)) {
            self.clear_pending(id);
            return Err(error);
        }
        respond.await?
    }

    async fn send_strict_request(
        &self,
        method: &str,
        params: &impl Serialize,
        options: CodexSteerRequestOptions<'_>,
    ) -> ExecutorResult<Opaque> {
        let id = self.next_id();
        let bytes = encode_frame(&RequestFrame {
            id,
            method,
            params: Some(params),
        })
        .map_err(|error| {
            CodexAppServerDeliveryError::new(CodexDeliveryOutcome::NotSent, error.into())
        })?;
        let stdin = self.stdin().map_err(|error| {
            CodexAppServerDeliveryError::new(CodexDeliveryOutcome::NotSent, error)
        })?;
        options.prepare_delivery.await?;
        self.0.state.borrow().require_writable().map_err(|error| {
            CodexAppServerDeliveryError::new(CodexDeliveryOutcome::NotSent, error)
        })?;
        let response = self.pending_request(
            id,
            method,
            Some(
                options
                    .acknowledgement_timeout
                    .unwrap_or(CODEX_STEER_ACKNOWLEDGEMENT_TIMEOUT),
            ),
            Some(CodexDeliveryOutcome::Unknown),
        );
        if stdin
            .send(WriterMessage::Frame {
                bytes,
                request: Some(id),
            })
            .is_err()
        {
            self.clear_pending(id);
            return Err(Box::new(CodexAppServerDeliveryError::new(
                CodexDeliveryOutcome::Unknown,
                stdin_unavailable(),
            )));
        }
        response.await?
    }

    fn pending_request(
        &self,
        id: u64,
        method: &str,
        timeout: Option<Duration>,
        delivery_outcome: Option<CodexDeliveryOutcome>,
    ) -> oneshot::Receiver<ExecutorResult<Opaque>> {
        let (resolve, respond) = oneshot::channel();
        let timeout = timeout.map(|duration| {
            let client = self.clone();
            let deadline = tokio::time::Instant::now() + duration;
            let method = method.to_owned();
            tokio::task::spawn_local(async move {
                tokio::time::sleep_until(deadline).await;
                let pending = client.0.state.borrow_mut().pending.shift_remove(&id);
                if let Some(pending) = pending {
                    let error: Box<dyn Error> = match delivery_outcome {
                        Some(outcome) => Box::new(CodexAppServerDeliveryError::new(
                            outcome,
                            message("Codex steering acknowledgement timed out"),
                        )),
                        None => Box::new(AgentIntegrationError::new(
                            AgentIntegrationErrorCode::TIMEOUT,
                            format!("Codex {method} timed out"),
                            true,
                            None,
                        )),
                    };
                    let _ = pending.resolve.send(Err(error));
                }
            })
            .abort_handle()
        });
        self.0.state.borrow_mut().pending.insert(
            id,
            PendingRequest {
                resolve,
                timeout,
                delivery_outcome,
            },
        );
        respond
    }

    fn clear_pending(&self, id: u64) -> Option<PendingRequest> {
        let pending = self.0.state.borrow_mut().pending.shift_remove(&id)?;
        if let Some(timeout) = &pending.timeout {
            timeout.abort();
        }
        Some(pending)
    }

    fn next_id(&self) -> u64 {
        let id = self.0.next_id.get();
        self.0.next_id.set(id + 1);
        id
    }

    fn emit_request_metric(&self, method: &str, started: f64, success: bool) -> ExecutorResult<()> {
        self.emit(CodexAppServerEvent::Metric(CodexAppServerMetric::Request {
            duration_ms: math_round(performance_now_ms() - started),
            method: method.to_owned(),
            success,
        }))
    }

    fn emit(&self, event: CodexAppServerEvent) -> ExecutorResult<()> {
        for listener in self.0.listeners.snapshot() {
            listener(&event)?;
        }
        Ok(())
    }

    fn emit_exit(&self, exit: CodexAppServerExit) {
        let event = CodexAppServerEvent::Exit(exit);
        for listener in self.0.listeners.snapshot() {
            match contain_sync(EXIT_SITE, || {
                test_fault::maybe_panic(EXIT_SITE);
                listener(&event)
            }) {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                Err(report) => {
                    report.log(&create_logger(LOG_SCOPE), "Codex app-server exit listener")
                }
            }
        }
    }

    fn warn(&self, text: impl Into<String>) {
        let _ = self.emit(CodexAppServerEvent::Warning(text.into()));
    }

    fn stdin(&self) -> ExecutorResult<mpsc::UnboundedSender<WriterMessage>> {
        let state = self.0.state.borrow();
        state.require_writable()?;
        if let Some(error) = &state.stdout_failure {
            return Err(error.clone().into());
        }
        state
            .process
            .as_ref()
            .map(|proc| proc.stdin.clone())
            .ok_or_else(stdin_unavailable)
    }

    fn write_frame(&self, payload: &impl Serialize, request: Option<u64>) -> ExecutorResult<()> {
        let stdin = self.stdin()?;
        let bytes = encode_frame(payload)?;
        stdin
            .send(WriterMessage::Frame { bytes, request })
            .map_err(|_| stdin_unavailable())
    }

    fn check_spawn(&self) -> ExecutorResult<()> {
        if self.0.state.borrow().shutdown_requested {
            return Err(message("Codex app-server client is shut down"));
        }
        if self.0.state.borrow().process.is_some() {
            return Err(message("Codex app-server already owns a process"));
        }
        Ok(())
    }

    async fn spawn(&self, executable: &str, args: &[String]) -> ExecutorResult<()> {
        self.spawn_with_stdout_cap(executable, args, MAX_STDOUT_FRAME_BYTES)
            .await
    }

    async fn spawn_with_stdout_cap(
        &self,
        executable: &str,
        args: &[String],
        max_bytes: usize,
    ) -> ExecutorResult<()> {
        let mut command = Command::new(executable);
        command
            .args(args)
            .env_clear()
            .envs(&self.0.options.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        garcon_agents_common::execution::provider_proxy::apply_proxy(
            &mut command,
            &self.0.options.proxy,
        );
        let env = &self.0.options.env;
        let spawn_error = async |error| {
            let path = env.get("PATH").or_else(|| env.get("Path")).map(OsStr::new);
            spawn_failure_in_async(executable, path, error).await
        };
        let prepared = match ProcessGroupChild::prepare(command).await {
            Ok(child) => child,
            Err(error) => return Err(spawn_error(error).await.into()),
        };
        self.check_spawn()?;
        let mut owned = match prepared.activate().await {
            Ok(child) => child,
            Err(error) => return Err(spawn_error(error).await.into()),
        };
        let (stdin, stdout, stderr) =
            (owned.take_stdin(), owned.take_stdout(), owned.take_stderr());
        let stdin = stdin.ok_or_else(stdin_unavailable)?;
        let stdout = stdout.ok_or_else(|| message("Codex app-server stdout is unavailable"))?;
        let stderr = stderr.ok_or_else(|| message("Codex app-server stderr is unavailable"))?;
        let (write_frames, frames) = mpsc::unbounded_channel();
        let (exit, exited) = watch::channel(None);
        #[cfg(windows)]
        let (signals, signal_commands) = mpsc::unbounded_channel();
        let proc = Rc::new(CodexAppServerProcess {
            #[cfg(unix)]
            pid: owned.pid(),
            stdin: write_frames,
            exited,
            #[cfg(windows)]
            signals,
        });
        let reader_process = Rc::clone(&proc);
        let (generation, previous_shutdown) = {
            let mut state = self.0.state.borrow_mut();
            state.process_generation += 1;
            state.process = Some(proc);
            (state.process_generation, state.shutdown.take())
        };
        drop(previous_shutdown);
        let client = self.clone();
        let writer = tokio::task::spawn_local(async move {
            client.write_stdin(stdin, frames).await;
        });
        let client = self.clone();
        let stdout_reader = tokio::task::spawn_local(async move {
            let read = contain_future(
                STDOUT_READER_SITE,
                client.read_stdout(stdout, generation, max_bytes),
            )
            .await;
            let abandon = defer(move || {
                let _ = reader_process.signal(TerminationSignal::Sigkill);
            });
            test_fault::maybe_panic(STDOUT_READER_SITE);
            match read {
                Ok(Ok(())) => abandon.disarm(),
                Ok(Err(error)) => client.fail_stdout(generation, error),
                Err(report) => {
                    report.log(&create_logger(LOG_SCOPE), "Codex app-server stdout reader")
                }
            }
        });
        let client = self.clone();
        let stderr_reader = tokio::task::spawn_local(async move {
            client.read_stderr(stderr, generation).await;
        });
        let client = self.clone();
        let reap_scope = executable.to_owned();
        tokio::task::spawn_local(async move {
            let status = if test_fault::reach(REAP_SITE, &reap_scope).await == Reached::Fail {
                Err(io::Error::other("Injected Codex app-server reap failure"))
            } else {
                #[cfg(unix)]
                let status = owned
                    .reap(|error| {
                        create_logger(LOG_SCOPE).warn(&format!(
                            "Could not signal the exited app-server's process group: {error}"
                        ));
                    })
                    .await;
                #[cfg(windows)]
                let status = wait_child(&mut owned, signal_commands).await;
                status
            };
            drop(owned);
            let report_exit = |outcome| {
                if let Err(report) =
                    contain_sync(EXIT_SITE, || client.watch_exit(generation, outcome))
                {
                    report.log(&create_logger(LOG_SCOPE), "Codex app-server exit handler");
                }
            };
            match status {
                Ok(status) => {
                    let code = exit_code(status);
                    let _exited = defer(move || {
                        let _ = exit.send(Some(code));
                    });
                    report_exit(CodexAppServerExit::Exited(code));
                }
                Err(error) => {
                    drop(exit);
                    writer.abort();
                    stdout_reader.abort();
                    stderr_reader.abort();
                    create_logger(LOG_SCOPE).warn(&format!(
                        "Codex app-server exit could not be observed: {error}"
                    ));
                    report_exit(CodexAppServerExit::ObservationLost);
                }
            }
        });
        Ok(())
    }

    async fn write_stdin(
        &self,
        mut stdin: tokio::process::ChildStdin,
        mut frames: mpsc::UnboundedReceiver<WriterMessage>,
    ) {
        while let Some(frame) = frames.recv().await {
            match frame {
                WriterMessage::Frame { bytes, request } => {
                    if let Err(error) = stdin.write_all(&bytes).await
                        && let Some(id) = request
                        && let Some(pending) = self.clear_pending(id)
                    {
                        reject_pending(pending, Box::new(error));
                    }
                }
                WriterMessage::Close => {
                    let _ = stdin.shutdown().await;
                    break;
                }
            }
        }
    }

    async fn read_stdout(
        &self,
        mut stream: impl AsyncRead + Unpin,
        generation: u64,
        max_bytes: usize,
    ) -> Result<(), StdoutFrameTooLarge> {
        let mut buffer = [0; 8192];
        let mut pending = Vec::new();
        let mut first = true;
        loop {
            let read = stream.read(&mut buffer).await;
            if self.0.state.borrow().process_generation != generation {
                return Ok(());
            }
            let count = match read {
                Ok(0) => return Ok(()),
                Ok(count) => count,
                Err(error) => {
                    self.warn(format!("Codex app-server stdout read failed: {error}"));
                    return Ok(());
                }
            };
            test_fault::maybe_panic(STDOUT_READER_SITE);
            for piece in buffer[..count].split_inclusive(|byte| *byte == b'\n') {
                append_stdout_frame(&mut pending, piece, max_bytes)?;
                if !piece.ends_with(b"\n") {
                    continue;
                }
                let raw = String::from_utf8_lossy(&pending);
                let line = if first {
                    raw.strip_prefix('\u{feff}').unwrap_or(&raw)
                } else {
                    &raw
                };
                first = false;
                let line = trim(line);
                if !line.is_empty()
                    && let Err(report) = contain_sync(STDOUT_LINE_SITE, || {
                        test_fault::maybe_panic(STDOUT_LINE_SITE);
                        if let Err(error) = self.handle_line(line) {
                            self.warn(format!("Codex app-server message handler failed: {error}"));
                        }
                    })
                {
                    report.log(
                        &create_logger(LOG_SCOPE),
                        "Codex app-server message handler",
                    );
                }
                pending.clear();
            }
        }
    }

    fn handle_line(&self, line: &str) -> ExecutorResult<()> {
        let Ok(value) = from_str::<Value>(line) else {
            self.warn("Codex app-server emitted invalid JSON.");
            return Ok(());
        };
        let Some(obj) = value.as_object() else {
            return Ok(());
        };
        let number_id = obj.get("id").and_then(as_number);
        if let Some(id) = number_id {
            if let Some(result) = obj.get("result") {
                if let Some(pending) = self.response_slot(id) {
                    let _ = pending.resolve.send(Ok(Opaque::from_value(result.clone())));
                }
                return Ok(());
            }
            if let Some(failure) = obj.get("error") {
                if let Some(pending) = self.response_slot(id) {
                    let error = CodexAppServerRpcError {
                        message: failure["message"].as_str().unwrap_or_default().to_owned(),
                        code: Number(as_number(&failure["code"]).unwrap_or(f64::NAN)),
                        data: failure.get("data").cloned().map(Opaque::from_value),
                    };
                    let _ = pending.resolve.send(Err(Box::new(error)));
                }
                return Ok(());
            }
        }
        if let Some(method) = obj.get("method").and_then(Value::as_str) {
            let id = number_id
                .map(|id| JsonRpcId::Number(Number(id)))
                .or_else(|| {
                    obj.get("id")
                        .and_then(Value::as_str)
                        .map(|id| JsonRpcId::String(id.into()))
                });
            let params = obj.get("params").cloned().map(Opaque::from_value);
            let event = if let Some(id) = id {
                CodexAppServerEvent::ServerRequest(JsonRpcServerRequest {
                    id,
                    method: method.into(),
                    params,
                })
            } else {
                CodexAppServerEvent::Notification(JsonRpcNotification {
                    method: method.into(),
                    params,
                })
            };
            self.emit(event)?;
        }
        Ok(())
    }

    fn response_slot(&self, id: f64) -> Option<PendingRequest> {
        let pending = if id >= 0.0 && id.fract() == 0.0 && id < u64::MAX as f64 {
            self.clear_pending(id as u64)
        } else {
            None
        };
        if pending.is_none() {
            self.warn(format!(
                "Ignoring late Codex app-server response: {}",
                Number(id)
            ));
        }
        pending
    }

    async fn read_stderr(&self, mut stream: impl AsyncRead + Unpin, generation: u64) {
        let mut buffer = [0; 8192];
        let mut pending = Vec::new();
        let mut first = true;
        while let Ok(count) = stream.read(&mut buffer).await {
            if count == 0 || self.0.state.borrow().process_generation != generation {
                return;
            }
            pending.extend_from_slice(&buffer[..count]);
            let complete = match std::str::from_utf8(&pending) {
                Err(error) if error.error_len().is_none() => error.valid_up_to(),
                _ => pending.len(),
            };
            let text = String::from_utf8_lossy(&pending[..complete]);
            let text = if first && !text.is_empty() {
                first = false;
                text.strip_prefix('\u{feff}').unwrap_or(&text)
            } else {
                &text
            };
            for line in text.split('\n').filter(|line| !trim(line).is_empty()) {
                match contain_sync(STDERR_LINE_SITE, || {
                    test_fault::maybe_panic(STDERR_LINE_SITE);
                    self.emit(CodexAppServerEvent::Stderr(line.to_owned()))
                }) {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(report) => {
                        report.log(&create_logger(LOG_SCOPE), "Codex app-server stderr handler");
                    }
                }
            }
            pending.drain(..complete);
        }
    }

    fn fail_stdout(&self, generation: u64, error: StdoutFrameTooLarge) {
        let failure = AgentIntegrationError::new(
            AgentIntegrationErrorCode::PROVIDER_FAILURE,
            format!("Codex app-server {error}"),
            false,
            None,
        );
        let pending = {
            let mut state = self.0.state.borrow_mut();
            if state.process_generation != generation || state.process.is_none() {
                return;
            }
            state.stdout_failure = Some(failure.clone());
            std::mem::take(&mut state.pending)
        };
        for (_, request) in pending {
            reject_pending(request, failure.clone().into());
        }
    }

    pub(super) fn exit_message(&self, exit: CodexAppServerExit) -> String {
        self.0
            .state
            .borrow()
            .stdout_failure
            .as_ref()
            .map_or_else(|| exit.describe(), |error| error.message.clone())
    }

    fn watch_exit(&self, generation: u64, exit: CodexAppServerExit) {
        if let CodexAppServerExit::Exited(_) = exit {
            self.clear_confirmed_shutdown(generation);
        }
        let (ready, pending, stdout_failure) = {
            let mut state = self.0.state.borrow_mut();
            if state.process_generation != generation {
                return;
            }
            if exit == CodexAppServerExit::ObservationLost {
                state.exit_observation_lost = true;
            }
            let was_initialized = std::mem::take(&mut state.initialized);
            let ready = if was_initialized || state.exit_observation_lost {
                state.ready.take()
            } else {
                None
            };
            (
                ready,
                std::mem::take(&mut state.pending),
                state.stdout_failure.clone(),
            )
        };
        drop(ready);
        for (_, request) in pending {
            let error = stdout_failure.as_ref().map_or_else(
                || message(exit.describe()),
                |failure| failure.clone().into(),
            );
            reject_pending(request, error);
        }
        self.emit_exit(exit);
        self.release_closed_wiring();
    }

    async fn shutdown_process(&self, process: &CodexAppServerProcess) -> ExecutorResult<()> {
        let _ = process.stdin.send(WriterMessage::Close);
        if process
            .exit_by(Instant::now() + self.0.options.shutdown_grace)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let exit = terminate_gracefully(
            self.0.options.shutdown_terminate,
            self.0.options.shutdown_kill,
            |signal| process.signal(signal),
            |deadline| async move { process.exit_by(deadline).await.transpose() },
        )
        .await?
        .transpose()?;
        if exit.is_some() {
            return Ok(());
        }
        Err(message("Codex app-server did not exit after SIGKILL"))
    }
}

fn reject_pending(pending: PendingRequest, error: Box<dyn Error>) {
    if let Some(timeout) = pending.timeout {
        timeout.abort();
    }
    let error = match pending.delivery_outcome {
        Some(outcome) => Box::new(CodexAppServerDeliveryError::new(outcome, error)),
        None => error,
    };
    let _ = pending.resolve.send(Err(error));
}

fn contained_failure(report: &PanicReport) -> Rc<dyn Error> {
    report.log(&create_logger(LOG_SCOPE), "Codex app-server");
    Rc::new(NamedError {
        name: "Error".to_owned(),
        message: report.summary(),
        code: None,
    })
}

fn stdin_unavailable() -> Box<dyn Error> {
    message("Codex app-server stdin is unavailable")
}

#[derive(Serialize)]
struct NotificationFrame<'a, T> {
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a T>,
}

#[derive(Serialize)]
struct RequestFrame<'a, T> {
    id: u64,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a T>,
}

fn encode_frame(payload: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = stringify(&serde_json::to_value(payload)?).into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1)
    }
    #[cfg(not(unix))]
    status.code().unwrap_or(1)
}

#[cfg(windows)]
async fn wait_child(
    child: &mut ProcessGroupChild,
    mut signals: mpsc::UnboundedReceiver<TerminationSignal>,
) -> io::Result<ExitStatus> {
    use garcon_agents_common::lifecycle::process_group::warn_sweep_failure;
    tokio::select! {
        exit = child.reap(warn_sweep_failure) => return exit,
        signal = signals.recv() => {
            if signal.is_some() {
                child.start_kill()?;
            }
        }
    }
    child.reap(warn_sweep_failure).await
}

pub(crate) fn shared_error(error: Rc<dyn Error>) -> Box<dyn Error> {
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        return Box::new(error.clone());
    }
    if let Some(error) = error.downcast_ref::<CodexAppServerRpcError>() {
        return Box::new(error.clone());
    }
    if let Some(error) = error.downcast_ref::<CodexAppServerDeliveryError>() {
        return Box::new(error.clone());
    }
    if error.is::<IncompatibleCodex>() {
        return Box::new(IncompatibleCodex);
    }
    let metadata = error_metadata(error.as_ref());
    Box::new(SharedDiagnosticError::new(error.clone(), metadata))
}
