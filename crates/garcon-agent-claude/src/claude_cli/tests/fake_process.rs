// An in-memory Claude CLI process for the runtime tests. It mirrors the fake that
// the original's `cli-runtime` and `abort-timer` tests install in place of
// `Bun.spawn`: a controllable stdout stream, a recording stdin, an exit the test
// resolves, and a kill that resolves it with SIGTERM's 143.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::Future,
    io,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use futures::FutureExt;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, AgentRuntimeOperation, PrepareDelivery, ProviderRunOutcome,
    RuntimePermissionResponse, RuntimeSteerRequest, RuntimeSteerTarget, runtime_operation,
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    host::AgentLogger, producer::AgentFinalResponse, resources::ExecutorResult,
    services::AgentSteerResult,
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::oneshot,
    task::{JoinHandle, LocalSet},
};
use tokio_util::sync::CancellationToken;

use crate::{
    claude_cli::ClaudeCli,
    cli_process_transport::{
        ClaudeProcessOptions, ClaudeProcessSignal, ClaudeSubprocess, override_subprocess_spawn,
    },
    runtime_types::{ClaudeExecutionRequest, ClaudeResumeRequest, ClaudeStartRequest},
};

pub const CHAT_ID: &str = "chat-1";
pub const PROJECT_PATH: &str = "/tmp";
pub const RUN_ID: &str = "run-default";

type ControlResponder = Box<dyn Fn(&Value, usize) -> Option<Value>>;
type KillResponder = Box<dyn Fn(ClaudeProcessSignal) -> Option<i32>>;

#[derive(Default)]
struct OutputState {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
    failure: Option<String>,
    waker: Option<Waker>,
}

#[derive(Clone, Default)]
pub struct FakeOutput(Rc<RefCell<OutputState>>);

impl FakeOutput {
    /// Appends `text`, unless the stream already closed.
    pub fn write(&self, text: &str) {
        let mut output = self.0.borrow_mut();
        if output.closed {
            return;
        }
        output.chunks.push_back(text.as_bytes().to_vec());
        wake(&mut output);
    }

    pub fn close(&self) {
        let mut output = self.0.borrow_mut();
        output.closed = true;
        wake(&mut output);
    }

    pub fn fail(&self, message: &str) {
        let mut output = self.0.borrow_mut();
        output.failure = Some(message.to_owned());
        wake(&mut output);
    }
}

fn wake(output: &mut OutputState) {
    if let Some(waker) = output.waker.take() {
        waker.wake();
    }
}

impl AsyncRead for FakeOutput {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut output = self.0.borrow_mut();
        if let Some(chunk) = output.chunks.pop_front() {
            let count = chunk.len().min(buf.remaining());
            buf.put_slice(&chunk[..count]);
            if count < chunk.len() {
                output.chunks.push_front(chunk[count..].to_vec());
            }
            return Poll::Ready(Ok(()));
        }
        if let Some(failure) = output.failure.take() {
            return Poll::Ready(Err(io::Error::other(failure)));
        }
        if output.closed {
            return Poll::Ready(Ok(()));
        }
        output.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

struct Process {
    stdout: FakeOutput,
    exit: RefCell<Option<oneshot::Sender<Result<i32, String>>>>,
    exited: Cell<Option<i32>>,
    killed: Cell<bool>,
    signals: RefCell<Vec<ClaudeProcessSignal>>,
    hold_exit: Cell<bool>,
    on_kill: RefCell<Option<KillResponder>>,
}

impl Process {
    fn finish(&self, code: i32) {
        if self.exited.replace(Some(code)).is_some() {
            return;
        }
        self.stdout.close();
        self.send(code);
    }

    fn send(&self, code: i32) {
        if let Some(exit) = self.exit.borrow_mut().take() {
            let _ = exit.send(Ok(code));
        }
    }
}

struct InputState {
    pending: Vec<u8>,
    lines: Vec<Value>,
    ends: usize,
    fail_next: Option<String>,
    fail_subtypes: Vec<String>,
    auto_controls: bool,
    respond: Option<ControlResponder>,
}

struct FakeInput {
    state: Rc<RefCell<InputState>>,
    process: Rc<Process>,
}

impl FakeInput {
    fn accept(&self, line: &str) -> io::Result<()> {
        let message: Value = garcon_js::json::from_str(line).unwrap();
        let control = message["type"] == "control_request";
        let response = {
            let mut state = self.state.borrow_mut();
            let subtype = message["request"]["subtype"].as_str().unwrap_or_default();
            if control && state.fail_subtypes.iter().any(|failed| failed == subtype) {
                return Err(io::Error::other(format!("{subtype} stdin failed")));
            }
            state.lines.push(message.clone());
            if !control || !state.auto_controls {
                None
            } else {
                let written = state
                    .lines
                    .iter()
                    .filter(|line| line["type"] == "user")
                    .count();
                state
                    .respond
                    .as_ref()
                    .and_then(|respond| respond(&message["request"], written))
            }
        };
        if let Some(mut response) = response {
            response["request_id"] = message["request_id"].clone();
            self.process.stdout.write(&format!(
                "{}\n",
                json!({ "type": "control_response", "response": response })
            ));
        }
        Ok(())
    }
}

impl AsyncWrite for FakeInput {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let lines = {
            let mut state = self.state.borrow_mut();
            if let Some(failure) = state.fail_next.take() {
                return Poll::Ready(Err(io::Error::other(failure)));
            }
            state.pending.extend_from_slice(bytes);
            let mut lines = Vec::new();
            while let Some(end) = state.pending.iter().position(|&byte| byte == b'\n') {
                lines.push(String::from_utf8_lossy(&state.pending[..end]).into_owned());
                state.pending.drain(..=end);
            }
            lines
        };
        for line in &lines {
            self.accept(line)?;
        }
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.state.borrow_mut().ends += 1;
        if !self.process.hold_exit.get() {
            self.process.finish(0);
        }
        Poll::Ready(Ok(()))
    }
}

/// The fake CLI process that one of the original's tests hands to `Bun.spawn`.
pub struct FakeClaude {
    pub stdout: FakeOutput,
    stderr: FakeOutput,
    process: Rc<Process>,
    input: Rc<RefCell<InputState>>,
    started: RefCell<Option<String>>,
}

impl FakeClaude {
    pub fn new() -> Rc<Self> {
        let stdout = FakeOutput::default();
        let stderr = FakeOutput::default();
        stderr.close();
        let (exit, _exited) = oneshot::channel();
        Rc::new(Self {
            stdout: stdout.clone(),
            stderr,
            started: RefCell::new(None),
            process: Rc::new(Process {
                stdout,
                exit: RefCell::new(Some(exit)),
                exited: Cell::new(None),
                killed: Cell::new(false),
                signals: RefCell::new(Vec::new()),
                hold_exit: Cell::new(false),
                on_kill: RefCell::new(None),
            }),
            input: Rc::new(RefCell::new(InputState {
                pending: Vec::new(),
                lines: Vec::new(),
                ends: 0,
                fail_next: None,
                fail_subtypes: Vec::new(),
                auto_controls: true,
                respond: Some(Box::new(
                    |request: &Value, _: usize| match request["subtype"].as_str() {
                        Some("initialize") => {
                            Some(json!({ "subtype": "success", "response": { "commands": [] } }))
                        }
                        Some("set_model") => Some(json!({ "subtype": "success", "response": {} })),
                        _ => None,
                    },
                )),
            })),
        })
    }

    fn set_controls(self: Rc<Self>, auto: bool, respond: Option<ControlResponder>) -> Rc<Self> {
        {
            let mut input = self.input.borrow_mut();
            input.auto_controls = auto;
            input.respond = respond;
        }
        self
    }

    /// Answers the controls for which `respond` returns a response. `respond` also
    /// receives how many user messages the process has been written so far.
    pub fn with_controls(
        self: Rc<Self>,
        respond: impl Fn(&Value, usize) -> Option<Value> + 'static,
    ) -> Rc<Self> {
        self.set_controls(true, Some(Box::new(respond)))
    }

    /// Answers no control request until the test writes the response.
    pub fn without_auto_controls(self: Rc<Self>) -> Rc<Self> {
        self.set_controls(false, None)
    }

    /// Leaves the exit unresolved when stdin closes, until the test ends the process.
    pub fn holding_exit(self: Rc<Self>) -> Rc<Self> {
        self.process.hold_exit.set(true);
        self
    }

    /// Lets `on_kill` choose the exit code of a signal, or keep the process alive.
    pub fn killing_with(
        self: Rc<Self>,
        on_kill: impl Fn(ClaudeProcessSignal) -> Option<i32> + 'static,
    ) -> Rc<Self> {
        *self.process.on_kill.borrow_mut() = Some(Box::new(on_kill));
        self
    }

    fn subprocess(&self) -> ClaudeSubprocess {
        let process = self.process.clone();
        // A process that already ended reports it to a late transport at once.
        let exited = match process.exited.get() {
            Some(code) => async move { Ok::<i32, String>(code) }.boxed_local(),
            None => {
                let (exit, exited) = oneshot::channel();
                *process.exit.borrow_mut() = Some(exit);
                async move {
                    exited
                        .await
                        .unwrap_or(Err("the fake Claude CLI process was dropped".into()))
                }
                .boxed_local()
            }
        };
        ClaudeSubprocess {
            stdin: Some(Box::pin(FakeInput {
                state: self.input.clone(),
                process: process.clone(),
            })),
            stdout: Some(Box::pin(self.stdout.clone())),
            stderr: Some(Box::pin(self.stderr.clone())),
            exited,
            pid: None,
            kill: Rc::new(move |signal| {
                process.killed.set(true);
                process.signals.borrow_mut().push(signal);
                let code = process
                    .on_kill
                    .borrow()
                    .as_ref()
                    .and_then(|on_kill| on_kill(signal));
                if let Some(code) = code {
                    process.finish(code);
                }
                Ok(())
            }),
        }
    }

    pub fn push(&self, message: Value) {
        self.stdout.write(&format!("{message}\n"));
    }

    pub fn push_raw(&self, text: &str) {
        self.stdout.write(text);
    }

    pub fn close_stdout(&self) {
        self.stdout.close();
    }

    pub fn fail_stdout(&self, message: &str) {
        self.stdout.fail(message);
    }

    /// Ends the process as its own exit does, closing stdout with it.
    pub fn exit(&self, code: i32) {
        self.process.finish(code);
    }

    /// Ends the process without closing stdout, as a crash does.
    pub fn crash(&self, code: i32) {
        if self.process.exited.replace(Some(code)).is_some() {
            return;
        }
        self.process.send(code);
    }

    pub fn killed(&self) -> bool {
        self.process.killed.get()
    }

    pub fn kill_signals(&self) -> Vec<ClaudeProcessSignal> {
        self.process.signals.borrow().clone()
    }

    pub fn end_count(&self) -> usize {
        self.input.borrow().ends
    }

    pub fn fails_next_write(&self, message: &str) {
        self.input.borrow_mut().fail_next = Some(message.to_owned());
    }

    pub fn rejects_writes_of(&self, subtype: &str) {
        self.input
            .borrow_mut()
            .fail_subtypes
            .push(subtype.to_owned());
    }

    pub fn writes(&self) -> Vec<Value> {
        self.input.borrow().lines.clone()
    }

    pub fn user_messages(&self) -> Vec<Value> {
        self.writes()
            .into_iter()
            .filter(|message| message["type"] == "user")
            .collect()
    }

    pub async fn wait_for_written_user_message(&self) -> Value {
        until(|| !self.user_messages().is_empty()).await;
        self.user_messages().pop().unwrap()
    }

    pub fn latest_input(&self) -> Value {
        self.user_messages()
            .pop()
            .filter(|input| input["uuid"].is_string())
            .expect("Claude input UUID was not written")
    }

    pub fn push_latest_input_lifecycle(&self, state: &str) {
        let input = self.latest_input();
        self.push(
            json!({ "type": "command_lifecycle", "command_uuid": input["uuid"], "state": state }),
        );
    }

    pub fn start_latest_input(&self) {
        self.push_latest_input_lifecycle("started");
    }

    pub fn latest_interrupt(&self) -> Value {
        self.writes()
            .into_iter()
            .rev()
            .find(|message| message["request"]["subtype"] == "interrupt")
            .expect("Claude interrupt request was not written")
    }
}

/// Yields to the runtime until `condition` holds.
pub async fn until(mut condition: impl FnMut() -> bool) {
    for _ in 0..10_000 {
        if condition() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the fake Claude CLI did not reach the expected state");
}

/// Waits for a user message other than the one last started, then starts it.
pub async fn enqueue_input_started(fake: &FakeClaude) -> Value {
    let started = fake.started.borrow().clone();
    until(|| {
        fake.user_messages().last().is_some_and(|message| {
            message["uuid"]
                .as_str()
                .is_some_and(|uuid| Some(uuid) != started.as_deref())
        })
    })
    .await;
    let input = fake.user_messages().pop().unwrap();
    *fake.started.borrow_mut() = input["uuid"].as_str().map(str::to_owned);
    fake.push(
        json!({ "type": "command_lifecycle", "command_uuid": input["uuid"], "state": "started" }),
    );
    input
}

pub fn enqueue_provider_state(fake: &FakeClaude, state: &str) {
    fake.push(json!({ "type": "system", "subtype": "session_state_changed", "state": state }));
}

pub async fn enqueue_result(fake: &FakeClaude) {
    enqueue_input_started(fake).await;
    fake.push(json!({ "type": "result", "is_error": false, "result": "done" }));
    enqueue_provider_state(fake, "idle");
}

pub fn enqueue_assistant_and_result(fake: &FakeClaude, input_uuid: &str, text: &str) {
    fake.push(json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] },
    }));
    fake.push(json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": text,
        "user_message_uuid": input_uuid,
    }));
}

enum Step {
    Process(Rc<FakeClaude>),
    Failure(String),
}

struct Spawned {
    arguments: Vec<String>,
    environment: IndexMap<String, String>,
}

/// Answers every Claude subprocess the runtime starts while `run` executes.
pub struct Spawner {
    next: RefCell<VecDeque<Step>>,
    always: RefCell<Option<Rc<FakeClaude>>>,
    version_probe: RefCell<Option<Rc<FakeClaude>>>,
    spawns: RefCell<Vec<Spawned>>,
}

impl Spawner {
    pub fn shared() -> Rc<Self> {
        Rc::new(Self {
            next: RefCell::default(),
            always: RefCell::new(None),
            version_probe: RefCell::new(None),
            spawns: RefCell::new(Vec::new()),
        })
    }

    /// Hands `process` to the next session spawn.
    pub fn then(&self, process: Rc<FakeClaude>) -> &Self {
        self.next.borrow_mut().push_back(Step::Process(process));
        self
    }

    /// Fails the next session spawn before a process exists.
    pub fn fails_next(&self, message: &str) {
        self.next
            .borrow_mut()
            .push_back(Step::Failure(message.to_owned()));
    }

    /// Hands `process` to every session spawn that has no queued step.
    pub fn always(&self, process: Rc<FakeClaude>) {
        *self.always.borrow_mut() = Some(process);
    }

    /// Leaves the version probe pending until the returned process reports its version.
    pub fn holds_version_probe(&self) -> Rc<FakeClaude> {
        let probe = FakeClaude::new();
        *self.version_probe.borrow_mut() = Some(probe.clone());
        probe
    }

    /// The number of session spawns.
    pub fn count(&self) -> usize {
        self.spawns.borrow().len()
    }

    pub fn arguments(&self, spawn: usize) -> Vec<String> {
        self.spawns.borrow()[spawn].arguments.clone()
    }

    pub fn environment(&self, spawn: usize) -> IndexMap<String, String> {
        self.spawns.borrow()[spawn].environment.clone()
    }

    fn spawn(&self, options: &ClaudeProcessOptions) -> io::Result<ClaudeSubprocess> {
        if options
            .arguments
            .first()
            .is_some_and(|argument| argument == "--version")
        {
            let probe = self.version_probe.borrow().clone().unwrap_or_else(|| {
                let probe = FakeClaude::new();
                probe.push_raw("2.1.238 (Claude Code)\n");
                probe.exit(0);
                probe
            });
            return Ok(probe.subprocess());
        }
        self.spawns.borrow_mut().push(Spawned {
            arguments: options
                .arguments
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect(),
            environment: options
                .environment
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
                .collect(),
        });
        match self.next.borrow_mut().pop_front() {
            Some(Step::Process(process)) => Ok(process.subprocess()),
            Some(Step::Failure(message)) => Err(io::Error::other(message)),
            None => self
                .always
                .borrow()
                .clone()
                .map(|process| process.subprocess())
                .ok_or_else(|| io::Error::other("no fake Claude CLI process was queued")),
        }
    }
}

/// Runs `test` on a local task set with every Claude subprocess answered by `spawner`.
pub async fn run<F: Future>(spawner: Rc<Spawner>, test: F) -> F::Output {
    let local = LocalSet::new();
    let _override = override_subprocess_spawn(Rc::new(move |options| spawner.spawn(options)));
    local.run_until(test).await
}

pub fn runtime(logger: Rc<dyn AgentLogger>) -> Rc<ClaudeCli> {
    ClaudeCli::new(Rc::new(|| "not-spawned".into()), logger)
}

pub fn running(runtime: &ClaudeCli, agent_session_id: &str) -> bool {
    runtime
        .running_sessions()
        .iter()
        .any(|session| session.agent_session_id == agent_session_id)
}

fn execution_request(operation: AgentRuntimeOperation) -> ClaudeExecutionRequest {
    ClaudeExecutionRequest {
        chat_id: CHAT_ID.into(),
        project_path: PROJECT_PATH.into(),
        model: "sonnet".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        claude_thinking_mode: None,
        execution_admission: None,
        command: "hello".into(),
        images: Vec::new(),
        env_overrides: None,
        operation,
    }
}

pub fn start_request(
    agent_session_id: &str,
    operation: AgentRuntimeOperation,
) -> ClaudeStartRequest {
    ClaudeStartRequest {
        execution: execution_request(operation),
        agent_session_id: agent_session_id.into(),
        on_session_activated: None,
    }
}

pub fn resume_request(
    agent_session_id: &str,
    operation: AgentRuntimeOperation,
) -> ClaudeResumeRequest {
    ClaudeResumeRequest {
        execution: execution_request(operation),
        agent_session_id: agent_session_id.into(),
        native_path: None,
    }
}

pub fn start(
    runtime: &Rc<ClaudeCli>,
    request: ClaudeStartRequest,
) -> JoinHandle<ExecutorResult<String>> {
    let runtime = runtime.clone();
    tokio::task::spawn_local(async move { runtime.start_claude_cli_session(request).await })
}

pub fn resume(
    runtime: &Rc<ClaudeCli>,
    request: ClaudeResumeRequest,
) -> JoinHandle<ExecutorResult<()>> {
    let runtime = runtime.clone();
    tokio::task::spawn_local(async move { runtime.run_claude_turn(request).await })
}

pub fn abort(runtime: &Rc<ClaudeCli>, agent_session_id: &str) -> JoinHandle<ExecutorResult<bool>> {
    let runtime = runtime.clone();
    let agent_session_id = agent_session_id.to_owned();
    tokio::task::spawn_local(async move { runtime.abort_session(&agent_session_id).await })
}

pub fn steer_request(
    target: Option<RuntimeSteerTarget>,
    prepare_delivery: PrepareDelivery,
) -> RuntimeSteerRequest {
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: CHAT_ID.into(),
        project_path: PROJECT_PATH.into(),
        agent_session_id: "expected-session".into(),
        native_session: None,
        target,
        input: "focus on the failing test".into(),
        client_message_id: "message-steer".into(),
        prepare_delivery,
    }
}

/// A delivery preparation that completes when the test releases or fails it.
#[derive(Clone, Default)]
pub struct Preparation(Rc<PreparationState>);

#[derive(Default)]
struct PreparationState {
    gate: CancellationToken,
    calls: Cell<usize>,
    failure: RefCell<Option<String>>,
}

impl Preparation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prepare(&self) -> PrepareDelivery {
        let state = self.0.clone();
        Rc::new(move || {
            let state = state.clone();
            Box::pin(async move {
                state.calls.set(state.calls.get() + 1);
                state.gate.cancelled().await;
                match state.failure.borrow().as_deref() {
                    Some(message) => Err(message.to_owned().into()),
                    None => Ok(()),
                }
            })
        })
    }

    pub fn calls(&self) -> usize {
        self.0.calls.get()
    }

    pub fn release(&self) {
        self.0.gate.cancel();
    }

    pub fn fail(&self, message: &str) {
        *self.0.failure.borrow_mut() = Some(message.to_owned());
        self.0.gate.cancel();
    }
}

pub fn prepared() -> PrepareDelivery {
    Rc::new(|| Box::pin(async { Ok(()) }))
}

/// The events one run publishes, with the projections the original's helpers return.
#[derive(Clone, Default)]
pub struct Events(Rc<RefCell<Vec<AgentRuntimeEvent>>>);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Finished(Option<String>),
    Failed(String),
}

impl Events {
    pub fn operation(&self, run_id: &str) -> AgentRuntimeOperation {
        let events = self.0.clone();
        runtime_operation(
            run_id.into(),
            Rc::new(move |event| events.borrow_mut().push(event)),
        )
    }

    pub fn types(&self) -> Vec<&'static str> {
        self.0
            .borrow()
            .iter()
            .map(|event| match event {
                AgentRuntimeEvent::Rows { .. } => "rows",
                AgentRuntimeEvent::Session { .. } => "session",
                AgentRuntimeEvent::Notice { .. } => "notice",
                AgentRuntimeEvent::Permission { .. } => "permission",
                AgentRuntimeEvent::RunEnded { .. } => "run-ended",
                AgentRuntimeEvent::Steerable => "steerable",
                AgentRuntimeEvent::PublicationGap => "publication-gap",
            })
            .collect()
    }

    /// Each terminal event as its run and outcome; a final response keeps only its text.
    pub fn terminal(&self) -> Vec<(String, Outcome)> {
        self.0
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Finished { final_response },
                    ..
                } => Some((
                    run_id.clone(),
                    Outcome::Finished(final_response.as_ref().map(|response| match response {
                        AgentFinalResponse::Text { text }
                        | AgentFinalResponse::LiteralText { text } => text.clone(),
                    })),
                )),
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Failed { error },
                    ..
                } => Some((
                    run_id.clone(),
                    Outcome::Failed(
                        error
                            .as_ref()
                            .and_then(|error| error.message.clone())
                            .unwrap_or_default(),
                    ),
                )),
                _ => None,
            })
            .collect()
    }

    /// The kind of each permission lifecycle.
    pub fn permission_kinds(&self) -> Vec<String> {
        self.permissions()
            .iter()
            .map(|lifecycle| lifecycle["kind"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    pub fn failures(&self) -> Vec<String> {
        self.terminal()
            .into_iter()
            .filter_map(|(_, outcome)| match outcome {
                Outcome::Failed(message) => Some(message),
                Outcome::Finished(_) => None,
            })
            .collect()
    }

    /// Each published chat message as the JSON that crosses the wire.
    pub fn messages(&self) -> Vec<Value> {
        self.0
            .borrow()
            .iter()
            .flat_map(|event| match event {
                AgentRuntimeEvent::Rows { rows } => rows
                    .iter()
                    .map(|row| serde_json::to_value(&row.message).unwrap())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    pub fn contents(&self) -> Vec<Option<String>> {
        self.messages()
            .iter()
            .map(|message| message["content"].as_str().map(str::to_owned))
            .collect()
    }

    /// The lifecycle of each permission event, serialized without its decision.
    pub fn permissions(&self) -> Vec<Value> {
        self.0
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Permission { lifecycle, .. } => {
                    serde_json::to_value(lifecycle).ok()
                }
                _ => None,
            })
            .collect()
    }

    pub fn decision(&self, index: usize) -> Rc<dyn RuntimePermissionResponse> {
        self.0
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Permission { decision, .. } => decision.clone(),
                _ => None,
            })
            .nth(index)
            .expect("a pending permission decision")
    }
}

/// Whether `actual` contains `expected` as the original's `toMatchObject` compares.
pub fn matches(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, value)| actual.get(key).is_some_and(|actual| matches(actual, value))),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| matches(actual, expected))
        }
        _ => actual == expected,
    }
}

/// Asserts each published value against its expected subset, as `toMatchObject` does.
pub fn assert_matches(actual: &[Value], expected: &[Value]) {
    assert!(
        matches(
            &Value::Array(actual.to_vec()),
            &Value::Array(expected.to_vec())
        ),
        "{actual:#?}\ndoes not match\n{expected:#?}"
    );
}

/// Asserts the fields of the first log call at `level` with `message` against `expected`.
pub fn assert_logged(logger: &Recorder, level: &str, message: &str, expected: Value) {
    let fields = logger
        .fields(level, message)
        .unwrap_or_else(|| panic!("no {level} log named {message}"));
    assert!(
        matches(&fields, &expected),
        "{fields:#?}\ndoes not match\n{expected:#?}"
    );
}

pub fn quiet() -> AgentRuntimeOperation {
    runtime_operation(RUN_ID.into(), Rc::new(|_| {}))
}

struct Log {
    level: &'static str,
    message: String,
    fields: Option<IndexMap<String, Opaque>>,
}

/// A logger that keeps every call.
#[derive(Default)]
pub struct Recorder(Rc<RefCell<Vec<Log>>>);

impl AgentLogger for Recorder {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record("debug", message, fields);
    }
    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record("info", message, fields);
    }
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record("warn", message, fields);
    }
    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record("error", message, fields);
    }
}

impl Recorder {
    fn record(
        &self,
        level: &'static str,
        message: &str,
        fields: Option<&IndexMap<String, Opaque>>,
    ) {
        self.0.borrow_mut().push(Log {
            level,
            message: message.to_owned(),
            fields: fields.cloned(),
        });
    }

    /// The message and serialized fields of each call at `level`.
    pub fn at(&self, level: &str) -> Vec<(String, Value)> {
        self.0
            .borrow()
            .iter()
            .filter(|log| log.level == level)
            .map(|log| {
                (
                    log.message.clone(),
                    log.fields.as_ref().map_or(Value::Null, |fields| {
                        garcon_js::json::from_slice(&serde_json::to_vec(fields).unwrap()).unwrap()
                    }),
                )
            })
            .collect()
    }

    /// The fields of the first call at `level` with `message`.
    pub fn fields(&self, level: &str, message: &str) -> Option<Value> {
        self.at(level)
            .into_iter()
            .find(|(logged, _)| logged == message)
            .map(|(_, fields)| fields)
    }

    /// Every call as JSON, to assert that a value was never logged.
    pub fn text(&self) -> String {
        ["debug", "info", "warn", "error"]
            .iter()
            .map(|level| serde_json::to_string(&self.at(level)).unwrap())
            .collect()
    }
}

/// The steer result as the JSON the original compares it with.
pub fn steer_outcome(result: ExecutorResult<AgentSteerResult>) -> Value {
    serde_json::to_value(result.unwrap()).unwrap()
}
