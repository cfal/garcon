use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    future::IntoFuture,
    io,
    path::PathBuf,
    pin::Pin,
    rc::Rc,
    sync::LazyLock,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_base::{event_loop::spawn_started, log::AgentLogger, panic_containment::defer};
use garcon_contract::agent_auth::{
    AgentAuthLoginCompleteResult, AgentAuthLoginLaunchResult, AgentAuthLoginStatus,
    AgentDeviceAuthInfo,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use regex::Regex;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::{Mutex, mpsc, oneshot},
    task::AbortHandle,
};
use tokio_util::task::TaskTracker;

#[cfg(unix)]
use std::cell::Cell;

#[cfg(unix)]
use tokio::sync::watch;

use crate::lifecycle::process_exit_fence::UnconfirmedProcessExit;
#[cfg(unix)]
use crate::lifecycle::{
    process_control::{TerminationSignal, signal_process},
    process_exit_fence::{ProcessExitFence, TerminatingProcess},
};
use crate::spawn_failure::spawn_failure_in_async;

const INITIAL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const TERMINAL_STATUS_TTL: Duration = Duration::from_secs(15 * 60);
const SESSION_EXPIRED_ERROR: &str = "Sign-in timed out. Start a new sign-in attempt.";
const SESSION_UNAVAILABLE_ERROR: &str = "This sign-in session is no longer available.";
const SESSION_FAILED_ERROR: &str = "Sign-in failed. Start a new sign-in attempt.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliLoginMode {
    BrowserCode,
    DeviceCode,
}

pub struct CliLoginCommand {
    pub executable: OsString,
    pub args: Vec<OsString>,
}

pub struct CliLoginOutputError {
    pub retryable: bool,
    pub message: String,
}

pub struct CliLoginProcessOptions {
    pub cwd: PathBuf,
    pub env: IndexMap<OsString, OsString>,
}

pub enum CliLoginPtyEvent {
    Data(String),
    Exit {
        exit_code: i32,
        signal: Option<Opaque>,
    },
}

pub(crate) type TerminateLogin = Rc<dyn Fn() -> io::Result<()>>;
pub(crate) type LoginInput = Pin<Box<dyn AsyncWrite>>;
pub(crate) type LoginOutput = Pin<Box<dyn AsyncRead>>;

pub struct CliLoginPty {
    pub events: mpsc::UnboundedReceiver<CliLoginPtyEvent>,
    pub exited: LocalBoxFuture<'static, io::Result<i32>>,
    pub kill: TerminateLogin,
}

pub struct CliLoginProcess {
    pub stdin: Option<LoginInput>,
    pub stdout: Option<LoginOutput>,
    pub stderr: Option<LoginOutput>,
    pub exited: LocalBoxFuture<'static, io::Result<i32>>,
    pub kill: TerminateLogin,
}

pub(crate) type CliLoginPtySpawner = dyn Fn(
    CliLoginCommand,
    CliLoginProcessOptions,
)
    -> LocalBoxFuture<'static, ExecutorResult<CliLoginPty>>;
pub(crate) type CliLoginProcessSpawner =
    dyn Fn(CliLoginCommand, CliLoginProcessOptions) -> io::Result<CliLoginProcess>;
pub(crate) type CliLoginEnvironment = dyn Fn() -> ExecutorResult<IndexMap<OsString, OsString>>;
pub(crate) type ValidateCode = dyn Fn(&str) -> Option<String>;
pub(crate) type ParseOutputError = dyn Fn(&str) -> Option<CliLoginOutputError>;

type ResolveLoginCommand = dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<CliLoginCommand>>;

pub struct CliLoginControllerOptions {
    command: Rc<ResolveLoginCommand>,
    pub mode: CliLoginMode,
    pub logger: Rc<dyn AgentLogger>,
    pub validate_code: Option<Rc<ValidateCode>>,
    pub on_succeeded: Option<Rc<dyn Fn()>>,
    pub parse_output_error: Option<Rc<ParseOutputError>>,
    pub cwd: Option<PathBuf>,
    pub environment: Option<Rc<CliLoginEnvironment>>,
    pub spawn_process: Option<Rc<CliLoginProcessSpawner>>,
    pub spawn_pty: Option<Rc<CliLoginPtySpawner>>,
    pub session_timeout: Duration,
    pub initial_response_timeout: Duration,
    pub terminal_status_ttl: Duration,
    pub new_session_id: Rc<dyn Fn() -> String>,
}

impl CliLoginControllerOptions {
    pub fn new(
        command: impl Fn() -> ExecutorResult<CliLoginCommand> + 'static,
        mode: CliLoginMode,
        logger: Rc<dyn AgentLogger>,
    ) -> Self {
        Self::new_async(
            move || Box::pin(std::future::ready(command())),
            mode,
            logger,
        )
    }

    pub fn new_async(
        command: impl Fn() -> LocalBoxFuture<'static, ExecutorResult<CliLoginCommand>> + 'static,
        mode: CliLoginMode,
        logger: Rc<dyn AgentLogger>,
    ) -> Self {
        Self {
            command: Rc::new(command),
            mode,
            logger,
            validate_code: None,
            on_succeeded: None,
            parse_output_error: None,
            cwd: None,
            environment: None,
            spawn_process: None,
            spawn_pty: None,
            session_timeout: SESSION_TIMEOUT,
            initial_response_timeout: INITIAL_RESPONSE_TIMEOUT,
            terminal_status_ttl: TERMINAL_STATUS_TTL,
            new_session_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        }
    }
}

struct LoginSession {
    id: String,
    state: RefCell<LoginState>,
}

#[derive(Default)]
struct LoginState {
    process: LoginProcess,
    completion: LoginCompletion,
    device_auth: Option<AgentDeviceAuthInfo>,
    failure_error: Option<String>,
    watchdog: Option<AbortHandle>,
}

#[derive(Default)]
enum LoginCompletion {
    #[default]
    Ready,
    Pending,
    Retryable(String),
}

#[derive(Default)]
enum LoginProcess {
    #[default]
    Unattached,
    Browser {
        kill: TerminateLogin,
        stdin: Option<Rc<Mutex<LoginInput>>>,
    },
    Pty {
        kill: TerminateLogin,
    },
}

impl LoginSession {
    fn new(id: String) -> Self {
        Self {
            id,
            state: RefCell::default(),
        }
    }

    fn stop_watchdog(&self) {
        if let Some(timer) = self.take_watchdog() {
            timer.abort();
        }
    }

    fn take_watchdog(&self) -> Option<AbortHandle> {
        self.state.borrow_mut().watchdog.take()
    }

    fn set_watchdog(&self, watchdog: AbortHandle) {
        let displaced = self.state.borrow_mut().watchdog.replace(watchdog);
        drop(displaced);
    }

    fn kill(&self) -> io::Result<()> {
        let kill = match &self.state.borrow().process {
            LoginProcess::Unattached => None,
            LoginProcess::Browser { kill, .. } | LoginProcess::Pty { kill } => Some(kill.clone()),
        };
        kill.map_or(Ok(()), |kill| kill())
    }

    fn attach(&self, process: LoginProcess) {
        let displaced = std::mem::replace(&mut self.state.borrow_mut().process, process);
        drop(displaced);
    }

    fn is_browser(&self) -> bool {
        matches!(self.state.borrow().process, LoginProcess::Browser { .. })
    }

    fn stdin(&self) -> Option<Rc<Mutex<LoginInput>>> {
        match &self.state.borrow().process {
            LoginProcess::Browser { stdin, .. } => stdin.clone(),
            LoginProcess::Unattached | LoginProcess::Pty { .. } => None,
        }
    }

    fn device_auth(&self) -> Option<AgentDeviceAuthInfo> {
        self.state.borrow().device_auth.clone()
    }

    fn set_device_auth(&self, auth: AgentDeviceAuthInfo) {
        self.state.borrow_mut().device_auth = Some(auth);
    }

    fn is_completion_pending(&self) -> bool {
        matches!(self.state.borrow().completion, LoginCompletion::Pending)
    }

    fn begin_completion(&self) {
        self.state.borrow_mut().completion = LoginCompletion::Pending;
    }

    fn reject_code(&self, message: String) {
        self.state.borrow_mut().completion = LoginCompletion::Retryable(message);
    }

    fn reopen_completion(&self, message: String) {
        let mut state = self.state.borrow_mut();
        if matches!(state.completion, LoginCompletion::Pending) {
            state.completion = LoginCompletion::Retryable(message);
        }
    }

    fn fail_with(&self, message: String) {
        self.state.borrow_mut().failure_error = Some(message);
    }

    fn failure_error(&self) -> Option<String> {
        self.state.borrow().failure_error.clone()
    }

    fn running_status(&self) -> AgentAuthLoginStatus {
        let state = self.state.borrow();
        let (completion_pending, retryable_error) = match &state.completion {
            LoginCompletion::Ready => (false, None),
            LoginCompletion::Pending => (true, None),
            LoginCompletion::Retryable(message) => (false, Some(message.clone())),
        };
        AgentAuthLoginStatus::Running {
            running: true,
            session_id: self.id.clone(),
            completion_pending,
            retryable_error,
            device_auth: state.device_auth.clone(),
        }
    }
}

struct TerminalStatus {
    status: Rc<AgentAuthLoginStatus>,
    cleanup: AbortHandle,
}

struct Inner {
    options: CliLoginControllerOptions,
    active: RefCell<Option<Rc<LoginSession>>>,
    terminal: RefCell<IndexMap<String, TerminalStatus>>,
    processes: TaskTracker,
    unconfirmed_exits: RefCell<Vec<String>>,
}

#[derive(Clone)]
pub struct CliLoginController(Rc<Inner>);

impl CliLoginController {
    pub fn new(options: CliLoginControllerOptions) -> Self {
        Self(Rc::new(Inner {
            options,
            active: RefCell::default(),
            terminal: RefCell::default(),
            processes: TaskTracker::new(),
            unconfirmed_exits: RefCell::default(),
        }))
    }

    pub async fn launch(&self) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        if !self.0.unconfirmed_exits.borrow().is_empty() {
            return Err(SESSION_UNAVAILABLE_ERROR.into());
        }
        if self.0.processes.is_closed() {
            if !self.0.processes.is_empty() {
                return Err(SESSION_UNAVAILABLE_ERROR.into());
            }
            self.0.processes.reopen();
        }
        if let Some(active) = self.0.active.borrow().as_ref() {
            return Ok(launch_result(active, false, active.device_auth()));
        }
        let session = Rc::new(LoginSession::new((self.0.options.new_session_id)()));
        self.0.active.replace(Some(session.clone()));
        self.0.start_watchdog(session.clone());
        let abandoned = defer(|| {
            if self.0.is_current(&session) {
                self.0
                    .finish(&session, Err(SESSION_FAILED_ERROR.to_owned()));
                if session.kill().is_err() {
                    self.0
                        .options
                        .logger
                        .debug("Abandoned auth login termination failed", None);
                }
            }
        });
        let result = match self.0.options.mode {
            CliLoginMode::BrowserCode => self.0.launch_browser_code(session.clone()).await,
            CliLoginMode::DeviceCode => self.0.launch_device_code(session.clone()).await,
        };
        abandoned.disarm();
        if result.is_err() {
            self.0
                .finish(&session, Err(SESSION_FAILED_ERROR.to_owned()));
        }
        result
    }

    pub fn status(&self, expected_session_id: Option<&str>) -> AgentAuthLoginStatus {
        let expected = expected_session_id.filter(|id| !id.is_empty());
        if let Some(active) = self.0.active.borrow().as_ref()
            && expected.is_none_or(|id| id == active.id)
        {
            return active.running_status();
        }
        match expected {
            None => AgentAuthLoginStatus::Idle { running: false },
            Some(id) => self.0.terminal.borrow().get(id).map_or_else(
                || AgentAuthLoginStatus::Failed {
                    running: false,
                    session_id: id.to_owned(),
                    error: SESSION_UNAVAILABLE_ERROR.to_owned(),
                },
                |entry| (*entry.status).clone(),
            ),
        }
    }

    pub async fn complete(
        &self,
        session_id: &str,
        code: &str,
    ) -> ExecutorResult<AgentAuthLoginCompleteResult> {
        let session = self
            .0
            .active
            .borrow()
            .clone()
            .filter(|session| session.id == session_id && session.is_browser())
            .ok_or_else(|| {
                CliLoginSessionError::new("No matching pending auth login").into_integration()
            })?;
        let trimmed = garcon_js::trim(code);
        if trimmed.is_empty() {
            return Err("code is required".into());
        }
        let stdin = session
            .stdin()
            .ok_or("Pending auth login cannot accept a code")?;
        if session.is_completion_pending() {
            return Err(
                CliLoginSessionError::new("Auth login completion is already pending")
                    .into_integration()
                    .into(),
            );
        }
        if let Some(message) = self
            .0
            .options
            .validate_code
            .as_ref()
            .and_then(|validate| validate(trimmed))
            .filter(|message| !message.is_empty())
        {
            session.reject_code(message.clone());
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID,
                message,
                true,
                None,
            )
            .into());
        }
        session.begin_completion();
        let written: io::Result<()> = async {
            let mut stdin = stdin.lock().await;
            stdin.write_all(format!("{trimmed}\n").as_bytes()).await?;
            stdin.flush().await
        }
        .await;
        if written.is_err() {
            self.0
                .finish(&session, Err(SESSION_FAILED_ERROR.to_owned()));
            let _ = session.kill();
            return Err(SESSION_FAILED_ERROR.into());
        }
        Ok(AgentAuthLoginCompleteResult {
            submitted: true,
            session_id: session_id.to_owned(),
        })
    }

    pub fn stop(&self) -> impl IntoFuture<Output = Result<(), UnconfirmedProcessExit>> + '_ {
        self.0.processes.close();
        if let Some(active) = self.0.active.take() {
            active.stop_watchdog();
            if active.kill().is_err() {
                self.0
                    .options
                    .logger
                    .debug("Auth login termination failed", None);
            }
        }
        for (_, entry) in self.0.terminal.take() {
            entry.cleanup.abort();
        }
        async {
            self.0.processes.wait().await;
            let unconfirmed = self.0.unconfirmed_exits.borrow();
            if unconfirmed.is_empty() {
                Ok(())
            } else {
                Err(UnconfirmedProcessExit::new(unconfirmed.clone()))
            }
        }
    }
}

fn launch_result(
    session: &LoginSession,
    launched: bool,
    device_auth: Option<AgentDeviceAuthInfo>,
) -> AgentAuthLoginLaunchResult {
    AgentAuthLoginLaunchResult {
        launched,
        already_running: !launched,
        session_id: session.id.clone(),
        device_auth,
    }
}

impl Inner {
    fn observe_process_exit(
        self: &Rc<Self>,
        key: String,
        exited: LocalBoxFuture<'static, io::Result<i32>>,
    ) -> oneshot::Receiver<io::Result<i32>> {
        let (report, observed) = oneshot::channel();
        let owner = Rc::downgrade(self);
        self.processes.spawn_local(async move {
            let exit = exited.await;
            if exit.is_err()
                && let Some(owner) = owner.upgrade()
            {
                owner.unconfirmed_exits.borrow_mut().push(key);
            }
            let _ = report.send(exit);
        });
        observed
    }

    fn process_options(&self) -> ExecutorResult<CliLoginProcessOptions> {
        Ok(CliLoginProcessOptions {
            cwd: self
                .options
                .cwd
                .clone()
                .or_else(std::env::home_dir)
                .unwrap_or_default(),
            env: self
                .options
                .environment
                .as_ref()
                .map_or_else(|| Ok(default_login_environment()), |get| get())?,
        })
    }

    fn is_current(&self, session: &Rc<LoginSession>) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, session))
    }

    fn start_watchdog(self: &Rc<Self>, session: Rc<LoginSession>) {
        let weak = Rc::downgrade(self);
        let timeout = tokio::time::sleep(self.options.session_timeout);
        let timer_session = session.clone();
        let task = tokio::task::spawn_local(async move {
            timeout.await;
            if let Some(inner) = weak.upgrade()
                && inner.is_current(&timer_session)
            {
                drop(timer_session.take_watchdog());
                inner.finish(&timer_session, Err(SESSION_EXPIRED_ERROR.to_owned()));
                if timer_session.kill().is_err() {
                    inner
                        .options
                        .logger
                        .debug("Expired auth login termination failed", None);
                }
            }
        });
        session.set_watchdog(task.abort_handle());
    }

    fn finish_from_exit(self: &Rc<Self>, session: &Rc<LoginSession>, exit_code: i32) {
        let outcome = if exit_code == 0 {
            Ok(())
        } else {
            Err(session
                .failure_error()
                .unwrap_or_else(|| SESSION_FAILED_ERROR.to_owned()))
        };
        self.finish(session, outcome);
    }

    fn finish(self: &Rc<Self>, session: &Rc<LoginSession>, outcome: Result<(), String>) {
        if !self.is_current(session) {
            return;
        }
        self.active.take();
        session.stop_watchdog();
        let succeeded = outcome.is_ok();
        let status = Rc::new(match outcome {
            Ok(()) => AgentAuthLoginStatus::Succeeded {
                running: false,
                session_id: session.id.clone(),
            },
            Err(error) => AgentAuthLoginStatus::Failed {
                running: false,
                session_id: session.id.clone(),
                error,
            },
        });
        let expected = Rc::downgrade(&status);
        let weak = Rc::downgrade(self);
        let id = session.id.clone();
        let timeout = tokio::time::sleep(self.options.terminal_status_ttl);
        let cleanup = tokio::task::spawn_local(async move {
            timeout.await;
            if let (Some(inner), Some(expected)) = (weak.upgrade(), expected.upgrade()) {
                let mut terminal = inner.terminal.borrow_mut();
                if terminal
                    .get(&id)
                    .is_some_and(|entry| Rc::ptr_eq(&entry.status, &expected))
                {
                    terminal.shift_remove(&id);
                }
            }
        })
        .abort_handle();
        self.terminal
            .borrow_mut()
            .insert(session.id.clone(), TerminalStatus { status, cleanup });
        if succeeded && let Some(callback) = &self.options.on_succeeded {
            callback();
        }
    }

    async fn launch_browser_code(
        self: &Rc<Self>,
        session: Rc<LoginSession>,
    ) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        let command = (self.options.command)().await?;
        if !self.is_current(&session) {
            return Err(SESSION_EXPIRED_ERROR.into());
        }
        let options = self.process_options()?;
        let process = match &self.options.spawn_process {
            Some(spawn) => spawn(command, options)?,
            None => spawn_login_process(command, options, || self.is_current(&session)).await?,
        };
        let CliLoginProcess {
            stdin,
            stdout,
            stderr,
            exited,
            kill,
        } = process;
        session.attach(LoginProcess::Browser {
            kill,
            stdin: stdin.map(|input| Rc::new(Mutex::new(input))),
        });
        let exited = self.observe_process_exit(format!("browser login {}", session.id), exited);

        let (url, initial) = oneshot::channel();
        let (initial_finished, initial_processed) = oneshot::channel::<()>();
        let url = RefCell::new(Some(url));
        let weak = Rc::downgrade(self);
        let listener_session = session.clone();
        let logger = self.options.logger.clone();
        let drained = tokio::task::spawn_local(async move {
            let on_line = |line: &str| {
                let line = strip_ansi(line);
                let pending = url.borrow().is_some();
                if pending
                    && let Some(auth) = browser_auth_from_stripped(&line)
                    && let Some(sender) = url.take()
                {
                    let _ = sender.send(auth);
                }
                if let Some(inner) = weak.upgrade()
                    && inner.is_current(&listener_session)
                    && let Some(error) = inner
                        .options
                        .parse_output_error
                        .as_ref()
                        .and_then(|parse| parse(&line))
                {
                    if error.retryable {
                        listener_session.reopen_completion(error.message);
                    } else {
                        listener_session.fail_with(error.message);
                    }
                }
            };
            tokio::join!(
                drain_login_output(stdout, &on_line, logger.as_ref()),
                drain_login_output(stderr, &on_line, logger.as_ref())
            );
        });
        let weak = Rc::downgrade(self);
        let exit_session = session.clone();
        tokio::task::spawn_local(async move {
            match exited
                .await
                .unwrap_or_else(|error| Err(io::Error::other(error)))
            {
                Ok(exit_code) => {
                    let _ = drained.await;
                    let _ = initial_processed.await;
                    if let Some(inner) = weak.upgrade() {
                        inner.finish_from_exit(&exit_session, exit_code);
                    }
                }
                Err(_) => {
                    if let Some(inner) = weak.upgrade() {
                        inner.options.logger.warn("Auth login process failed", None);
                        inner.finish(&exit_session, Err(SESSION_FAILED_ERROR.to_owned()));
                    }
                }
            }
        });
        let auth = tokio::time::timeout(self.options.initial_response_timeout, initial)
            .await
            .ok()
            .and_then(Result::ok);
        let _ = initial_finished.send(());
        if !self.is_current(&session) {
            return Err(SESSION_UNAVAILABLE_ERROR.into());
        }
        let Some(auth) = auth else {
            session.kill()?;
            return Err("Auth login did not print a sign-in URL".into());
        };
        session.set_device_auth(auth.clone());
        Ok(launch_result(&session, true, Some(auth)))
    }

    async fn launch_device_code(
        self: &Rc<Self>,
        session: Rc<LoginSession>,
    ) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        let spawn = self
            .options
            .spawn_pty
            .clone()
            .ok_or("Device-code login requires a PTY spawner")?;
        let command = (self.options.command)().await?;
        if !self.is_current(&session) {
            return Err(SESSION_EXPIRED_ERROR.into());
        }
        let options = self.process_options()?;
        let inner = self.clone();
        let starting_session = session.clone();
        let startup = spawn_started(self.processes.track_future(async move {
            let CliLoginPty {
                events,
                exited,
                kill,
            } = spawn(command, options).await?;
            drop(inner.observe_process_exit(format!("PTY login {}", starting_session.id), exited));
            if !inner.is_current(&starting_session) {
                kill()?;
                return Err(SESSION_EXPIRED_ERROR.into());
            }
            starting_session.attach(LoginProcess::Pty { kill });
            Ok::<_, Box<dyn std::error::Error>>(events)
        }));
        let mut events = startup.await??;
        let (sender, initial) = oneshot::channel();
        let weak = Rc::downgrade(self);
        let event_session = session.clone();
        tokio::task::spawn_local(async move {
            let mut sender = Some(sender);
            let mut output = String::new();
            while let Some(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                match event {
                    CliLoginPtyEvent::Data(chunk) if sender.is_some() => {
                        output.push_str(&chunk);
                        if let Some(auth) = parse_device_auth(&output)
                            && let Some(sender) = sender.take()
                        {
                            if inner.is_current(&event_session) {
                                event_session.set_device_auth(auth.clone());
                            }
                            let _ = sender.send(auth);
                            output.clear();
                        }
                    }
                    CliLoginPtyEvent::Data(_) => {}
                    CliLoginPtyEvent::Exit { exit_code, signal } => {
                        inner.finish_from_exit(&event_session, exit_code);
                        if exit_code != 0 {
                            let mut fields = IndexMap::from([(
                                "exitCode".to_owned(),
                                Opaque::from_value(serde_json::json!(exit_code)),
                            )]);
                            if let Some(signal) = signal {
                                fields.insert("signal".to_owned(), signal);
                            }
                            inner
                                .options
                                .logger
                                .warn("Auth login exited unsuccessfully", Some(&fields));
                        }
                    }
                }
            }
        });
        let deadline = tokio::time::sleep(self.options.initial_response_timeout);
        tokio::pin!(deadline);
        let auth = tokio::select! {
            biased;
            auth = initial => match auth { Ok(auth) => Some(auth), Err(_) => { deadline.await; None } },
            _ = &mut deadline => None,
        };
        Ok(launch_result(&session, true, auth))
    }
}

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct CliLoginSessionError(AgentIntegrationError);

impl CliLoginSessionError {
    pub fn new(message: &str) -> Self {
        Self(AgentIntegrationError::new(
            AgentIntegrationErrorCode::AUTH_LOGIN_SESSION_MISMATCH,
            message,
            false,
            None,
        ))
    }

    fn into_integration(self) -> AgentIntegrationError {
        self.0
    }
}

static ANSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("ANSI sequence"));
static LOGIN_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https://[^\s\x{FEFF}--\x{85}]+").expect("HTTPS address"));
static DEVICE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:\A|[\n\r\x{2028}\x{2029}])[\s\x{FEFF}--\x{85}]+([A-Z0-9]+-[A-Z0-9]+)",
        r"[\s\x{FEFF}--\x{85}]*(?:\z|[\n\r\x{2028}\x{2029}])",
    ))
    .expect("device authorization code")
});

fn strip_ansi(raw: &str) -> String {
    let mut output = String::new();
    let mut start = 0;
    for found in ANSI.find_iter(raw) {
        let range = found.range();
        output.push_str(&raw[start..range.start]);
        start = range.end;
    }
    output.push_str(&raw[start..]);
    output
}

pub fn parse_device_auth(raw: &str) -> Option<AgentDeviceAuthInfo> {
    let output = strip_ansi(raw);
    let url = LOGIN_URL.find(&output)?.as_str();
    let code = DEVICE_CODE.captures(&output)?.get(1)?.as_str();
    Some(AgentDeviceAuthInfo {
        url: url.to_owned(),
        code: Some(code.to_owned()),
        needs_code: None,
    })
}

fn browser_auth_from_stripped(output: &str) -> Option<AgentDeviceAuthInfo> {
    let url = LOGIN_URL.find(output)?.as_str();
    Some(AgentDeviceAuthInfo {
        url: url.to_owned(),
        code: None,
        needs_code: Some(true),
    })
}

pub fn parse_browser_auth(raw: &str) -> Option<AgentDeviceAuthInfo> {
    browser_auth_from_stripped(&strip_ansi(raw))
}

fn default_login_environment() -> IndexMap<OsString, OsString> {
    let mut env: IndexMap<_, _> = std::env::vars_os().collect();
    for (key, value) in [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("FORCE_COLOR", "3"),
    ] {
        env.insert(key.into(), value.into());
    }
    env
}

#[cfg(unix)]
struct BrowserLoginChild {
    pid: Cell<Option<i32>>,
    exited: watch::Receiver<Option<Result<(), ()>>>,
}

#[cfg(unix)]
impl TerminatingProcess for BrowserLoginChild {
    fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
        let mut exited = self.exited.clone();
        Box::pin(async move {
            exited
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|exit| *exit)
                .unwrap_or(Err(()))
        })
    }

    fn kill(&self, signal: TerminationSignal) -> io::Result<()> {
        self.pid
            .get()
            .map_or(Ok(()), |pid| signal_process(pid, signal))
    }
}

async fn spawn_login_process(
    command: CliLoginCommand,
    options: CliLoginProcessOptions,
    admitted: impl FnOnce() -> bool,
) -> ExecutorResult<CliLoginProcess> {
    use std::process::Stdio;
    let mut launch = Command::new(&command.executable);
    launch
        .args(command.args)
        .current_dir(options.cwd)
        .env_clear()
        .envs(&options.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    let result = {
        if !admitted() {
            return Err(SESSION_EXPIRED_ERROR.into());
        }
        launch.spawn()
    };
    #[cfg(windows)]
    let result = match crate::lifecycle::process_group::ProcessGroupChild::prepare(launch).await {
        Ok(prepared) => {
            if !admitted() {
                return Err(SESSION_EXPIRED_ERROR.into());
            }
            prepared.activate().await
        }
        Err(error) => Err(error),
    };
    let mut process = match result {
        Ok(process) => process,
        Err(error) => {
            let path = options
                .env
                .get(OsStr::new("PATH"))
                .or_else(|| options.env.get(OsStr::new("Path")))
                .map(OsString::as_os_str);
            return Err(spawn_failure_in_async(&command.executable, path, error)
                .await
                .into());
        }
    };
    #[cfg(unix)]
    let (stdin, stdout, stderr) = (
        process.stdin.take(),
        process.stdout.take(),
        process.stderr.take(),
    );
    #[cfg(windows)]
    let (stdin, stdout, stderr) = (
        process.take_stdin(),
        process.take_stdout(),
        process.take_stderr(),
    );
    let stdin = stdin.map(|input| Box::pin(input) as LoginInput);
    let stdout = stdout.map(|output| Box::pin(output) as LoginOutput);
    let stderr = stderr.map(|output| Box::pin(output) as LoginOutput);
    #[cfg(unix)]
    let (kill, exited) = {
        use std::os::unix::process::ExitStatusExt;
        let (observed, exited) = watch::channel(None);
        let child = Rc::new(BrowserLoginChild {
            pid: Cell::new(process.id().and_then(|pid| i32::try_from(pid).ok())),
            exited,
        });
        let fence = Rc::new(ProcessExitFence::default());
        let kill: TerminateLogin = Rc::new({
            let child = child.clone();
            let fence = fence.clone();
            let terminating = Cell::new(false);
            move || {
                if child.pid.get().is_some() && !terminating.replace(true) {
                    drop(fence.terminate("browser login", child.clone(), || {}));
                }
                Ok(())
            }
        });
        let exited: LocalBoxFuture<'static, _> = Box::pin(async move {
            let result = process.wait().await;
            child.pid.take();
            observed.send_replace(Some(result.as_ref().map(|_| ()).map_err(|_| ())));
            if result.is_err() {
                let _ = fence.drain().await;
            }
            let status = result?;
            Ok(status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
        });
        (kill, exited)
    };
    #[cfg(windows)]
    let (kill, exited) = {
        use crate::lifecycle::process_group::warn_sweep_failure;
        let cancelled = tokio_util::sync::CancellationToken::new();
        let terminate = cancelled.clone();
        let kill: TerminateLogin = Rc::new(move || {
            terminate.cancel();
            Ok(())
        });
        let exited: LocalBoxFuture<'static, _> = Box::pin(async move {
            let status = tokio::select! {
                biased;
                exit = process.reap(warn_sweep_failure) => exit?,
                _ = cancelled.cancelled() => {
                    process.start_kill()?;
                    process.reap(warn_sweep_failure).await?
                }
            };
            Ok(status.code().unwrap_or(1))
        });
        (kill, exited)
    };
    Ok(CliLoginProcess {
        stdin,
        stdout,
        stderr,
        exited,
        kill,
    })
}

const MAX_LINE_LENGTH: usize = 16_384;

async fn drain_login_output(
    stream: Option<LoginOutput>,
    on_line: &dyn Fn(&str),
    logger: &dyn AgentLogger,
) {
    let Some(mut stream) = stream else {
        return;
    };
    let mut buffer = [0; 4096];
    let mut pending = Vec::new();
    let mut line = Vec::new();
    let mut first = true;
    loop {
        let read = match stream.read(&mut buffer).await {
            Ok(read) => read,
            Err(_) => {
                logger.debug("Auth login output read failed", None);
                return;
            }
        };
        pending.extend_from_slice(&buffer[..read]);
        let valid_end = if read == 0 {
            pending.len()
        } else {
            complete_utf8_prefix(&pending)
        };
        let text = String::from_utf8_lossy(&pending[..valid_end]);
        let mut text = text.as_ref();
        if first && !text.is_empty() {
            first = false;
            text = text.strip_prefix('\u{feff}').unwrap_or(text);
        }
        for piece in text.split_inclusive('\n') {
            let terminated = piece.ends_with('\n');
            line.extend(piece.strip_suffix('\n').unwrap_or(piece).encode_utf16());
            let excess = line.len().saturating_sub(MAX_LINE_LENGTH);
            if excess != 0 {
                line.drain(..excess);
            }
            if terminated {
                on_line(&String::from_utf16_lossy(&line));
                line.clear();
            }
        }
        pending.drain(..valid_end);
        if read == 0 {
            if !line.is_empty() {
                on_line(&String::from_utf16_lossy(&line));
            }
            return;
        }
    }
}

fn complete_utf8_prefix(bytes: &[u8]) -> usize {
    let mut cursor = 0;
    while let Err(error) = std::str::from_utf8(&bytes[cursor..]) {
        cursor += error.valid_up_to();
        match error.error_len() {
            Some(length) => cursor += length,
            None => return cursor,
        }
    }
    bytes.len()
}

#[cfg(windows)]
#[tokio::test]
async fn browser_login_exit_sweeps_descendants() {
    use garcon_test_doubles::process_tree::TreeProbe;
    let Some(probe) =
        TreeProbe::bind("auth::cli_login_controller::browser_login_exit_sweeps_descendants").await
    else {
        return;
    };
    tokio::time::timeout(std::time::Duration::from_secs(25), async {
        let binary = std::env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap();

        let command = CliLoginCommand {
            executable: binary.into(),
            args: probe.args().into_iter().map(Into::into).collect(),
        };
        let options = CliLoginProcessOptions {
            cwd: std::env::current_dir().unwrap(),
            env: probe
                .cli_environment()
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        };
        let process = spawn_login_process(command, options, || true)
            .await
            .unwrap();
        let launch = process.exited;

        let result = probe.observe_cli(launch).await;
        assert_eq!(result.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod tests;
