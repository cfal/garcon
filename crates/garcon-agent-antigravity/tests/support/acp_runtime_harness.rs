use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_agent_antigravity::{
    acp_event_converter::AntigravityAcpEventConverter, acp_policy::create_antigravity_acp_policy,
    config::AntigravityConfig,
};
use garcon_agents_acp::{
    agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
    event_converter::{
        AcpCustomRequest, AcpCustomRequestOutcome, AcpEventConverter, AcpProvisionalAnswerReason,
        AcpRuntimeBoundary, AcpSessionUpdateContext,
    },
    execution::AcpExecution,
    protocol::AcpSessionUpdateNotification,
    runtime_types::{AcpExecutionRequest, AcpResumeRequest, AcpStartRequest, AcpStartedSession},
    transport::{AcpSpawn, AcpTransport, AcpTransportOptions},
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, AgentRuntimeExecutionContext, AgentRuntimePublisher,
    AgentRuntimeStartRequest, PrepareDelivery, ProviderRunOutcome, RuntimePermissionResponse,
    RuntimeSteerRequest, runtime_operation,
};
use garcon_agents_common::native_session::path_native_session::PathNativeSessionCodec;
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::PermissionDecisionPayload,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, ToolUseChatMessage},
    transcript_seed::CarriedContext,
};
use garcon_interface::{
    execution::{AgentExecutionAdmission, AgentRunningSession, AgentSessionConfiguration},
    native_message_source::NativeSourced,
    producer::{AgentProviderPermissionLifecycle, AgentRequestedPermission},
    resources::ExecutorResult,
    services::AgentSteerResult,
};
use serde_json::{Map, Value, json};
use tokio::{
    task::{JoinHandle, spawn_local},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use super::fake_antigravity_agent::{Deferred, FakeAntigravityAgent, settled_error};
use super::support;

pub(crate) type Events = Rc<RefCell<Vec<AgentRuntimeEvent>>>;

#[derive(Default)]
pub(crate) struct SpyConverter {
    inner: Rc<AntigravityAcpEventConverter>,
    pub released: RefCell<Vec<String>>,
    pub updates: Cell<usize>,
}

impl AcpEventConverter for SpyConverter {
    fn begin_turn(&self, id: &str) {
        self.inner.begin_turn(id);
    }

    fn from_session_update(
        &self,
        notification: &AcpSessionUpdateNotification,
        context: &AcpSessionUpdateContext,
    ) -> Vec<ChatMessage> {
        self.updates.set(self.updates.get() + 1);
        self.inner.from_session_update(notification, context)
    }

    fn permission_tool_use(
        &self,
        raw: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Option<ToolUseChatMessage> {
        self.inner.permission_tool_use(raw, context)
    }

    fn custom_request_tool_use(
        &self,
        request: &AcpCustomRequest<'_>,
        context: &AcpSessionUpdateContext,
    ) -> AcpCustomRequestOutcome {
        self.inner.custom_request_tool_use(request, context)
    }

    fn approval_settled(&self, id: &str, tool_call_id: &str, allowed: bool) {
        self.inner.approval_settled(id, tool_call_id, allowed);
    }

    fn take_ended_custom_requests(&self, id: &str) -> Vec<String> {
        self.inner.take_ended_custom_requests(id)
    }

    fn compare_prompt_boundary(&self, context: &AcpSessionUpdateContext) {
        self.inner.compare_prompt_boundary(context);
    }

    fn defer_prompt_boundary(&self, context: &AcpSessionUpdateContext) -> bool {
        self.inner.defer_prompt_boundary(context)
    }

    fn take_provisional_answer(
        &self,
        context: &AcpSessionUpdateContext,
        reason: AcpProvisionalAnswerReason,
    ) -> Vec<ChatMessage> {
        self.inner.take_provisional_answer(context, reason)
    }

    fn flush_pending(
        &self,
        context: &AcpSessionUpdateContext,
        boundary: &AcpRuntimeBoundary,
    ) -> Vec<ChatMessage> {
        self.inner.flush_pending(context, boundary)
    }

    fn end_turn(&self, id: &str, context: &AcpSessionUpdateContext) -> Vec<ChatMessage> {
        self.inner.end_turn(id, context)
    }

    fn finish_prompt(&self, context: &AcpSessionUpdateContext) -> Vec<NativeSourced<ChatMessage>> {
        self.inner.finish_prompt(context)
    }

    fn take_turn_failure(&self, id: &str) -> Option<String> {
        self.inner.take_turn_failure(id)
    }

    fn release_session(&self, id: &str) {
        self.released.borrow_mut().push(id.to_owned());
        self.inner.release_session(id);
    }
}

pub(crate) struct Harness {
    pub agent: FakeAntigravityAgent,
    pub runtime: AcpAgentRuntime,
    pub events: Events,
    pub converter: Rc<SpyConverter>,
}

pub(crate) struct HarnessOptions {
    pub request_timeout_ms: Option<f64>,
    pub steer_decision_timeout_ms: Option<f64>,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new(HarnessOptions {
            request_timeout_ms: None,
            steer_decision_timeout_ms: None,
        })
    }
}

pub(crate) fn config() -> AntigravityConfig {
    AntigravityConfig::new(support::environment(
        &std::env::current_exe().expect("the test binary has a path"),
        Some("oauth-personal"),
        None,
    ))
}

impl Harness {
    pub(crate) fn new(options: HarnessOptions) -> Self {
        let agent = FakeAntigravityAgent::new();
        let spy = Rc::new(SpyConverter::default());
        let converter: Rc<dyn AcpEventConverter> = spy.clone();
        let spawn: AcpSpawn = {
            let agent = agent.clone();
            Rc::new(move |_| Ok(agent.process()))
        };
        let runtime = AcpAgentRuntime::new(
            create_antigravity_acp_policy(config()),
            AcpAgentRuntimeOptions {
                converter: Rc::clone(&converter),
                create_transport: Some(Rc::new(move || {
                    AcpTransport::new(AcpTransportOptions {
                        spawn: Some(Rc::clone(&spawn)),
                        request_timeout_ms: Some(options.request_timeout_ms.unwrap_or(2_000.0)),
                    })
                })),
                logger: None,
                clock: None,
                new_permission_id: None,
                cancel_settle_timeout_ms: Some(100.0),
                steer_decision_timeout_ms: options.steer_decision_timeout_ms,
            },
        );
        Self {
            agent,
            runtime,
            events: Rc::default(),
            converter: spy,
        }
    }

    pub(crate) fn publisher(&self) -> AgentRuntimePublisher {
        publisher(&self.events)
    }

    pub(crate) fn request(&self) -> AcpExecutionRequest {
        AcpExecutionRequest {
            chat_id: "chat-1".into(),
            project_path: "/work".into(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            execution_admission: None,
            command: "Do the thing.".into(),
            images: None,
            operation: runtime_operation("run-1".into(), self.publisher()),
            env_overrides: Default::default(),
        }
    }

    pub(crate) fn resume(&self, agent_session_id: &str) -> AcpResumeRequest {
        AcpResumeRequest {
            execution: self.request(),
            agent_session_id: agent_session_id.into(),
            native_path: None,
        }
    }

    pub(crate) fn start(&self) -> AcpStartRequest {
        AcpStartRequest {
            execution: self.request(),
            on_session_activated: None,
        }
    }

    pub(crate) fn starting(&self, execution: AcpExecutionRequest) -> AcpStartRequest {
        AcpStartRequest {
            execution,
            on_session_activated: None,
        }
    }

    pub(crate) fn resuming(
        &self,
        execution: AcpExecutionRequest,
        agent_session_id: &str,
    ) -> AcpResumeRequest {
        AcpResumeRequest {
            execution,
            agent_session_id: agent_session_id.into(),
            native_path: None,
        }
    }

    pub(crate) fn execution(&self) -> AcpExecution {
        AcpExecution {
            runtime: self.runtime.clone(),
            native_sessions: Rc::new(PathNativeSessionCodec::new("antigravity")),
        }
    }
}

pub(crate) fn steer_request(
    runtime: &AcpAgentRuntime,
    agent_session_id: &str,
) -> RuntimeSteerRequest {
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat-1".into(),
        project_path: "/work".into(),
        agent_session_id: agent_session_id.into(),
        native_session: None,
        target: runtime.capture_steer_target(agent_session_id),
        input: "Also do this.".into(),
        client_message_id: "steer-1".into(),
        prepare_delivery: Rc::new(|| Box::pin(async { Ok(()) })),
    }
}

pub(crate) fn gated_delivery(entered: &Deferred<()>, gate: &Deferred<()>) -> PrepareDelivery {
    let entered = entered.clone();
    let gate = gate.clone();
    Rc::new(move || {
        entered.resolve(());
        let gate = gate.clone();
        Box::pin(async move { gate.await.map_err(settled_error).map_err(Into::into) })
    })
}

pub(crate) fn steer_json(result: &AgentSteerResult) -> Value {
    serde_json::to_value(result).expect("a steer result is JSON")
}

pub(crate) async fn wait_for(mut predicate: impl FnMut() -> bool) {
    let started = Instant::now();
    loop {
        if predicate() {
            return;
        }
        if started.elapsed() > Duration::from_secs(2) {
            panic!("Timed out waiting for condition");
        }
        sleep(Duration::from_millis(5)).await;
    }
}

pub(crate) fn publisher(events: &Events) -> AgentRuntimePublisher {
    let events = Rc::clone(events);
    Rc::new(move |event| events.borrow_mut().push(event))
}

pub(crate) async fn wait_ended(events: &Events, count: usize) {
    wait_for(|| run_ended(events).len() == count).await;
}

pub(crate) async fn wait_for_requests(agent: &FakeAntigravityAgent, method: &str, count: usize) {
    wait_for(|| agent.requests(method).len() == count).await;
}

pub(crate) struct OwnedRuntime(AcpAgentRuntime);

impl Harness {
    pub(crate) fn owned(&self) -> OwnedRuntime {
        OwnedRuntime(self.runtime.clone())
    }
}

impl OwnedRuntime {
    pub(crate) async fn start_session(
        self,
        request: AcpStartRequest,
    ) -> ExecutorResult<AcpStartedSession> {
        self.0.start_session(request).await
    }

    pub(crate) async fn run_turn(self, request: AcpResumeRequest) -> ExecutorResult<()> {
        self.0.run_turn(request).await
    }

    pub(crate) async fn steer(
        self,
        request: RuntimeSteerRequest,
    ) -> ExecutorResult<AgentSteerResult> {
        self.0.steer(request).await
    }
}

pub(crate) fn launch<T: 'static>(operation: impl Future<Output = T> + 'static) -> JoinHandle<T> {
    spawn_local(operation)
}

pub(crate) async fn joined<T>(operation: JoinHandle<T>) -> T {
    operation.await.expect("the operation did not panic")
}

pub(crate) fn failure<T>(result: ExecutorResult<T>) -> Option<String> {
    result.err().map(|error| error.to_string())
}

pub(crate) fn assert_rejects<T>(result: ExecutorResult<T>, text: &str) -> String {
    let message = failure(result).expect("the operation rejects");
    assert!(
        message.contains(text),
        "expected {message:?} to contain {text:?}"
    );
    message
}

pub(crate) fn event_types(events: &Events) -> Vec<&'static str> {
    events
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

pub(crate) fn count(events: &Events, kind: &str) -> usize {
    event_types(events)
        .iter()
        .filter(|event| **event == kind)
        .count()
}

pub(crate) fn run_ended(events: &Events) -> Vec<Value> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::RunEnded { run_id, outcome, .. } => Some(match outcome {
                ProviderRunOutcome::Finished { final_response } => json!({
                    "type": "run-ended", "runId": run_id, "outcome": "finished", "finalResponse": final_response,
                }),
                ProviderRunOutcome::Failed { error } => json!({
                    "type": "run-ended", "runId": run_id, "outcome": "failed", "error": error,
                }),
            }),
            _ => None,
        })
        .collect()
}

pub(crate) fn outcomes(events: &Events) -> Vec<String> {
    run_ended(events)
        .into_iter()
        .map(|event| event["outcome"].as_str().expect("an outcome").to_owned())
        .collect()
}

pub(crate) fn published_messages(events: &Events) -> Vec<Value> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::Rows { rows } => Some(
                rows.iter()
                    .map(|row| serde_json::to_value(&row.message).expect("a message is JSON"))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

pub(crate) fn row_events(events: &Events) -> Vec<Vec<Value>> {
    events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            AgentRuntimeEvent::Rows { rows } => Some(
                rows.iter()
                    .map(|row| serde_json::to_value(&row.message).expect("a message is JSON"))
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

pub(crate) fn published_pairs(events: &Events) -> Vec<Value> {
    published_messages(events)
        .into_iter()
        .map(|message| match message.get("content") {
            Some(content) => json!([message["type"], content]),
            None => json!([message["type"], false]),
        })
        .collect()
}

pub(crate) fn message_types(events: &Events) -> Vec<String> {
    published_messages(events)
        .into_iter()
        .map(|message| message["type"].as_str().expect("a type").to_owned())
        .collect()
}

pub(crate) fn permission_requested(events: &Events) -> bool {
    events.borrow().iter().any(|event| {
        matches!(
            event,
            AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(_),
                ..
            }
        )
    })
}

pub(crate) fn decision_permissions(
    events: &[AgentRuntimeEvent],
) -> impl Iterator<
    Item = (
        &AgentProviderPermissionLifecycle,
        &Rc<dyn RuntimePermissionResponse>,
    ),
> + '_ {
    events.iter().filter_map(|event| match event {
        AgentRuntimeEvent::Permission {
            lifecycle,
            decision: Some(decision),
            ..
        } => Some((lifecycle, decision)),
        _ => None,
    })
}

pub(crate) fn interactive_permission(
    events: &Events,
) -> (
    AgentProviderPermissionLifecycle,
    Rc<dyn RuntimePermissionResponse>,
) {
    let borrow = events.borrow();
    let Some((lifecycle, decision)) = decision_permissions(&borrow).next() else {
        panic!("Expected an interactive approval");
    };
    (lifecycle.clone(), Rc::clone(decision))
}

pub(crate) async fn respond(decision: Rc<dyn RuntimePermissionResponse>, allow: bool) {
    decision
        .respond(PermissionDecisionPayload {
            allow,
            always_allow: None,
            response: None,
        })
        .await
        .expect("the permission answer is delivered");
}

type MarkStarted = Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>>;

pub(crate) struct Admission {
    pub signal: CancellationToken,
    pub marks: Cell<u32>,
    mark_started: RefCell<MarkStarted>,
}

impl Default for Admission {
    fn default() -> Self {
        Self::new()
    }
}

impl Admission {
    pub(crate) fn new() -> Self {
        Self {
            signal: CancellationToken::new(),
            marks: Cell::new(0),
            mark_started: RefCell::new(Rc::new(|| Box::pin(async { Ok(()) }))),
        }
    }

    pub(crate) fn gated(marking: &Deferred<()>, gate: &Deferred<()>) -> Self {
        let marking = marking.clone();
        let gate = gate.clone();
        Self {
            mark_started: RefCell::new(Rc::new(move || {
                marking.resolve(());
                let gate = gate.clone();
                Box::pin(async move { gate.await.map_err(settled_error).map_err(Into::into) })
            })),
            ..Self::new()
        }
    }

    pub(crate) fn abort(&self) {
        self.signal.cancel();
    }
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.marks.set(self.marks.get() + 1);
        let mark_started = self.mark_started.borrow().clone();
        mark_started().await
    }
}

pub(crate) fn settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: "antigravity".into(),
        schema_version: 1,
        values: json!({}).into(),
    }
}

pub(crate) fn configuration(mode: PermissionMode, model: &str) -> AgentSessionConfiguration {
    AgentSessionConfiguration {
        model: model.into(),
        permission_mode: mode,
        thinking_mode: ThinkingMode::None,
        settings: settings(),
        endpoint: None,
    }
}

pub(crate) fn handoff_start(
    run_id: &str,
    project_path: &str,
    admission: Rc<Admission>,
) -> AgentRuntimeStartRequest {
    AgentRuntimeStartRequest {
        context: AgentRuntimeExecutionContext {
            chat_id: "chat-1".into(),
            project_path: project_path.into(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: settings(),
            endpoint: None,
            run_id: run_id.into(),
            submission: None,
            admission,
        },
        prompt: "Continue.".into(),
        attachments: Vec::new(),
        carried_context: Some(CarriedContext {
            prefix: "Selected history.\n\n".into(),
            summary_truncated: None,
        }),
        native_fork: None,
    }
}

pub(crate) fn image(name: &str, mime_type: &str) -> AgentAttachment {
    AgentAttachment {
        kind: AgentAttachmentKind::Image,
        name: Some(name.into()),
        mime_type: mime_type.into(),
        data: format!("data:{mime_type};base64,AAAA"),
    }
}

pub(crate) fn running_sessions(runtime: &AcpAgentRuntime) -> Vec<Value> {
    runtime
        .get_running_sessions()
        .into_iter()
        .map(
            |AgentRunningSession {
                 agent_session_id,
                 status,
                 ..
             }| { json!([agent_session_id, status]) },
        )
        .collect()
}

pub(crate) fn requested_tool_json(lifecycle: &AgentProviderPermissionLifecycle) -> Value {
    match lifecycle {
        AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
            requested_tool,
            ..
        }) => serde_json::to_value(requested_tool).expect("a tool use is JSON"),
        AgentProviderPermissionLifecycle::Terminal(_) => panic!("Expected a permission request"),
    }
}

pub(crate) fn permission_kind(lifecycle: &AgentProviderPermissionLifecycle) -> &'static str {
    match lifecycle {
        AgentProviderPermissionLifecycle::Requested(_) => "requested",
        AgentProviderPermissionLifecycle::Terminal(_) => "terminal",
    }
}

pub(crate) fn fake_transport(
    agent: &FakeAntigravityAgent,
    request_timeout_ms: Option<f64>,
) -> Rc<dyn Fn() -> AcpTransport> {
    let agent = agent.clone();
    let spawn: AcpSpawn = Rc::new(move |_| Ok(agent.process()));
    Rc::new(move || {
        AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::clone(&spawn)),
            request_timeout_ms,
        })
    })
}

pub(crate) fn pick(value: &Value, keys: &[&str]) -> Value {
    json!(
        keys.iter()
            .map(|key| ((*key).to_owned(), value[*key].clone()))
            .collect::<serde_json::Map<String, Value>>()
    )
}

pub(crate) fn row_is(row: &garcon_interface::producer::AgentProducedRow, kind: &str) -> bool {
    serde_json::to_value(&row.message).expect("a message is JSON")["type"] == kind
}

pub(crate) fn published_order(events: &Events) -> Vec<String> {
    let mut order = Vec::new();
    for event in &*events.borrow() {
        match event {
            AgentRuntimeEvent::Rows { rows } => order.extend(rows.iter().map(|row| {
                serde_json::to_value(&row.message).expect("a message is JSON")["type"]
                    .as_str()
                    .expect("a type")
                    .to_owned()
            })),
            AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(_),
                ..
            } => order.push("permission".to_owned()),
            _ => {}
        }
    }
    order
}

pub(crate) fn restarted_runtime(agent: &FakeAntigravityAgent) -> AcpAgentRuntime {
    let spawn: AcpSpawn = {
        let agent = agent.clone();
        Rc::new(move |_| Ok(agent.process()))
    };
    AcpAgentRuntime::new(
        create_antigravity_acp_policy(config()),
        AcpAgentRuntimeOptions {
            converter: Rc::new(AntigravityAcpEventConverter::default()),
            create_transport: Some(Rc::new(move || {
                AcpTransport::new(AcpTransportOptions {
                    spawn: Some(Rc::clone(&spawn)),
                    request_timeout_ms: Some(2_000.0),
                })
            })),
            logger: None,
            clock: None,
            new_permission_id: None,
            cancel_settle_timeout_ms: None,
            steer_decision_timeout_ms: None,
        },
    )
}
