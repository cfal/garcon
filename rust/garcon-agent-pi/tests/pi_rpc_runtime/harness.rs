//! Drives `PiRpcRuntime` through a real scripted Pi RPC process. The process is
//! `tests/fixtures/rpc-pi.ts`: each request names the behavior of the process it
//! spawns through `ExecutionOptions::spawn`, and a control socket lets a test
//! push events and output, change behavior and end the process while the process
//! reports every spawn, command and signal back to the test.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_agent_pi::{
    config::{PiConfig, create_pi_config},
    lazy_runtime::PiRuntime,
    pi_models::PiModelCatalogService,
    pi_rpc_runtime::PiRpcRuntime,
    runtime_types::{PiExecutionRequest, PiResumeRequest, PiStartRequest, PiStartedSession},
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimeSteerRequest,
    RuntimeSteerTarget,
};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    host::{AgentEnvironmentReader, AgentLogger},
    producer::AgentRunFailureDetail,
    resources::ExecutorResult,
};
use garcon_js::{clock::SystemClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, unix::OwnedWriteHalf},
    sync::{Mutex, Notify},
    task::JoinHandle,
    time::{Instant, sleep, timeout, timeout_at},
};

pub const WAIT: Duration = Duration::from_secs(5);
pub const SESSION_ID: &str = "pi-session-1";
const MODEL: &str = "github-copilot/gpt-5.4";

pub struct Harness {
    _directory: tempfile::TempDir,
    root: PathBuf,
    control: PathBuf,
    config: Rc<PiConfig>,
    logger: Rc<RecordingLogger>,
    runtime: PiRpcRuntime,
    fakes: Rc<RefCell<Vec<Rc<Fake>>>>,
    spawned: Rc<Notify>,
}

pub struct IdlePurgeTiming {
    pub interval_ms: u64,
    pub max_idle_ms: i64,
}

/// Selects a run and the process it spawns. Defaults follow the original
/// `baseStartRequest`.
#[derive(Default)]
pub struct ExecutionOptions {
    pub run_id: Option<&'static str>,
    pub chat_id: Option<&'static str>,
    pub command: Option<&'static str>,
    pub model: Option<&'static str>,
    pub thinking_mode: Option<ThinkingMode>,
    pub images: Vec<AgentAttachment>,
    pub env: Vec<(&'static str, String)>,
    /// `GARCON_TEST_PI_OPTIONS` of the process this request spawns.
    pub spawn: Option<Value>,
}

/// A runtime whose Pi CLI is `binary`.
pub fn runtime_with_binary(binary: &str, logger: Rc<dyn AgentLogger>) -> PiRpcRuntime {
    let config = Rc::new(create_pi_config(Rc::new(Environment {
        binary: binary.to_owned(),
        agent_directory: None,
        session_directory: None,
    })));
    PiRpcRuntime::new(
        config.clone(),
        logger,
        Rc::new(PiModelCatalogService::new(config)),
    )
}

impl Harness {
    pub async fn new(idle_purge: Option<IdlePurgeTiming>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        // A symlinked temporary root would otherwise differ from the path the
        // fixture reports for its working directory.
        let root = fs::canonicalize(directory.path()).await.unwrap();
        for part in ["project", "sessions", "agent"] {
            fs::create_dir_all(root.join(part)).await.unwrap();
        }
        let executable = root.join("fake-pi.ts");
        garcon_cases::fixtures::write_executable(
            &executable,
            include_bytes!("../fixtures/rpc-pi.ts"),
            0o700,
        )
        .unwrap();
        let control = root.join("control.sock");
        let listener = UnixListener::bind(&control).unwrap();
        let text = |path: PathBuf| path.to_str().unwrap().to_owned();
        let config = Rc::new(create_pi_config(Rc::new(Environment {
            binary: text(executable),
            agent_directory: Some(text(root.join("agent"))),
            session_directory: Some(text(root.join("sessions"))),
        })));
        let logger = Rc::new(RecordingLogger::default());
        let models = Rc::new(PiModelCatalogService::new(config.clone()));
        let runtime = match idle_purge {
            Some(timing) => PiRpcRuntime::with_timing(
                config.clone(),
                logger.clone(),
                models,
                Rc::new(SystemClock),
                timing.interval_ms,
                timing.max_idle_ms,
            ),
            None => PiRpcRuntime::new(config.clone(), logger.clone(), models),
        };
        let fakes = Rc::new(RefCell::new(Vec::new()));
        let spawned = Rc::new(Notify::new());
        tokio::task::spawn_local(accept_fixtures(listener, fakes.clone(), spawned.clone()));
        Self {
            _directory: directory,
            root,
            control,
            config,
            logger,
            runtime,
            fakes,
            spawned,
        }
    }

    pub fn runtime(&self) -> PiRpcRuntime {
        self.runtime.clone()
    }

    /// A second runtime on the same fixture, like a second `createRuntime()`.
    pub fn another_runtime(&self) -> PiRpcRuntime {
        PiRpcRuntime::new(
            self.config.clone(),
            self.logger.clone(),
            Rc::new(PiModelCatalogService::new(self.config.clone())),
        )
    }

    pub fn logger(&self) -> &Rc<RecordingLogger> {
        &self.logger
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn sessions_directory(&self) -> String {
        self.root.join("sessions").to_str().unwrap().to_owned()
    }

    pub fn session_path(&self, session_id: &str) -> String {
        self.root
            .join("sessions")
            .join(format!("{session_id}.jsonl"))
            .to_str()
            .unwrap()
            .to_owned()
    }

    pub async fn write_session_file(&self, session_id: &str, content: &str) -> String {
        let path = self.session_path(session_id);
        fs::write(&path, content).await.unwrap();
        path
    }

    pub fn spawn_count(&self) -> usize {
        self.fakes.borrow().len()
    }

    /// The process of the given spawn, once it reports its arguments.
    pub async fn fake(&self, index: usize) -> Rc<Fake> {
        let deadline = Instant::now() + WAIT;
        loop {
            let notified = self.spawned.notified();
            let fake = self.fakes.borrow().get(index).cloned();
            let Some(fake) = fake else {
                assert!(
                    timeout_at(deadline, notified).await.is_ok(),
                    "Pi process {index} was not spawned"
                );
                continue;
            };
            fake.wait_until(|reports| reports.args.is_some(), "report its arguments")
                .await;
            return fake;
        }
    }

    /// Waits until the session has an active turn and returns its steer target.
    pub async fn wait_for_active(&self, session_id: &str) -> RuntimeSteerTarget {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(target) = self.runtime.capture_steer_target(session_id) {
                return target;
            }
            assert!(
                Instant::now() < deadline,
                "Pi session {session_id} did not become active"
            );
            sleep(Duration::from_millis(1)).await;
        }
    }

    pub fn execution(&self, options: ExecutionOptions) -> (PiExecutionRequest, Rc<Collected>) {
        let (operation, collected) = collect(options.run_id.unwrap_or("run-default"));
        let mut env: IndexMap<String, String> = options
            .env
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        let mut spawn = options.spawn.unwrap_or_else(|| json!({}));
        spawn["control"] = json!(self.control.to_str().unwrap());
        env.insert("GARCON_TEST_PI_OPTIONS".to_owned(), spawn.to_string());
        (
            PiExecutionRequest {
                chat_id: options.chat_id.unwrap_or("chat-1").to_owned(),
                project_path: self.root.join("project").to_str().unwrap().to_owned(),
                model: options.model.unwrap_or(MODEL).to_owned(),
                permission_mode: PermissionMode::Default,
                thinking_mode: options.thinking_mode.unwrap_or(ThinkingMode::None),
                operation,
                execution_admission: None,
                command: options.command.unwrap_or("hello").to_owned(),
                images: options.images,
                env_overrides: Some(env),
            },
            collected,
        )
    }

    /// A new session; defaults follow the original `baseStartRequest`.
    pub fn start(&self, options: ExecutionOptions) -> (PiStartRequest, Rc<Collected>) {
        let (execution, collected) = self.execution(options);
        (
            PiStartRequest {
                execution,
                on_session_activated: None,
            },
            collected,
        )
    }

    /// A turn of an existing session; defaults follow the original
    /// `baseResumeRequest`, which talks to `session_id` through its session file.
    pub fn resume(
        &self,
        options: ExecutionOptions,
        session_id: &str,
        native_path: Option<String>,
    ) -> (PiResumeRequest, Rc<Collected>) {
        let (execution, collected) = self.execution(ExecutionOptions {
            chat_id: Some(options.chat_id.unwrap_or("chat-2")),
            command: Some(options.command.unwrap_or("continue")),
            ..options
        });
        (
            PiResumeRequest {
                execution,
                agent_session_id: session_id.to_owned(),
                native_path: native_path.or_else(|| Some(self.session_path(session_id))),
            },
            collected,
        )
    }

    /// A steering request of chat `chat-2` for `SESSION_ID`; defaults follow the
    /// original steering calls.
    pub fn steer(&self, runtime: PiRpcRuntime, input: &str, client_message_id: &str) -> Steer {
        let target = runtime.capture_steer_target(SESSION_ID);
        Steer {
            runtime,
            request: RuntimeSteerRequest {
                question_reply: None,
                chat_id: "chat-2".to_owned(),
                project_path: self.root.join("project").to_str().unwrap().to_owned(),
                agent_session_id: SESSION_ID.to_owned(),
                native_session: None,
                target,
                input: input.to_owned(),
                client_message_id: client_message_id.to_owned(),
                prepare_delivery: Rc::new(|| -> LocalBoxFuture<'static, ExecutorResult<()>> {
                    Box::pin(async { Ok(()) })
                }),
            },
        }
    }
}

pub struct Steer {
    runtime: PiRpcRuntime,
    request: RuntimeSteerRequest,
}

impl Steer {
    pub fn target(mut self, target: Option<RuntimeSteerTarget>) -> Self {
        self.request.target = target;
        self
    }

    pub fn prepare(
        mut self,
        prepare_delivery: Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>>,
    ) -> Self {
        self.request.prepare_delivery = prepare_delivery;
        self
    }

    /// The serialized result, shaped like the original `{ kind, ... }`.
    pub async fn send(self) -> Value {
        serde_json::to_value(self.runtime.steer(self.request).await.unwrap()).unwrap()
    }
}

struct Environment {
    binary: String,
    agent_directory: Option<String>,
    session_directory: Option<String>,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "GARCON_PI_BINARY" => Some(self.binary.clone()),
            "PI_CODING_AGENT_DIR" => self.agent_directory.clone(),
            "PI_CODING_AGENT_SESSION_DIR" => self.session_directory.clone(),
            _ => None,
        })
    }
}

/// Asserts that `args` passes `value` to `flag`.
pub fn assert_flag(args: &[String], flag: &str, value: &str) {
    let index = args
        .iter()
        .position(|arg| arg == flag)
        .unwrap_or_else(|| panic!("{flag} was not passed: {args:?}"));
    assert_eq!(args[index + 1], value, "{flag} argument");
}

/// Polls `condition` for up to `WAIT`.
pub async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "Pi did not {what}");
        sleep(Duration::from_millis(1)).await;
    }
}

async fn accept_fixtures(
    listener: UnixListener,
    fakes: Rc<RefCell<Vec<Rc<Fake>>>>,
    spawned: Rc<Notify>,
) {
    while let Ok((stream, _)) = listener.accept().await {
        let (reports, control) = stream.into_split();
        let fake = Rc::new(Fake {
            state: RefCell::default(),
            control: Mutex::new(control),
            changed: Notify::new(),
            next_id: Cell::new(0),
        });
        fake.read_reports(reports);
        fakes.borrow_mut().push(fake);
        spawned.notify_one();
    }
}

/// One spawned process as the test sees it: what it reports and how the test
/// drives it.
pub struct Fake {
    state: RefCell<Reports>,
    control: Mutex<OwnedWriteHalf>,
    changed: Notify,
    next_id: Cell<u64>,
}

#[derive(Default)]
struct Reports {
    args: Option<Vec<String>>,
    env: Option<Value>,
    commands: Vec<Value>,
    pushed: u64,
    signals: Vec<String>,
    disconnected: bool,
}

impl Fake {
    fn read_reports(self: &Rc<Self>, reports: tokio::net::unix::OwnedReadHalf) {
        let fake = self.clone();
        tokio::task::spawn_local(async move {
            let mut lines = BufReader::new(reports);
            let mut line = String::new();
            loop {
                line.clear();
                match lines.read_line(&mut line).await {
                    Ok(0) | Err(_) => {
                        fake.state.borrow_mut().disconnected = true;
                        fake.changed.notify_one();
                        return;
                    }
                    Ok(_) => {}
                }
                let Ok(report) = garcon_js::json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut state = fake.state.borrow_mut();
                if let Some(spawned) = report.get("spawned") {
                    state.args = Some(
                        spawned["args"]
                            .as_array()
                            .map(|args| {
                                args.iter()
                                    .map(|arg| arg.as_str().unwrap().to_owned())
                                    .collect()
                            })
                            .unwrap_or_default(),
                    );
                    state.env = spawned.get("env").cloned();
                }
                if let Some(command) = report.get("command") {
                    state.commands.push(command.clone());
                }
                if let Some(pushed) = report["pushed"].as_u64() {
                    state.pushed = pushed;
                }
                if let Some(signal) = report["signal"].as_str() {
                    state.signals.push(signal.to_owned());
                }
                drop(state);
                fake.changed.notify_one();
            }
        });
    }

    async fn wait_until(&self, condition: impl Fn(&Reports) -> bool, what: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let changed = self.changed.notified();
            if condition(&self.state.borrow()) {
                return;
            }
            if timeout_at(deadline, changed).await.is_err() && !condition(&self.state.borrow()) {
                panic!("The scripted Pi process did not {what}");
            }
        }
    }

    async fn control(&self, message: Value) {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        let mut line = message;
        line["id"] = json!(id);
        let mut bytes = serde_json::to_vec(&line).unwrap();
        bytes.push(b'\n');
        self.control.lock().await.write_all(&bytes).await.unwrap();
        // The process acknowledges once the output is in the runtime's pipes.
        self.wait_until(|reports| reports.pushed >= id, "accept pushed output")
            .await;
    }

    pub fn args(&self) -> Vec<String> {
        self.state.borrow().args.clone().unwrap()
    }

    pub fn commands(&self) -> Vec<Value> {
        self.state.borrow().commands.clone()
    }

    /// The first command of the type.
    pub fn command(&self, kind: &str) -> Option<Value> {
        self.commands()
            .into_iter()
            .find(|command| command["type"] == kind)
    }

    /// The `PI_` variables the process started with.
    pub fn environment(&self) -> Value {
        self.state.borrow().env.clone().unwrap_or(Value::Null)
    }

    /// Whether the runtime has signaled the process.
    pub fn killed(&self) -> bool {
        !self.state.borrow().signals.is_empty()
    }

    pub fn signals(&self) -> Vec<String> {
        self.state.borrow().signals.clone()
    }

    pub fn disconnected(&self) -> bool {
        self.state.borrow().disconnected
    }

    pub async fn wait_for_command(&self, kind: &str) -> Value {
        self.wait_until(
            |reports| {
                reports
                    .commands
                    .iter()
                    .any(|command| command["type"] == kind)
            },
            &format!("receive the {kind} command"),
        )
        .await;
        self.command(kind).unwrap()
    }

    pub async fn wait_killed(&self) {
        self.wait_until(|reports| !reports.signals.is_empty(), "receive a signal")
            .await;
    }

    pub async fn wait_disconnected(&self) {
        self.wait_until(|reports| reports.disconnected, "exit")
            .await;
    }

    pub async fn push_event(&self, event: Value) {
        self.control(json!({ "event": event })).await;
    }

    /// Several protocol lines in one stdout write.
    pub async fn push_raw(&self, lines: Vec<Value>) {
        let raw = lines
            .iter()
            .map(serde_json::to_string)
            .collect::<serde_json::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        self.control(json!({ "raw": raw })).await;
    }

    pub async fn push_raw_line(&self, line: &str) {
        self.control(json!({ "raw": line })).await;
    }

    pub async fn push_stderr(&self, text: &str) {
        self.control(json!({ "stderr": text })).await;
    }

    pub async fn set_steering(&self, steering: &[&str]) {
        self.control(json!({ "steering": steering })).await;
    }

    pub async fn set_behavior(&self, behavior: Value) {
        self.control(json!({ "behavior": behavior })).await;
    }

    pub async fn close(&self, code: i32) {
        self.control(json!({ "close": code })).await;
    }
}

/// Collects what an operation publishes, keeping the run's steerability apart
/// from its transcript events like the original `collectOperation`.
pub struct Collected {
    events: RefCell<Vec<Value>>,
    steerable: Cell<usize>,
    changed: Notify,
}

pub fn collect(run_id: impl Into<String>) -> (AgentRuntimeOperation, Rc<Collected>) {
    let collected = Rc::new(Collected {
        events: RefCell::default(),
        steerable: Cell::new(0),
        changed: Notify::new(),
    });
    let publisher = collected.clone();
    (
        AgentRuntimeOperation {
            run_id: run_id.into(),
            publish: Rc::new(move |event| publisher.record(event)),
        },
        collected,
    )
}

impl Collected {
    fn record(&self, event: AgentRuntimeEvent) {
        if matches!(event, AgentRuntimeEvent::Steerable) {
            self.steerable.set(self.steerable.get() + 1);
        } else {
            self.events.borrow_mut().push(describe(event));
        }
        self.changed.notify_one();
    }

    pub fn events(&self) -> Vec<Value> {
        self.events.borrow().clone()
    }

    /// The last published event; panics when nothing was published.
    pub fn last(&self) -> Value {
        self.events().pop().expect("nothing was published")
    }

    /// Every row of every `rows` event.
    pub fn rows(&self) -> Vec<Value> {
        self.events()
            .iter()
            .filter(|event| event["type"] == "rows")
            .flat_map(|event| event["rows"].as_array().cloned().unwrap_or_default())
            .collect()
    }

    pub fn steerable(&self) -> usize {
        self.steerable.get()
    }

    pub async fn wait_for_events(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        loop {
            let changed = self.changed.notified();
            if self.events.borrow().len() >= count {
                return;
            }
            assert!(
                timeout_at(deadline, changed).await.is_ok(),
                "Pi did not publish {count} events"
            );
        }
    }

    pub async fn wait_for_steerable(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        loop {
            let changed = self.changed.notified();
            if self.steerable.get() >= count {
                return;
            }
            assert!(
                timeout_at(deadline, changed).await.is_ok(),
                "Pi did not publish steerability"
            );
        }
    }
}

/// The shape of an event on the original `AgentRuntimeEvent` contract.
pub fn describe(event: AgentRuntimeEvent) -> Value {
    match event {
        AgentRuntimeEvent::Rows { rows } => json!({
            "type": "rows",
            "rows": rows
                .iter()
                .map(serde_json::to_value)
                .collect::<serde_json::Result<Vec<_>>>()
                .unwrap(),
        }),
        AgentRuntimeEvent::RunEnded {
            run_id, outcome, ..
        } => match outcome {
            ProviderRunOutcome::Finished { final_response } => {
                let mut event = json!({
                    "type": "run-ended",
                    "runId": run_id,
                    "outcome": "finished",
                });
                if let Some(final_response) = final_response {
                    event["finalResponse"] = serde_json::to_value(final_response).unwrap();
                }
                event
            }
            ProviderRunOutcome::Failed { error } => json!({
                "type": "run-ended",
                "runId": run_id,
                "outcome": "failed",
                "error": error.map(|AgentRunFailureDetail { code, message }| json!({
                    "code": code,
                    "message": message,
                })),
            }),
        },
        AgentRuntimeEvent::Steerable => json!({ "type": "steerable" }),
        AgentRuntimeEvent::Session { .. } => json!({ "type": "session" }),
        AgentRuntimeEvent::Notice { .. } => json!({ "type": "notice" }),
        AgentRuntimeEvent::Permission { .. } => json!({ "type": "permission" }),
    }
}

/// The `run-ended` events only.
pub fn run_ended(collected: &Collected) -> Vec<Value> {
    collected
        .events()
        .into_iter()
        .filter(|event| event["type"] == "run-ended")
        .collect()
}

/// A finalized assistant text message.
pub fn assistant(text: &str) -> Value {
    json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": [{ "type": "text", "text": text }],
            "stopReason": "stop",
            "timestamp": 0,
        },
    })
}

pub fn settled() -> Value {
    json!({ "type": "agent_settled" })
}

/// Whether `actual` contains `expected` at every key `expected` names, like the
/// original `toMatchObject` and `objectContaining`.
pub fn matches(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            expected.iter().all(|(key, expected)| {
                actual
                    .get(key)
                    .is_some_and(|actual| matches(actual, expected))
            })
        }
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual.iter().zip(expected).all(|(a, e)| matches(a, e))
        }
        _ => actual == expected,
    }
}

pub fn assert_matches(actual: &Value, expected: &Value) {
    assert!(
        matches(actual, expected),
        "expected {actual} to match {expected}"
    );
}

pub fn assert_contains(value: &Value, text: &str) {
    let Some(value) = value.as_str() else {
        panic!("expected a string containing {text:?}, found {value}");
    };
    assert!(
        value.contains(text),
        "expected {value:?} to contain {text:?}"
    );
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

/// Keeps every log call of a run so tests can assert on diagnostics.
#[derive(Default)]
pub struct RecordingLogger {
    calls: RefCell<Vec<(Level, String, Value)>>,
}

impl AgentLogger for RecordingLogger {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(Level::Debug, message, fields);
    }

    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(Level::Info, message, fields);
    }

    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(Level::Warn, message, fields);
    }

    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(Level::Error, message, fields);
    }
}

impl RecordingLogger {
    fn record(&self, level: Level, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        let fields = fields.map(|fields| {
            Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), value.as_value().clone()))
                    .collect(),
            )
        });
        self.calls
            .borrow_mut()
            .push((level, message.to_owned(), fields.unwrap_or(Value::Null)));
    }

    pub fn calls(&self) -> Vec<(Level, String, Value)> {
        self.calls.borrow().clone()
    }

    pub fn warnings(&self) -> Vec<(String, Value)> {
        self.calls()
            .iter()
            .filter(|(level, _, _)| *level == Level::Warn)
            .map(|(_, message, fields)| (message.clone(), fields.clone()))
            .collect()
    }

    /// Every log call of every level as one JSON document.
    pub fn diagnostics(&self) -> String {
        let calls = self.calls.borrow();
        let calls = calls
            .iter()
            .map(|(level, message, fields)| json!([format!("{level:?}"), message, fields]))
            .collect::<Vec<_>>();
        serde_json::to_string(&calls).unwrap()
    }
}

/// Lets the event loop and the process pipes drain, like the original
/// `settleIo`.
pub async fn settle_io() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    sleep(Duration::from_millis(10)).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

pub fn launch<T: 'static>(future: impl Future<Output = T> + 'static) -> JoinHandle<T> {
    tokio::task::spawn_local(future)
}

/// Runs a turn as its own task, like an unawaited original `runTurn`.
pub fn spawn_turn(
    runtime: PiRpcRuntime,
    request: PiResumeRequest,
) -> JoinHandle<ExecutorResult<()>> {
    launch(async move { runtime.run_turn(request).await })
}

/// Runs a new session as its own task, like an unawaited original `startSession`.
pub fn spawn_start(
    runtime: PiRpcRuntime,
    request: PiStartRequest,
) -> JoinHandle<ExecutorResult<PiStartedSession>> {
    launch(async move { runtime.start_session(request).await })
}

pub async fn joined<T>(handle: JoinHandle<T>) -> T {
    timeout(WAIT, handle).await.unwrap().unwrap()
}
