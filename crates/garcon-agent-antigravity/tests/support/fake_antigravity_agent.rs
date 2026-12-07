//! Ports the `FakeAntigravityAgent` of
//! `server-agents/antigravity/src/agents/antigravity/__tests__/runtime.test.ts` (TypeScript reference):
//! an ACP process without a process that speaks the agy 1.5 shapes the runtime
//! depends on. Each spawn is a fresh process and later frames go to the newest
//! one; the test shapes its replies, pipes and exit.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    io,
    ops::Deref,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use futures::FutureExt;
use futures::future::{LocalBoxFuture, Shared};
use garcon_agents_common::acp::transport::{
    AcpProcess, AcpSignal, AcpStdin, AcpStdinHandle, ExitedFuture, StdinReport,
};
use garcon_js::{json::parse, json::stringify, number_to_string, trim};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::oneshot,
    task::spawn_local,
    time::{Duration, sleep},
};

pub const AGY_STEER_REFUSAL: &str = "Can't add this prompt to session: the running prompt is waiting for a permission or question answer; answer it or send session/cancel, then send this prompt again";

/// A promise the test resolves or rejects: `Promise.withResolvers`.
type Settled<T> = Result<T, Rc<io::Error>>;
type Resolver<T> = Rc<RefCell<Option<oneshot::Sender<Settled<T>>>>>;

pub struct Deferred<T> {
    sender: Resolver<T>,
    future: Shared<LocalBoxFuture<'static, Settled<T>>>,
}

impl<T: Clone + 'static> Clone for Deferred<T> {
    fn clone(&self) -> Self {
        Self {
            sender: Rc::clone(&self.sender),
            future: self.future.clone(),
        }
    }
}

impl<T: Clone + 'static> Deferred<T> {
    pub fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        let waiting: LocalBoxFuture<'static, Result<T, Rc<io::Error>>> = Box::pin(async move {
            receiver
                .await
                .map_err(|_| Rc::new(io::Error::other("the resolver was dropped")))?
        });
        Self {
            sender: Rc::new(RefCell::new(Some(sender))),
            future: waiting.shared(),
        }
    }

    pub fn resolve(&self, value: T) {
        if let Some(sender) = self.sender.borrow_mut().take() {
            let _ = sender.send(Ok(value));
        }
    }

    pub fn reject(&self, message: &str) {
        if let Some(sender) = self.sender.borrow_mut().take() {
            let _ = sender.send(Err(Rc::new(io::Error::other(message.to_owned()))));
        }
    }
}

impl<T: Clone + 'static> Future for Deferred<T> {
    type Output = Result<T, Rc<io::Error>>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.future).poll(context)
    }
}

/// What a rejected promise reports as an I/O error.
pub fn settled_error(error: Rc<io::Error>) -> io::Error {
    io::Error::other(error.to_string())
}

/// A request id as `String(id)` prints it.
fn id_text(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        Value::Number(number) => number_to_string(number.as_f64().unwrap_or(0.0)),
        _ => "null".to_owned(),
    }
}

fn models() -> Value {
    json!({
        "currentModelId": "gemini-test-low",
        "availableModels": [
            { "modelId": "gemini-test-low", "name": "Gemini Test (Low)" },
            { "modelId": "gemini-test-high", "name": "Gemini Test (High)" },
        ],
    })
}

fn mode_values() -> Vec<Value> {
    [
        json!({ "value": "default" }),
        json!({ "value": "accept-edits" }),
        json!({ "value": "plan" }),
    ]
    .into()
}

fn mode_option() -> Value {
    json!({
        "id": "mode",
        "name": "Mode",
        "category": "mode",
        "type": "select",
        "currentValue": "default",
        "options": mode_values(),
    })
}

pub fn permission_options() -> Value {
    json!([
        { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
        { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
    ])
}

/// Delays or drops the reply to `session/cancel`, as a slow or unresponsive agent would.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CancelReply {
    Immediate,
    Deferred,
    Ignored,
}

type Script = Rc<dyn Fn(&FakeAntigravityAgent, &str)>;

struct ProcessStreams {
    stdout: Rc<RefCell<FakePipe>>,
    stderr: Rc<RefCell<FakePipe>>,
}

struct CurrentProcess {
    streams: Rc<ProcessStreams>,
    exited: Deferred<i32>,
}

pub struct AgentState {
    pub received: RefCell<Vec<Value>>,
    pub sessions: RefCell<BTreeSet<String>>,
    next_session: Cell<u32>,
    session_models: RefCell<BTreeMap<String, String>>,
    // When set, sessions offer only these models, as another account would.
    pub resume_available_models: RefCell<Value>,
    current: RefCell<Option<Rc<CurrentProcess>>>,
    batched: RefCell<Option<Vec<Value>>>,
    open_prompt: RefCell<Option<(Value, String)>>,
    unanswered_permissions: RefCell<BTreeSet<String>>,
    // When set, a prompt sent during a turn is refused, as agy refuses one while a permission is unanswered.
    pub refuses_overlapping_prompts: Cell<bool>,
    pub manual_replies: Cell<bool>,
    pub overlap_reply_gate: RefCell<Option<Deferred<()>>>,
    script: RefCell<Script>,
    pub cancel_reply: Cell<CancelReply>,
    pub resume_config_options: RefCell<Option<Vec<Value>>>,
    pub mode_options: RefCell<Vec<Value>>,
    pub config_reply: RefCell<Option<Value>>,
    // When set, `session/resume` fails with this internal error.
    pub resume_failure: RefCell<Option<String>>,
    // When set, `session/resume` replies only after this settles.
    pub resume_gate: RefCell<Option<Deferred<()>>>,
    pub new_session_gate: RefCell<Option<Deferred<()>>>,
    pub new_session_failure: RefCell<Option<String>>,
    // When set, `session/new` reports these config options instead of the mode option.
    pub new_session_config_options: RefCell<Option<Value>>,
    pub processes_killed: Cell<u32>,
    pub capabilities: RefCell<Value>,
    pub auth_methods: RefCell<Vec<Value>>,
    pub resume_error_code: Cell<i64>,
    // When set, `session/set_config_option` replies only after this settles.
    pub config_reply_gate: RefCell<Option<Deferred<()>>>,
    pub prompt_flush: RefCell<Option<Deferred<usize>>>,
    pub exit_after_kill: RefCell<Option<Deferred<()>>>,
}

#[derive(Clone)]
pub struct FakeAntigravityAgent(Rc<AgentState>);

impl Default for FakeAntigravityAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for FakeAntigravityAgent {
    type Target = AgentState;

    fn deref(&self) -> &AgentState {
        &self.0
    }
}

impl FakeAntigravityAgent {
    pub fn new() -> Self {
        Self(Rc::new(AgentState {
            received: RefCell::default(),
            sessions: RefCell::default(),
            next_session: Cell::new(1),
            session_models: RefCell::default(),
            resume_available_models: RefCell::new(models()["availableModels"].clone()),
            current: RefCell::new(None),
            batched: RefCell::new(None),
            open_prompt: RefCell::new(None),
            unanswered_permissions: RefCell::default(),
            refuses_overlapping_prompts: Cell::new(false),
            manual_replies: Cell::new(false),
            overlap_reply_gate: RefCell::new(None),
            script: RefCell::new(Rc::new(|_, _| {})),
            cancel_reply: Cell::new(CancelReply::Immediate),
            resume_config_options: RefCell::new(Some(vec![mode_option()])),
            mode_options: RefCell::new(mode_values()),
            config_reply: RefCell::new(None),
            resume_failure: RefCell::new(None),
            resume_gate: RefCell::new(None),
            new_session_gate: RefCell::new(None),
            new_session_failure: RefCell::new(None),
            new_session_config_options: RefCell::new(None),
            processes_killed: Cell::new(0),
            capabilities: RefCell::new(json!({
                "loadSession": true,
                "sessionCapabilities": { "resume": {} },
            })),
            auth_methods: RefCell::new(vec![json!({ "id": "oauth-personal" })]),
            resume_error_code: Cell::new(-32603),
            config_reply_gate: RefCell::new(None),
            prompt_flush: RefCell::new(None),
            exit_after_kill: RefCell::new(None),
        }))
    }

    /// A session an earlier process opened, as `agent.sessions.add(id)`.
    pub fn add_session(&self, id: &str) {
        self.sessions.borrow_mut().insert(id.to_owned());
    }

    pub fn received(&self) -> Vec<Value> {
        self.received.borrow().clone()
    }

    pub fn requests(&self, method: &str) -> Vec<Value> {
        self.received()
            .into_iter()
            .filter(|frame| frame["method"] == method)
            .collect()
    }

    pub fn received_methods(&self) -> Vec<String> {
        self.received()
            .iter()
            .filter_map(|frame| frame["method"].as_str().map(str::to_owned))
            .collect()
    }

    /// The frames that answer the request `id`.
    pub fn answers(&self, id: &str) -> Vec<Value> {
        self.received()
            .into_iter()
            .filter(|frame| frame["id"] == id)
            .collect()
    }

    /// The `result` of the first frame that answers the request `id`.
    pub fn result_for(&self, id: &str) -> Option<Value> {
        self.answers(id).into_iter().next()?.get("result").cloned()
    }

    pub fn on_prompt(&self, script: impl Fn(&Self, &str) + 'static) {
        *self.script.borrow_mut() = Rc::new(script);
    }

    pub fn update(&self, session_id: &str, update: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update },
        }));
    }

    pub fn request_permission(&self, session_id: &str, tool_call_id: &str) {
        self.request_permission_with(session_id, tool_call_id, permission_options());
    }

    /// `requestPermission(sessionId, toolCallId, options)`.
    pub fn request_permission_with(&self, session_id: &str, tool_call_id: &str, options: Value) {
        self.request_tool_permission(
            session_id,
            json!({
                "toolCallId": tool_call_id,
                "name": "run_command",
                "kind": "execute",
                "status": "pending",
                "rawInput": { "CommandLine": "echo synthetic" },
            }),
            options,
            "permission-1",
        );
    }

    pub fn stderr(&self, line: &str) {
        self.current_stderr(|stderr| stderr.enqueue(format!("{line}\n").as_bytes()));
    }

    pub fn request_tool_permission(
        &self,
        session_id: &str,
        tool_call: Value,
        options: Value,
        id: &str,
    ) {
        self.unanswered_permissions
            .borrow_mut()
            .insert(id.to_owned());
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": { "sessionId": session_id, "toolCall": tool_call, "options": options },
        }));
    }

    pub fn fail_prompt(&self, message: &str) {
        let id = self.take_open_prompt().0;
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": message } }),
        );
    }

    pub fn end_prompt(&self, stop_reason: &str, usage: Option<Value>) {
        let id = self.take_open_prompt().0;
        let mut result = json!({ "stopReason": stop_reason });
        if let Some(usage) = usage {
            result["usage"] = usage;
        }
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    /// Answers the prompt at `index` with `{ result }` or with `{ error }`.
    pub fn reply_to_prompt(&self, index: usize, reply: Value) {
        let Some(frame) = self.requests("session/prompt").get(index).cloned() else {
            panic!("No prompt at index {index}");
        };
        let mut frame = json!({ "jsonrpc": "2.0", "id": frame["id"] });
        frame
            .as_object_mut()
            .unwrap()
            .extend(reply.as_object().cloned().unwrap_or_default());
        self.send(frame);
    }

    /// Writes what `emit` sends as one stdout chunk.
    pub fn batch_output(&self, emit: impl FnOnce()) {
        *self.batched.borrow_mut() = Some(Vec::new());
        emit();
        let batched = self.batched.borrow_mut().take().unwrap_or_default();
        self.current_stdout(|stdout| {
            stdout.enqueue(
                batched
                    .iter()
                    .map(|message| format!("{}\n", stringify(message)))
                    .collect::<String>()
                    .as_bytes(),
            )
        });
    }

    fn current_stdout(&self, write: impl FnOnce(&mut FakePipe)) {
        let current = self
            .current
            .borrow()
            .clone()
            .expect("the agent has no process");
        write(&mut current.streams.stdout.borrow_mut());
    }

    fn current_stderr(&self, write: impl FnOnce(&mut FakePipe)) {
        let current = self
            .current
            .borrow()
            .clone()
            .expect("the agent has no process");
        write(&mut current.streams.stderr.borrow_mut());
    }

    /// Answers the open prompt and ends stdout at once.
    pub fn end_prompt_at_eof(&self) {
        let id = self.take_open_prompt().0;
        self.current_stdout(|stdout| {
            stdout.enqueue(
                stringify(&json!({ "id": id, "result": { "stopReason": "end_turn" } })).as_bytes(),
            )
        });
        self.close_stdout();
    }

    /// Ends the newest process as a crash would.
    pub fn crash(&self, code: i32) {
        if let Some(current) = self.current.borrow().clone() {
            current.exited.resolve(code);
        }
    }

    pub fn break_stdout(&self) {
        self.current_stdout(|stdout| stdout.error("Synthetic stdout failure"));
    }

    pub fn close_stdout(&self) {
        self.current_stdout(FakePipe::close);
    }

    pub fn process(&self) -> Box<dyn AcpProcess> {
        let current = Rc::new(CurrentProcess {
            streams: Rc::new(ProcessStreams {
                stdout: Rc::new(RefCell::new(FakePipe::default())),
                stderr: Rc::new(RefCell::new(FakePipe::default())),
            }),
            exited: Deferred::new(),
        });
        *self.current.borrow_mut() = Some(Rc::clone(&current));
        *self.open_prompt.borrow_mut() = None;
        self.unanswered_permissions.borrow_mut().clear();
        Box::new(FakeAcpProcess {
            agent: self.clone(),
            current,
        })
    }

    fn take_open_prompt(&self) -> (Value, String) {
        self.open_prompt
            .borrow_mut()
            .take()
            .expect("No open prompt")
    }

    fn send(&self, message: Value) {
        let mut batched = self.batched.borrow_mut();
        if let Some(batched) = batched.as_mut() {
            batched.push(message);
            return;
        }
        drop(batched);
        let mut line = stringify(&message).into_bytes();
        line.push(b'\n');
        self.current_stdout(|stdout| stdout.enqueue(&line));
    }

    fn gated_send(&self, frame: Value, gate: Option<Deferred<()>>) {
        match gate {
            None => self.send(frame),
            Some(gate) => {
                let agent = self.clone();
                spawn_local(async move {
                    if gate.await.is_ok() {
                        agent.send(frame);
                    }
                });
            }
        }
    }

    fn reply(&self, id: &Value, result: Value, gate: Option<Deferred<()>>) {
        self.gated_send(
            json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            gate,
        );
    }

    fn error_reply(&self, id: &Value, code: i64, message: &str) {
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    fn receive(&self, data: &str) -> usize {
        for line in data.split('\n') {
            if !trim(line).is_empty() {
                self.handle(parse(line).expect("the transport writes JSON"));
            }
        }
        data.len()
    }

    fn handle(&self, message: Value) {
        self.received.borrow_mut().push(message.clone());
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if method.is_none() {
            let id = message
                .get("id")
                .map_or_else(|| "undefined".to_owned(), id_text);
            self.unanswered_permissions.borrow_mut().remove(&id);
        }
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let text = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("undefined")
                .to_owned()
        };
        let gate = |gate: &RefCell<Option<Deferred<()>>>| gate.borrow().clone();
        match method.as_deref() {
            Some("initialize") => self.reply(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": *self.capabilities.borrow(),
                    "authMethods": *self.auth_methods.borrow(),
                }),
                None,
            ),
            Some("authenticate") => self.reply(&id, json!({}), None),
            Some("session/set_model") => {
                // agy keeps the chosen model with the conversation, so a resume reports it.
                self.session_models
                    .borrow_mut()
                    .insert(text("sessionId"), text("modelId"));
                self.reply(&id, json!({}), None);
            }
            Some("session/new") => {
                let failure = self.new_session_failure.borrow().clone();
                if let Some(failure) = failure {
                    self.error_reply(&id, -32000, &failure);
                    return;
                }
                let session_id = format!("session-{}", self.next_session.get());
                self.next_session.set(self.next_session.get() + 1);
                self.sessions.borrow_mut().insert(session_id.clone());
                let config_options = self
                    .new_session_config_options
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| {
                        let mut option = mode_option();
                        option["options"] = json!(*self.mode_options.borrow());
                        Value::Array(vec![option])
                    });
                self.reply(
                    &id,
                    json!({
                        "sessionId": session_id,
                        "models": models(),
                        "configOptions": config_options,
                    }),
                    gate(&self.new_session_gate),
                );
            }
            Some("session/resume") => {
                let session_id = text("sessionId");
                let failure = self.resume_failure.borrow().clone();
                if let Some(failure) = failure {
                    self.error_reply(&id, self.resume_error_code.get(), &failure);
                    return;
                }
                if !self.sessions.borrow().contains(&session_id) {
                    self.error_reply(&id, -32603, "Failed to read session");
                    return;
                }
                let models = json!({
                    "currentModelId": self
                        .session_models
                        .borrow()
                        .get(&session_id)
                        .cloned()
                        .unwrap_or_else(|| "gemini-test-low".to_owned()),
                    "availableModels": *self.resume_available_models.borrow(),
                });
                let result = match self.resume_config_options.borrow().clone() {
                    Some(config_options) => {
                        json!({ "models": models, "configOptions": config_options })
                    }
                    None => json!({ "models": models }),
                };
                self.reply(&id, result, gate(&self.resume_gate));
            }
            Some("session/set_config_option") => {
                // Writes update the options reported by session/new, so model and
                // thought_level writes are confirmed like agy confirms them.
                let echoed = self
                    .new_session_config_options
                    .borrow_mut()
                    .as_mut()
                    .and_then(Value::as_array_mut)
                    .map(|options| {
                        for option in options.iter_mut() {
                            if option["id"] == params["configId"] {
                                option["currentValue"] = params["value"].clone();
                            }
                        }
                        json!({ "configOptions": options.clone() })
                    });
                let result = self
                    .config_reply
                    .borrow()
                    .clone()
                    .or(echoed)
                    .unwrap_or_else(|| {
                        let mut option = mode_option();
                        option["options"] = json!(*self.mode_options.borrow());
                        option["currentValue"] = params["value"].clone();
                        json!({ "configOptions": [option] })
                    });
                self.reply(&id, result, gate(&self.config_reply_gate));
            }
            Some("session/prompt") => {
                if self.manual_replies.get() {
                    return;
                }
                let session_id = text("sessionId");
                let open = self.open_prompt.borrow().clone();
                if let Some((open_id, _)) = open {
                    let refused = self.refuses_overlapping_prompts.get()
                        || !self.unanswered_permissions.borrow().is_empty();
                    let frame = if refused {
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32603, "message": AGY_STEER_REFUSAL },
                        })
                    } else {
                        *self.open_prompt.borrow_mut() = Some((id.clone(), session_id.clone()));
                        json!({ "jsonrpc": "2.0", "id": open_id, "result": { "stopReason": "end_turn" } })
                    };
                    self.gated_send(frame, gate(&self.overlap_reply_gate));
                    return;
                }
                *self.open_prompt.borrow_mut() = Some((id, session_id.clone()));
                let script = self.script.borrow().clone();
                script(self, &session_id);
            }
            Some("session/cancel") => match self.cancel_reply.get() {
                CancelReply::Immediate => self.end_prompt("cancelled", None),
                CancelReply::Deferred => {
                    let agent = self.clone();
                    spawn_local(async move {
                        sleep(Duration::from_millis(50)).await;
                        agent.end_prompt("cancelled", None);
                    });
                }
                CancelReply::Ignored => {}
            },
            _ => {}
        }
    }
}

/// One readable pipe the test writes into.
#[derive(Default)]
struct FakePipe {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
    failure: Option<String>,
    waker: Option<Waker>,
}

impl FakePipe {
    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn enqueue(&mut self, bytes: &[u8]) {
        self.chunks.push_back(bytes.to_vec());
        self.wake();
    }

    fn close(&mut self) {
        self.closed = true;
        self.wake();
    }

    fn error(&mut self, message: &str) {
        self.failure = Some(message.to_owned());
        self.wake();
    }
}

struct FakePipeReader(Rc<RefCell<FakePipe>>);

impl AsyncRead for FakePipeReader {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut pipe = self.0.borrow_mut();
        // A stream the test failed rejects every read; what it held is lost.
        if let Some(message) = &pipe.failure {
            return Poll::Ready(Err(io::Error::other(message.clone())));
        }
        if let Some(chunk) = pipe.chunks.pop_front() {
            let count = chunk.len().min(buffer.remaining());
            buffer.put_slice(&chunk[..count]);
            if count < chunk.len() {
                pipe.chunks.push_front(chunk[count..].to_vec());
            }
            return Poll::Ready(Ok(()));
        }
        if pipe.closed {
            return Poll::Ready(Ok(()));
        }
        pipe.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

struct AgentStdin(FakeAntigravityAgent);

impl AcpStdin for AgentStdin {
    fn write(&mut self, data: &[u8]) -> io::Result<StdinReport> {
        Ok(StdinReport::Accepted(Some(
            self.0.receive(&String::from_utf8_lossy(data)),
        )))
    }

    fn flush(&mut self) -> io::Result<StdinReport> {
        // `this.promptFlush ?? 0`: absent, the sink took everything.
        let pending = self.0.prompt_flush.borrow().clone();
        Ok(match pending {
            None => StdinReport::Accepted(Some(0)),
            Some(pending) => StdinReport::Pending(Box::pin(async move {
                pending.await.map(Some).map_err(settled_error)
            })),
        })
    }
}

struct FakeAcpProcess {
    agent: FakeAntigravityAgent,
    current: Rc<CurrentProcess>,
}

impl AcpProcess for FakeAcpProcess {
    fn stdin(&self) -> Option<AcpStdinHandle> {
        Some(Rc::new(RefCell::new(AgentStdin(self.agent.clone()))))
    }

    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
        Some(Box::new(FakePipeReader(Rc::clone(
            &self.current.streams.stdout,
        ))))
    }

    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
        Some(Box::new(FakePipeReader(Rc::clone(
            &self.current.streams.stderr,
        ))))
    }

    fn exited(&self) -> ExitedFuture {
        let exited = self.current.exited.clone();
        Box::pin(async move { exited.await.map_err(settled_error).map_err(Into::into) })
    }

    fn kill(&mut self, _signal: AcpSignal) {
        self.agent
            .processes_killed
            .set(self.agent.processes_killed.get() + 1);
        // A killed process ends by the signal, at once or after its gate.
        let after = self.agent.exit_after_kill.borrow().clone();
        match after {
            None => self.current.exited.resolve(143),
            Some(after) => {
                let exited = self.current.exited.clone();
                spawn_local(async move {
                    let _ = after.await;
                    exited.resolve(143);
                });
            }
        }
    }
}
