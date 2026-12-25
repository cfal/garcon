use std::ffi::OsStr;
use std::time::Duration;

use garcon_agents_common::execution::provider_proxy::testing::TestProxy;
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_contract::chat_modes::ThinkingMode;
use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_interface::native_message_source::{
    NativeMessageSourceInput, NativeSourced, attach_native_message_source,
};
use garcon_interface::producer::{
    AgentFinalResponse, AgentProviderPermissionLifecycle, AgentRequestedPermission,
};
use garcon_js::ManualClock;
use garcon_test_doubles::SilentLogger;
use serde_json::Map;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::LocalSet;
use tokio::time::timeout;

use super::*;
use crate::errors::AcpRpcError;
use crate::event_converter::{
    AcpBlockingRequestToolUse, AcpCustomRequest, AcpCustomRequestOutcome, AcpRuntimeBoundary,
    AcpSessionUpdateContext, as_object,
};
use crate::policy::{AcpSteerDelivery, AcpSteerRefusal, AcpTurnSteering};
use crate::protocol::{AcpJsonRpcId, AcpSessionPromptResult};
use crate::runtime_helpers::fallback_permission_tool_use;
use crate::testing::{Deferred, FakeAcpControl, FakeAcpProcess};
use crate::transport::AcpSignal;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, ProviderRunOutcome, RuntimeSteerRequest, RuntimeSteerTarget,
    runtime_operation,
};
use garcon_agents_common::which::which;
use garcon_interface::services::{AgentSteerFailureOutcome, AgentSteerRejectionReason};

#[derive(Default)]
struct Converter {
    buffered: RefCell<IndexMap<String, String>>,
    finish_source: RefCell<Option<String>>,
    release_fault: Cell<ReleaseFault>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ReleaseFault {
    #[default]
    Disarmed,
    Armed,
    Fired,
}

impl AcpEventConverter for Converter {
    fn custom_request_tool_use(
        &self,
        request: &AcpCustomRequest<'_>,
        context: &AcpSessionUpdateContext,
    ) -> AcpCustomRequestOutcome {
        if request.method != "synthetic/form" {
            return Ok(None);
        }
        if request.params["valid"] != true {
            return Err("synthetic form is invalid");
        }
        Ok(Some(AcpBlockingRequestToolUse {
            tool: fallback_permission_tool_use(
                as_object(request.params),
                request.permission_occurrence_id,
                &context.timestamp,
            ),
            response_for_decision: Rc::new(|_| json!({"action": "accept"})),
            response_for_cancellation: Rc::new(
                |reason| json!({"action": "cancel", "reason": reason.as_str()}),
            ),
        }))
    }

    fn from_session_update(
        &self,
        notification: &Map<String, Value>,
        context: &AcpSessionUpdateContext,
    ) -> Vec<ChatMessage> {
        if let Some(text) = notification["update"]["content"].as_str() {
            self.buffered
                .borrow_mut()
                .entry(context.session_id.clone())
                .or_default()
                .push_str(text);
        }
        Vec::new()
    }

    fn flush_pending(
        &self,
        context: &AcpSessionUpdateContext,
        boundary: &AcpRuntimeBoundary,
    ) -> Vec<ChatMessage> {
        if *boundary == AcpRuntimeBoundary::SteeringDelivery {
            return self.end_turn(&context.session_id, context);
        }
        Vec::new()
    }

    fn end_turn(&self, id: &str, context: &AcpSessionUpdateContext) -> Vec<ChatMessage> {
        self.buffered
            .borrow_mut()
            .shift_remove(id)
            .map(|content| {
                ChatMessage::Assistant(AssistantMessage {
                    timestamp: context.timestamp.clone(),
                    content,
                    questions: None,
                })
            })
            .into_iter()
            .collect()
    }

    fn finish_prompt(&self, context: &AcpSessionUpdateContext) -> Vec<NativeSourced<ChatMessage>> {
        let source = self.finish_source.borrow().clone();
        self.end_turn(&context.session_id, context)
            .into_iter()
            .map(|message| {
                let mut row = NativeSourced::new(message);
                if let Some(entry_id) = source.as_deref() {
                    attach_native_message_source(
                        &mut row,
                        Some(NativeMessageSourceInput {
                            entry_id: Some(entry_id),
                            ..Default::default()
                        }),
                    );
                }
                row
            })
            .collect()
    }

    fn release_session(&self, id: &str) {
        self.buffered.borrow_mut().shift_remove(id);
        if self.release_fault.get() == ReleaseFault::Armed {
            self.release_fault.set(ReleaseFault::Fired);
            panic!("synthetic converter release failure");
        }
    }
}

struct Delivery;

impl AcpTurnSteering for Delivery {
    fn mark_steering(&self, params: &mut Map<String, Value>) {
        params.insert("_meta".to_owned(), json!({"synthetic": {"steer": true}}));
    }

    fn echoed_request(&self, update: &Map<String, Value>) -> Option<AcpJsonRpcId> {
        AcpJsonRpcId::of(
            update
                .get("_meta")?
                .get("synthetic")?
                .get("steering")?
                .get("requestId")?,
        )
    }

    fn delivered(&self, result: &AcpSessionPromptResult) -> Option<AcpSteerDelivery> {
        match result.pointer("/_meta/synthetic/steering")?.as_str()? {
            "absorbed" => Some(AcpSteerDelivery::Absorbed),
            "dropped" => Some(AcpSteerDelivery::Dropped),
            _ => None,
        }
    }

    fn refusal(&self, error: &AcpRpcError) -> Option<AcpSteerRefusal> {
        error
            .has_code(-32600.0)
            .then_some(AcpSteerRefusal::Rejected(
                AgentSteerRejectionReason::ProviderRejected,
            ))
    }
}

fn setup(
    strategy: AcpAbortStrategy,
    session_reply: Option<&str>,
) -> (
    AcpAgentRuntime,
    UnboundedSender<AgentRuntimeEvent>,
    UnboundedReceiver<AgentRuntimeEvent>,
) {
    setup_with_converter(
        strategy,
        session_reply,
        Rc::new(Converter::default()),
        Rc::new(TestProxy::direct()),
    )
}

#[tokio::test]
async fn failed_proxy_lookup_prevents_session_spawn() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.proxy = Rc::new(TestProxy::unavailable());
        let (runtime, _, spawns) = held_runtime(policy);
        let (events, _received) = unbounded_channel();
        let result = runtime
            .start_session(AcpStartRequest {
                execution: request("opening", "must not be sent", &events),
                on_session_activated: None,
            })
            .await;
        assert_eq!(result.err().unwrap().to_string(), "proxy unavailable");
        assert_eq!(spawns.get(), 0);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

fn setup_with_converter(
    strategy: AcpAbortStrategy,
    session_reply: Option<&str>,
    converter: Rc<Converter>,
    proxy: Rc<TestProxy>,
) -> (
    AcpAgentRuntime,
    UnboundedSender<AgentRuntimeEvent>,
    UnboundedReceiver<AgentRuntimeEvent>,
) {
    let command = which(OsStr::new("bun")).expect("the pinned Bun is available");
    let mut policy = AcpAgentPolicy::new("synthetic", command.to_str().unwrap());
    policy.proxy = proxy;
    policy.args = Some(
        std::iter::once(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/acp-agent-runtime-peer.ts"
        ))
        .chain(session_reply)
        .map(str::to_owned)
        .collect(),
    );
    policy.abort_strategy = strategy;
    let runtime = AcpAgentRuntime::new(
        policy,
        AcpAgentRuntimeOptions {
            converter,
            create_transport: Some(Rc::new(|| {
                AcpTransport::new(AcpTransportOptions {
                    request_timeout_ms: Some(2000.0),
                    ..Default::default()
                })
            })),
            logger: None,
            cancel_settle_timeout_ms: Some(400.0),
            steer_decision_timeout_ms: None,
            clock: Some(Rc::new(ManualClock::new(0))),
            new_permission_id: Some(Rc::new(|| "occurrence-1".to_owned())),
        },
    );
    let (send, events) = unbounded_channel();
    (runtime, send, events)
}

fn request(
    run_id: &str,
    command: &str,
    sender: &UnboundedSender<AgentRuntimeEvent>,
) -> AcpExecutionRequest {
    AcpExecutionRequest {
        chat_id: "chat-1".to_owned(),
        project_path: env!("CARGO_MANIFEST_DIR").to_owned(),
        model: "default".to_owned(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        operation: runtime_operation(
            run_id.to_owned(),
            Rc::new({
                let sender = sender.clone();
                move |event| {
                    let _ = sender.send(event);
                }
            }),
        ),
        execution_admission: None,
        command: command.to_owned(),
        images: None,
        env_overrides: Default::default(),
    }
}

fn held_runtime(policy: AcpAgentPolicy) -> (AcpAgentRuntime, FakeAcpControl, Rc<Cell<usize>>) {
    let (process, control) = FakeAcpProcess::create();
    let process = Rc::new(RefCell::new(Some(process)));
    let spawns = Rc::new(Cell::new(0));
    let runtime = AcpAgentRuntime::new(
        policy,
        AcpAgentRuntimeOptions {
            converter: Rc::new(Converter::default()),
            create_transport: Some(Rc::new({
                let spawns = spawns.clone();
                move || {
                    let process = process.clone();
                    let spawns = spawns.clone();
                    AcpTransport::new(AcpTransportOptions {
                        spawn: Some(Rc::new(move |_| {
                            spawns.set(spawns.get() + 1);
                            process
                                .take()
                                .ok_or_else(|| "unexpected second spawn".into())
                        })),
                        ..Default::default()
                    })
                }
            })),
            logger: None,
            cancel_settle_timeout_ms: None,
            steer_decision_timeout_ms: None,
            clock: None,
            new_permission_id: None,
        },
    );
    (runtime, control, spawns)
}

async fn peer_request(peer: &FakeAcpControl, index: usize) -> Value {
    loop {
        if let Some(line) = peer.written().get(index) {
            return garcon_js::json::from_str(line).unwrap();
        }
        tokio::task::yield_now().await;
    }
}

async fn start_held_session(
    runtime: &AcpAgentRuntime,
    peer: &FakeAcpControl,
    sender: &UnboundedSender<AgentRuntimeEvent>,
) -> AcpStartedSession {
    start_held_execution(runtime, peer, request("held", "Synthetic input", sender)).await
}

async fn start_held_execution(
    runtime: &AcpAgentRuntime,
    peer: &FakeAcpControl,
    execution: AcpExecutionRequest,
) -> AcpStartedSession {
    let starting = tokio::task::spawn_local({
        let runtime = runtime.clone();
        async move {
            runtime
                .start_session(AcpStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
        }
    });
    for (index, (method, result)) in [
        (
            "initialize",
            Some(json!({"protocolVersion": 1, "agentCapabilities": {}})),
        ),
        ("notifications/initialized", None),
        (
            "session/new",
            Some(json!({
                "sessionId": "native-1",
                "configOptions": [
                    {"id": "provider", "currentValue": "first"},
                    {"id": "model", "currentValue": "native-default"}
                ]
            })),
        ),
        ("session/prompt", None),
    ]
    .into_iter()
    .enumerate()
    {
        let request = peer_request(peer, index).await;
        assert_eq!(request["method"], method);
        if let Some(result) = result {
            peer.write_stdout_line(
                &json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
            );
        }
    }
    starting.await.unwrap().unwrap()
}

fn steering_request(runtime: &AcpAgentRuntime, agent_session_id: &str) -> RuntimeSteerRequest {
    let target: RuntimeSteerTarget = runtime.capture_steer_target(agent_session_id).unwrap();
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat-1".into(),
        project_path: env!("CARGO_MANIFEST_DIR").into(),
        agent_session_id: agent_session_id.into(),
        native_session: None,
        target: Some(target),
        input: "Synthetic steering".into(),
        client_message_id: "steer-1".into(),
        prepare_delivery: Rc::new(|| Box::pin(async { Ok(()) })),
    }
}

fn respond_to_prompt(peer: &FakeAcpControl, index: usize, result: Value) {
    let request = peer.written().get(index).cloned().unwrap();
    let request: Value = garcon_js::json::from_str(&request).unwrap();
    peer.write_stdout_line(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
}

#[tokio::test]
async fn custom_requests_are_refused_when_invalid_and_cancelled_after_the_turn() {
    bounded(async {
        let (runtime, peer, _) = held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let (events, mut received) = unbounded_channel();
        start_held_session(&runtime, &peer, &events).await;
        let ask = |id: &str, method: &str, valid: bool| {
            peer.write_stdout_line(&json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": {"valid": valid},
            }));
        };
        ask("invalid", "synthetic/form", false);
        let invalid = peer_request(&peer, 4).await;
        assert_eq!(invalid["id"], "invalid");
        assert_eq!(invalid["error"]["code"], -32602);
        assert_eq!(invalid["error"]["message"], "synthetic form is invalid");
        ask("unknown", "synthetic/unknown", true);
        assert_eq!(peer_request(&peer, 5).await["error"]["code"], -32601);
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        while !matches!(
            received.recv().await.unwrap(),
            AgentRuntimeEvent::RunEnded { .. }
        ) {}
        ask("late", "synthetic/form", true);
        let late = peer_request(&peer, 6).await;
        assert_eq!(late["id"], "late");
        assert_eq!(
            late["result"],
            json!({"action": "cancel", "reason": "session-complete"})
        );
        while let Ok(event) = received.try_recv() {
            assert!(!matches!(event, AgentRuntimeEvent::Permission { .. }));
        }
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_form_read_with_the_final_prompt_reply_is_cancelled_without_being_published() {
    bounded(async {
        let (runtime, peer, _) = held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let (events, mut received) = unbounded_channel();
        start_held_session(&runtime, &peer, &events).await;
        let prompt = peer_request(&peer, 3).await;
        let reply = json!({
            "jsonrpc": "2.0", "id": prompt["id"], "result": {"stopReason": "end_turn"},
        });
        let form = json!({
            "jsonrpc": "2.0", "id": "late", "method": "synthetic/form",
            "params": {"valid": true},
        });
        let [reply, form] = [reply, form].map(|frame| garcon_js::json::stringify(&frame));
        peer.write_stdout(format!("{reply}\n{form}\n").as_bytes());
        let answer = peer_request(&peer, 4).await;
        assert_eq!(answer["id"], "late");
        assert_eq!(
            answer["result"],
            json!({"action": "cancel", "reason": "session-complete"})
        );
        loop {
            let event = received.recv().await.unwrap();
            assert!(!matches!(event, AgentRuntimeEvent::Permission { .. }));
            if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                break;
            }
        }
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_form_cannot_be_answered_between_the_final_reply_and_the_end_of_the_run() {
    bounded(async {
        let (runtime, peer, _) = held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let (events, mut received) = unbounded_channel();
        let mut execution = request("held", "Synthetic input", &events);
        let publish = Rc::clone(&execution.operation.publish);
        let answered = Rc::new(RefCell::new(None));
        execution.operation.publish = Rc::new({
            let answered = Rc::clone(&answered);
            let form = RefCell::new(None);
            move |event| {
                match &event {
                    AgentRuntimeEvent::Permission {
                        decision: Some(decision),
                        ..
                    } => {
                        form.replace(Some(Rc::clone(decision)));
                    }
                    AgentRuntimeEvent::Rows { .. } => {
                        if let Some(form) = form.take() {
                            let allow = serde_json::from_value(json!({"allow": true})).unwrap();
                            answered.replace(form.respond(allow).now_or_never());
                        }
                    }
                    _ => {}
                }
                publish(event);
            }
        });
        start_held_execution(&runtime, &peer, execution).await;
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {
                "sessionId": "native-1",
                "update": {"sessionUpdate": "agent_message_chunk", "content": "Synthetic answer"}
            }
        }));
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0", "id": "form", "method": "synthetic/form",
            "params": {"valid": true},
        }));
        while !matches!(
            received.recv().await.unwrap(),
            AgentRuntimeEvent::Permission { .. }
        ) {}
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        through_terminal(&mut received).await;
        let refused = answered.take().expect("the answer settles at the boundary");
        let refused = refused.unwrap_err();
        assert!(refused.to_string().contains("no longer pending"));
        assert_eq!(
            peer_request(&peer, 4).await["result"],
            json!({"action": "cancel", "reason": "session-complete"})
        );
        runtime.shutdown().await.unwrap();
        assert_eq!(peer.written().len(), 5);
    })
    .await;
}

#[tokio::test]
async fn a_form_is_answerable_while_only_a_steer_keeps_the_turn_open() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.steering_delivery = Some(Rc::new(Delivery));
        let (runtime, peer, _) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let session = start_held_session(&runtime, &peer, &events).await;
        let steering = runtime.steer(steering_request(&runtime, &session.agent_session_id));
        tokio::pin!(steering);
        assert!(futures::poll!(steering.as_mut()).is_pending());
        peer_request(&peer, 4).await;
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0", "id": "form", "method": "synthetic/form",
            "params": {"valid": true},
        }));
        let decision = loop {
            if let AgentRuntimeEvent::Permission { decision, .. } = received.recv().await.unwrap() {
                break decision.expect("the form is answerable");
            }
        };
        decision
            .respond(serde_json::from_value(json!({"allow": true})).unwrap())
            .await
            .unwrap();
        let answer = peer_request(&peer, 5).await;
        assert_eq!(answer["id"], "form");
        assert_eq!(answer["result"], json!({"action": "accept"}));
        respond_to_prompt(
            &peer,
            4,
            json!({"stopReason": "end_turn", "_meta": {"synthetic": {"steering": "absorbed"}}}),
        );
        assert!(matches!(
            steering.await.unwrap(),
            AgentSteerResult::Accepted
        ));
        let (_, _, outcome) = through_terminal(&mut received).await;
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormEnding {
    Stop,
    Release,
    Shutdown,
    PromptReply,
}

#[tokio::test]
async fn a_pending_form_is_cancelled_after_one_session_cancel_unless_the_prompt_ended() {
    bounded(async {
        for (ending, reason) in [
            (FormEnding::Stop, "aborted"),
            (FormEnding::Release, "cancelled"),
            (FormEnding::Shutdown, "session-complete"),
            (FormEnding::PromptReply, "session-complete"),
        ] {
            let (runtime, peer, _) =
                held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
            let (events, mut received) = unbounded_channel();
            let session = start_held_session(&runtime, &peer, &events).await;
            peer.write_stdout_line(&json!({
                "jsonrpc": "2.0", "id": "form", "method": "synthetic/form",
                "params": {"valid": true},
            }));
            while !matches!(
                received.recv().await.unwrap(),
                AgentRuntimeEvent::Permission { .. }
            ) {}
            let mut shutdown = None;
            match ending {
                FormEnding::Stop => assert!(runtime.abort(&session.agent_session_id)),
                FormEnding::Release => {
                    runtime.release_session("chat-1", Some(&session.agent_session_id));
                }
                FormEnding::Shutdown => shutdown = Some(runtime.shutdown()),
                FormEnding::PromptReply => {
                    respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
                }
            }
            let cancels = usize::from(ending != FormEnding::PromptReply);
            if cancels == 1 {
                assert_eq!(peer_request(&peer, 4).await["method"], "session/cancel");
            }
            assert_eq!(
                peer_request(&peer, 4 + cancels).await["result"],
                json!({"action": "cancel", "reason": reason}),
                "{ending:?}"
            );
            match shutdown {
                Some(shutdown) => shutdown.await.unwrap(),
                None => runtime.shutdown().await.unwrap(),
            }
            let sent = peer
                .written()
                .iter()
                .filter(|line| line.contains("session/cancel"))
                .count();
            assert_eq!(sent, cancels, "{ending:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_new_session_supplies_its_configured_model_as_the_native_default() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        let observed = Rc::new(RefCell::new(None));
        policy.configure_session = Some(Rc::new({
            let observed = Rc::clone(&observed);
            move |context| {
                observed.replace(context.agent_default_model_id);
                Box::pin(async { Ok(()) })
            }
        }));
        let (runtime, peer, _) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let _session = start_held_session(&runtime, &peer, &events).await;
        assert_eq!(observed.borrow().as_deref(), Some("native-default"));
        let other = json!([{"id": "provider", "currentValue": "second"}]);
        let scope = sessions::ModelScope::new(env!("CARGO_MANIFEST_DIR"), Some(&other));
        assert!(
            !runtime
                .0
                .state
                .borrow()
                .agent_default_models
                .contains_key(&scope)
        );
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        through_terminal(&mut received).await;
        runtime.release_session("chat-1", Some("native-1"));
    })
    .await;
}

#[tokio::test]
async fn a_delivery_steer_cannot_outlive_its_prompt_during_preparation() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.steering_delivery = Some(Rc::new(Delivery));
        let (runtime, peer, _) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let session = start_held_session(&runtime, &peer, &events).await;
        while received.try_recv().is_ok() {}

        let mut request = steering_request(&runtime, &session.agent_session_id);
        let preparing = Rc::new(Deferred::new());
        let resume = Deferred::new();
        request.prepare_delivery = Rc::new({
            let preparing = Rc::clone(&preparing);
            let ready = resume.shared();
            move || {
                preparing.resolve(());
                let ready = ready.clone();
                Box::pin(async move {
                    ready.await.unwrap();
                    Ok(())
                })
            }
        });
        let steering = runtime.steer(request);
        tokio::pin!(steering);
        assert!(futures::poll!(steering.as_mut()).is_pending());
        preparing.shared().await.unwrap();
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "native-1",
                "update": {"sessionUpdate": "agent_message_chunk", "content": "Synthetic answer"}
            }
        }));
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        assert!(matches!(
            received.recv().await,
            Some(AgentRuntimeEvent::Rows { .. })
        ));
        resume.resolve(());
        assert!(matches!(
            steering.await.unwrap(),
            AgentSteerResult::Rejected {
                reason: Rejection::TurnChanged,
                ..
            }
        ));
        assert_eq!(peer.written().len(), 4);
        let (_, _, outcome) = through_terminal(&mut received).await;
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn delivery_steering_ignores_foreign_echoes_and_publishes_one_terminal() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.steering_delivery = Some(Rc::new(Delivery));
        let (runtime, peer, _) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let session = start_held_session(&runtime, &peer, &events).await;
        while received.try_recv().is_ok() {}

        let steering = runtime.steer(steering_request(&runtime, &session.agent_session_id));
        tokio::pin!(steering);
        assert!(futures::poll!(steering.as_mut()).is_pending());
        let steer = peer_request(&peer, 4).await;
        assert_eq!(steer["params"]["_meta"], json!({"synthetic": {"steer": true}}));
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "native-1",
                "update": {"sessionUpdate": "agent_message_chunk", "content": "Before steering"}
            }
        }));
        for session_id in ["other-session", "native-1"] {
            peer.write_stdout_line(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "Synthetic steering"}},
                    "_meta": {"synthetic": {"steering": {"requestId": steer["id"]}}}
                }
            }));
            tokio::task::yield_now().await;
            if session_id == "other-session" {
                assert!(futures::poll!(steering.as_mut()).is_pending());
                assert!(received.try_recv().is_err());
            }
        }
        assert!(matches!(steering.await.unwrap(), AgentSteerResult::Accepted));
        let Ok(AgentRuntimeEvent::Rows { rows }) = received.try_recv() else {
            panic!("expected buffered output at the matching steering echo")
        };
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0].message, ChatMessage::Assistant(answer) if answer.content == "Before steering"));
        assert!(received.try_recv().is_err(), "the steering echo became a row");

        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "native-1",
                "update": {"sessionUpdate": "agent_message_chunk", "content": "Synthetic answer"}
            }
        }));
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        let Some(AgentRuntimeEvent::Rows { rows }) = received.recv().await else {
            panic!("expected the original answer")
        };
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0].message, ChatMessage::Assistant(answer) if answer.content == "Synthetic answer"));
        assert!(received.try_recv().is_err(), "the run ended before its steer");
        assert!(runtime.capture_steer_target(&session.agent_session_id).is_none());
        respond_to_prompt(
            &peer,
            4,
            json!({"stopReason": "end_turn", "_meta": {"synthetic": {"steering": "absorbed"}}}),
        );
        let Some(AgentRuntimeEvent::RunEnded {
            outcome: ProviderRunOutcome::Finished { .. },
            ..
        }) = received.recv().await
        else {
            panic!("expected one finished run")
        };
        assert!(received.try_recv().is_err(), "the run published a second terminal");
        assert!(!runtime.is_running("native-1"));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_written_steer_failure_is_unknown_and_idle_release_awaits_exit() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.steering_delivery = Some(Rc::new(Delivery));
        let (runtime, peer, _) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let session = start_held_session(&runtime, &peer, &events).await;
        let steering = runtime.steer(steering_request(&runtime, &session.agent_session_id));
        tokio::pin!(steering);
        assert!(futures::poll!(steering.as_mut()).is_pending());
        let steer = peer_request(&peer, 4).await;
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0", "id": steer["id"],
            "error": {"code": -32603, "message": "Synthetic model failure"}
        }));
        let AgentSteerResult::Failed { outcome, .. } = steering.await.unwrap() else {
            panic!("expected an uncertain steer")
        };
        assert_eq!(outcome, AgentSteerFailureOutcome::Unknown);
        let signal = CancellationToken::new();
        let busy = runtime
            .release_idle_session("chat-1", "native-1", &signal)
            .await
            .unwrap_err();
        assert_eq!(
            busy.downcast_ref::<AgentIntegrationError>()
                .map(|error| error.code),
            Some(AgentIntegrationErrorCode::SESSION_BUSY)
        );
        assert!(peer.kills().is_empty());

        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        let (_, _, outcome) = through_terminal(&mut received).await;
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        assert_eq!(
            runtime
                .release_idle_session("other-chat", "native-1", &signal)
                .await
                .unwrap(),
            AcpSessionRelease::NotHeld
        );
        let exited = Deferred::new();
        peer.exit_after_kill(&exited);
        let release = runtime.release_idle_session("chat-1", "native-1", &signal);
        tokio::pin!(release);
        assert!(futures::poll!(release.as_mut()).is_pending());
        assert_eq!(peer.kills(), [AcpSignal::Sigterm]);
        assert!(runtime.session("native-1").is_none());
        assert!(futures::poll!(release.as_mut()).is_pending());
        exited.resolve(());
        assert_eq!(release.await.unwrap(), AcpSessionRelease::Released);
        assert_eq!(
            runtime
                .release_idle_session("chat-1", "", &signal)
                .await
                .unwrap(),
            AcpSessionRelease::NotHeld
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_exclusive_session_waits_for_the_retiring_child_before_resume() {
    bounded(async {
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.resume_strategy = AcpResumeStrategy::AfterChildExit;
        let (runtime, peer, spawns) = held_runtime(policy);
        let (events, mut received) = unbounded_channel();
        let session = start_held_session(&runtime, &peer, &events).await;
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        through_terminal(&mut received).await;
        let exited = Deferred::new();
        peer.exit_after_kill(&exited);
        runtime.release_session("chat-1", Some("native-1"));
        let next = runtime.run_turn(resume(&session, "next", "Resume", &events));
        tokio::pin!(next);
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert_eq!(spawns.get(), 1);
        exited.resolve(());
        assert!(
            next.await
                .unwrap_err()
                .to_string()
                .contains("unexpected second spawn")
        );
        assert_eq!(spawns.get(), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn cancelled_release_leaves_the_exit_fence_for_a_second_reader() {
    bounded(async {
        let (runtime, peer, _) = held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let (events, mut received) = unbounded_channel();
        let _session = start_held_session(&runtime, &peer, &events).await;
        respond_to_prompt(&peer, 3, json!({"stopReason": "end_turn"}));
        through_terminal(&mut received).await;
        let exited = Deferred::new();
        peer.exit_after_kill(&exited);
        let cancelled = CancellationToken::new();
        let first = runtime.release_idle_session("chat-1", "native-1", &cancelled);
        tokio::pin!(first);
        assert!(futures::poll!(first.as_mut()).is_pending());
        cancelled.cancel();
        assert!(first.await.is_err());
        let signal = CancellationToken::new();
        assert_eq!(
            runtime
                .release_idle_session("chat-1", "other", &signal)
                .await
                .unwrap(),
            AcpSessionRelease::NotHeld
        );
        let second = runtime.release_idle_session("chat-1", "native-1", &signal);
        tokio::pin!(second);
        assert!(futures::poll!(second.as_mut()).is_pending());
        assert_eq!(peer.kills(), [AcpSignal::Sigterm]);
        exited.resolve(());
        assert_eq!(second.await.unwrap(), AcpSessionRelease::NotHeld);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_signals_a_child_mid_connect_and_confirms_its_exit() {
    bounded(async {
        let (runtime, control, spawns) =
            held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let exited = Deferred::new();
        control.exit_after_kill(&exited);
        let (events, _received) = unbounded_channel();
        let mut starting = std::pin::pin!(runtime.start_session(AcpStartRequest {
            execution: request("opening", "must not be sent", &events),
            on_session_activated: None,
        }));
        assert!(futures::poll!(&mut starting).is_pending());
        assert_eq!(spawns.get(), 1);
        assert!(control.written().is_empty());

        let mut shutdown = std::pin::pin!(runtime.shutdown());
        assert_eq!(control.kills(), [AcpSignal::Sigterm]);
        assert!(futures::poll!(&mut shutdown).is_pending());
        tokio::time::sleep(Duration::from_millis(
            garcon_agents_common::lifecycle::process_exit_fence::DEFAULT_TIMINGS.term_ms + 1,
        ))
        .await;
        assert_eq!(control.kills(), [AcpSignal::Sigterm, AcpSignal::Sigkill]);
        assert!(futures::poll!(&mut shutdown).is_pending());
        exited.resolve(());
        assert!(starting.await.is_err());
        shutdown.await.unwrap();
        assert!(control.written().is_empty());
    })
    .await;
}

#[tokio::test]
async fn start_is_refused_before_spawn_while_shutdown_is_pending() {
    bounded(async {
        let (runtime, control, spawns) =
            held_runtime(AcpAgentPolicy::new("synthetic", "synthetic-agent"));
        let exited = Deferred::new();
        control.exit_after_kill(&exited);
        let (events, mut received) = unbounded_channel();
        let mut starting = std::pin::pin!(runtime.start_session(AcpStartRequest {
            execution: request("opening", "must not be sent", &events),
            on_session_activated: None,
        }));
        assert!(futures::poll!(&mut starting).is_pending());
        let mut shutdown = std::pin::pin!(runtime.shutdown());
        assert!(futures::poll!(&mut shutdown).is_pending());

        let error = runtime
            .start_session(AcpStartRequest {
                execution: request("late", "must not be sent", &events),
                on_session_activated: None,
            })
            .await
            .err()
            .expect("the owner has closed admission");
        assert!(error.to_string().contains("shutting down"));
        assert_eq!(spawns.get(), 1);
        assert!(received.try_recv().is_err());
        exited.resolve(());
        assert!(starting.await.is_err());
        shutdown.await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn lifecycle_stop_joins_a_resumed_turn_with_an_open_producer() {
    use garcon_interface::{
        execution::{AgentExecution, AgentExecutionResumeRequest},
        producer::{AgentProducerBindRequest, AgentProducers},
        resources::AgentResourceScope,
        services::AgentLifecycle,
    };

    use garcon_agents_common::{
        execution::producer_adapter::create_agent_producer_adapter,
        lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
        native_session::path_native_session::PathNativeSessionCodec,
    };

    use crate::execution::AcpExecution;

    bounded(async {
        let entered = CancellationToken::new();
        let release = CancellationToken::new();
        let mut policy = AcpAgentPolicy::new("synthetic", "synthetic-agent");
        policy.configure_session = Some(Rc::new({
            let (entered, release) = (entered.clone(), release.clone());
            move |_| {
                let (entered, release) = (entered.clone(), release.clone());
                Box::pin(async move {
                    entered.cancel();
                    release.cancelled().await;
                    Err("held configuration failure".into())
                })
            }
        }));
        let (runtime, peer, _) = held_runtime(policy);
        let directory = tempfile::tempdir().unwrap();
        let scope = AgentResourceScope {
            executor_id: "local".into(),
            instance_id: "synthetic-instance".into(),
            integration_id: "synthetic".into(),
        };
        let execution = create_agent_producer_adapter(
            Rc::new(AcpExecution {
                runtime: runtime.clone(),
                native_sessions: Rc::new(PathNativeSessionCodec::new("synthetic")),
            }),
            Rc::new(SilentLogger),
            scope.clone(),
            Rc::new(|| "handle".into()),
        );
        let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
            stop: Some(Box::new(move || {
                let stop = runtime.shutdown();
                Box::pin(async move { stop.await.map_err(Into::into) })
            })),
            ..Default::default()
        });
        lifecycle.start().await.unwrap();
        let request: AgentExecutionResumeRequest = serde_json::from_value(json!({
            "chatId": "chat", "projectPath": directory.path(), "model": "default",
            "permissionMode": "default", "thinkingMode": "none", "runId": "run",
            "settings": {"ownerId": "synthetic", "schemaVersion": 1, "values": {}},
            "producerBinding": {
                "kind": "producer", "id": "binding", "executorId": scope.executor_id,
                "instanceId": scope.instance_id, "integrationId": scope.integration_id,
            },
            "agentSessionId": "saved", "prompt": "must not be sent", "attachments": [],
        }))
        .unwrap();
        execution
            .bind(
                AgentProducerBindRequest {
                    chat_id: request.context.chat_id.clone(),
                    binding: request.context.producer_binding.clone(),
                },
                None,
            )
            .await
            .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let _subscription = execution.subscribe(Rc::new({
            let events = events.clone();
            move |event| {
                events.borrow_mut().push(event);
                Ok(())
            }
        }));
        execution.resume(request, None).await.unwrap();
        for (index, (method, result)) in [
            (
                "initialize",
                Some(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}})),
            ),
            ("notifications/initialized", None),
            ("session/load", Some(json!({}))),
        ]
        .into_iter()
        .enumerate()
        {
            let request: Value = loop {
                if let Some(line) = peer.written().get(index) {
                    break garcon_js::json::from_str(line).unwrap();
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            assert_eq!(request["method"], method);
            if let Some(result) = result {
                peer.write_stdout_line(
                    &json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
                );
            }
        }
        entered.cancelled().await;

        let mut stop = std::pin::pin!(lifecycle.stop());
        assert!(futures::poll!(&mut stop).is_pending());
        assert_eq!(peer.kills(), [AcpSignal::Sigterm]);
        assert!(
            timeout(Duration::from_millis(100), &mut stop)
                .await
                .is_err(),
            "shutdown returned while the producer's resume was held"
        );
        release.cancel();
        stop.await.unwrap();
        let at_stop = events.borrow().len();
        tokio::task::yield_now().await;
        assert_eq!(
            events.borrow().len(),
            at_stop,
            "the open subscriber received a late event"
        );
        assert_eq!(peer.written().len(), 3, "no prompt may be sent after stop");
    })
    .await;
}

async fn bounded(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), test)
                .await
                .expect("the ACP peer must settle");
        })
        .await;
}

struct Admission(CancellationToken);

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn runtime_signal_forwards_cancelled_admission_before_returning() {
    LocalSet::new()
        .run_until(async {
            let admission = Admission(CancellationToken::new());
            admission.0.cancel();
            let runtime_signal = RuntimeSignal::new(SignalReasons {
                lifetime: CancellationToken::new(),
                admission: Some(Rc::new(admission)),
                pending: None,
                agent_id: "synthetic".to_owned(),
            });
            assert!(
                runtime_signal.token.is_cancelled(),
                "admission cancellation must reach the runtime token at construction"
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_non_string_session_ids_before_registration_or_publication() {
    bounded(async {
        for reply in [
            r#"{}"#,
            r#"{"sessionId":17}"#,
            r#"{"sessionId":{"id":"native-1"}}"#,
        ] {
            let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, Some(reply));
            let error = runtime
                .start_session(AcpStartRequest {
                    execution: request("bad", "must not be sent", &sender),
                    on_session_activated: Some(Rc::new(|_| {
                        panic!("malformed session must not be activated")
                    })),
                })
                .await
                .err()
                .expect("malformed session must fail");
            let provider = error
                .downcast_ref::<AgentIntegrationError>()
                .expect("expected a provider failure");
            assert_eq!(provider.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
            assert_eq!(
                provider.message,
                "ACP session response did not include a string sessionId"
            );
            assert!(!provider.retryable);
            assert!(runtime.sessions().is_empty());
            assert!(events.try_recv().is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn accepts_an_empty_string_id_but_preserves_the_null_reply_type_error() {
    bounded(async {
        let (runtime, sender, _) = setup(AcpAbortStrategy::Cancel, Some(r#"{"sessionId":""}"#));
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("empty", "empty ID", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        assert_eq!(session.agent_session_id, "");
        assert!(session.native_path.is_none());
        runtime.shutdown().await.unwrap();

        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, Some("null"));
        let error = runtime
            .start_session(AcpStartRequest {
                execution: request("null", "must not be sent", &sender),
                on_session_activated: None,
            })
            .await
            .err()
            .expect("null has no sessionId property");
        assert_eq!(
            garcon_interface::diagnostics::error_metadata(error.as_ref()).name,
            "Error"
        );
        assert_eq!(
            error.to_string(),
            "null is not an object (evaluating 'opened.sessionId')"
        );
        assert!(runtime.sessions().is_empty());
        assert!(events.try_recv().is_err());
    })
    .await;
}

#[tokio::test]
async fn the_running_runtime_emits_the_same_rows_and_terminal_outcomes_as_bun() {
    bounded(async {
        let expected: Value = garcon_js::json::parse(include_str!("../../tests/fixtures/acp-agent-runtime-wire.json")).unwrap();
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let session = runtime.start_session(AcpStartRequest {
            execution: request("first", "first", &sender), on_session_activated: None,
        }).await.unwrap();
        let mut replies = Vec::new();
        for (run_id, text) in [("first", "first:1"), ("second", "second:2")] {
            if run_id == "second" {
                runtime.run_turn(AcpResumeRequest {
                    execution: request(run_id, "second", &sender),
                    agent_session_id: session.agent_session_id.clone(),
                    native_path: session.native_path.clone(),
                }).await.unwrap();
            }
            let Some(AgentRuntimeEvent::Rows { rows }) = events.recv().await else { panic!("expected a row") };
            let rows: Vec<_> = rows.into_iter().map(|row| row.message).collect();
            replies.push(json!({"event": "rows", "rows": rows}));
            let Some(AgentRuntimeEvent::RunEnded {
                run_id: id,
                outcome: ProviderRunOutcome::Finished { final_response: Some(final_response) },
                ..
            }) = events.recv().await else { panic!("expected a finished turn") };
            assert_eq!(id, run_id);
            assert_eq!(final_response, AgentFinalResponse::Text { text: text.to_owned() });
            replies.push(json!({"event": "run-ended", "runId": id, "outcome": "finished", "finalResponse": final_response}));
        }
        let actual = json!({
            "session": {"agentSessionId": session.agent_session_id, "nativePath": session.native_path},
            "replies": replies,
        });
        assert_eq!(actual, expected);
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn publishes_source_metadata_for_a_confirmed_prompt_boundary() {
    bounded(async {
        let converter = Rc::new(Converter::default());
        converter
            .finish_source
            .replace(Some("native-entry-1".to_owned()));
        let (runtime, sender, mut events) = setup_with_converter(
            AcpAbortStrategy::Cancel,
            None,
            converter,
            Rc::new(TestProxy::direct()),
        );
        runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let mut rows = Vec::new();
        loop {
            match events.recv().await.expect("the run publishes a terminal") {
                AgentRuntimeEvent::Rows { rows: published } => rows.extend(published),
                AgentRuntimeEvent::RunEnded { outcome, .. } => {
                    assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
                    break;
                }
                _ => {}
            }
        }
        let [row] = rows.as_slice() else {
            panic!("expected one produced row, got {} rows", rows.len());
        };
        assert_eq!(
            row.message,
            ChatMessage::Assistant(AssistantMessage {
                timestamp: "1970-01-01T00:00:00.000Z".to_owned(),
                content: "first:1".to_owned(),
                questions: None,
            })
        );
        assert_eq!(
            row.provider_meta.as_ref().map(|meta| meta.as_value()),
            Some(&json!({"entryId": "native-entry-1"}))
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_turn_cannot_publish_a_source_even_if_the_peer_replies_end_turn() {
    bounded(async {
        for abort in [true, false] {
            let converter = Rc::new(Converter::default());
            converter
                .finish_source
                .replace(Some("native-entry-1".into()));
            let (runtime, sender, mut events) = setup_with_converter(
                AcpAbortStrategy::Cancel,
                None,
                converter,
                Rc::new(TestProxy::direct()),
            );
            let admission = Rc::new(Admission(CancellationToken::new()));
            let mut execution = request("first", "permission", &sender);
            execution.execution_admission = Some(admission.clone());
            let session = runtime
                .start_session(AcpStartRequest {
                    execution,
                    on_session_activated: None,
                })
                .await
                .unwrap();
            let Some(AgentRuntimeEvent::Permission {
                decision: Some(decision),
                ..
            }) = events.recv().await
            else {
                panic!("expected permission before the prompt reply");
            };
            decision
                .respond(PermissionDecisionPayload {
                    allow: true,
                    always_allow: None,
                    response: None,
                })
                .await
                .unwrap();
            if abort {
                assert!(runtime.abort(&session.agent_session_id));
            } else {
                admission.0.cancel();
            }
            let Some(AgentRuntimeEvent::Rows { rows }) = events.recv().await else {
                panic!("expected the buffered reply");
            };
            assert_eq!(rows.len(), 1);
            assert!(rows[0].provider_meta.is_none());
            runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn publishes_permission_and_terminal_output_only_for_the_owning_session() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "permission", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        assert_eq!(session.agent_session_id, "native-1");
        assert_eq!(session.native_path.as_deref(), Some("!synthetic:native-1"));
        let Some(AgentRuntimeEvent::Permission {
            run_id,
            lifecycle:
                AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
                    permission_occurrence_id,
                    requested_tool,
                    ..
                }),
            decision: Some(decision),
        }) = events.recv().await
        else {
            panic!("expected the permission event")
        };
        assert_eq!(run_id, "first");
        assert_eq!(permission_occurrence_id, "occurrence-1");
        assert_eq!(requested_tool.tool_id(), "tool-1");
        assert!(runtime.is_running("native-1"));
        decision
            .respond(PermissionDecisionPayload {
                allow: false,
                always_allow: None,
                response: None,
            })
            .await
            .unwrap();
        let Some(AgentRuntimeEvent::Rows { rows }) = events.recv().await else {
            panic!("expected the assistant row")
        };
        assert_eq!(rows.len(), 1);
        let ChatMessage::Assistant(answer) = &rows[0].message else {
            panic!("expected assistant text")
        };
        assert_eq!(answer.content, "before permission no");
        let Some(AgentRuntimeEvent::RunEnded {
            run_id,
            outcome:
                ProviderRunOutcome::Finished {
                    final_response: Some(AgentFinalResponse::Text { text }),
                },
            ..
        }) = events.recv().await
        else {
            panic!("expected the terminal event")
        };
        assert_eq!(run_id, "first");
        assert_eq!(text, "before permission no");
        assert!(!runtime.is_running("native-1"));
        assert!(runtime.retains_session("chat-1", "native-1"));
        assert!(!runtime.retains_session("chat-2", "native-1"));
        let late = decision
            .respond(PermissionDecisionPayload {
                allow: true,
                always_allow: None,
                response: None,
            })
            .await
            .unwrap_err();
        assert_eq!(
            late.to_string(),
            "ACP permission occurrence is no longer pending"
        );
        runtime.shutdown().await.unwrap();
        assert!(!runtime.retains_session("chat-1", "native-1"));
    })
    .await;
}

#[tokio::test]
async fn resumes_the_exact_session_and_replaces_only_the_restart_policy_process() {
    bounded(async {
        for (strategy, prompts) in [
            (AcpAbortStrategy::Cancel, 2),
            (AcpAbortStrategy::ProcessRestart, 1),
        ] {
            let reads = Rc::new(TestProxy::direct());
            let (runtime, sender, mut events) =
                setup_with_converter(strategy, None, Rc::default(), reads.clone());
            let session = runtime
                .start_session(AcpStartRequest {
                    execution: request("first", "hold", &sender),
                    on_session_activated: None,
                })
                .await
                .unwrap();
            let id = session.agent_session_id;
            assert!(runtime.is_running(&id));
            assert!(runtime.abort(&id));
            runtime
                .run_turn(AcpResumeRequest {
                    execution: request("second", "answer", &sender),
                    agent_session_id: id.clone(),
                    native_path: session.native_path,
                })
                .await
                .unwrap();
            let mut terminal = None;
            while let Ok(event) = events.try_recv() {
                if let AgentRuntimeEvent::RunEnded {
                    run_id, outcome, ..
                } = event
                {
                    assert_eq!(run_id, "second");
                    assert!(terminal.replace(outcome).is_none());
                }
            }
            let Some(ProviderRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text { text }),
            }) = terminal
            else {
                panic!("expected the resumed turn to finish");
            };
            assert_eq!(text, format!("answer:{prompts}"));
            assert_eq!(reads.calls(), if prompts == 2 { 1 } else { 2 });
            assert!(!runtime.is_running(&id));
            runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

async fn through_terminal(
    events: &mut UnboundedReceiver<AgentRuntimeEvent>,
) -> (Vec<ChatMessage>, String, ProviderRunOutcome) {
    let mut rows = Vec::new();
    loop {
        match events.recv().await.expect("the run publishes a terminal") {
            AgentRuntimeEvent::Rows { rows: published } => {
                rows.extend(published.into_iter().map(|row| row.message));
            }
            AgentRuntimeEvent::RunEnded {
                run_id, outcome, ..
            } => return (rows, run_id, outcome),
            _ => {}
        }
    }
}

fn resume(
    session: &AcpStartedSession,
    run_id: &str,
    command: &str,
    sender: &UnboundedSender<AgentRuntimeEvent>,
) -> AcpResumeRequest {
    AcpResumeRequest {
        execution: request(run_id, command, sender),
        agent_session_id: session.agent_session_id.clone(),
        native_path: session.native_path.clone(),
    }
}

fn answered(rows: &[ChatMessage], expected: &str) {
    let [ChatMessage::Assistant(answer)] = rows else {
        panic!("expected one answer row, got {} rows", rows.len());
    };
    assert_eq!(answer.content, expected);
}

#[tokio::test]
async fn a_panicking_publisher_loses_only_its_event() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let mut first = request("first", "first", &sender);
        first.operation = runtime_operation(
            "first".to_owned(),
            Rc::new({
                let sender = sender.clone();
                let failed = Cell::new(false);
                move |event| {
                    if matches!(event, AgentRuntimeEvent::Rows { .. }) && !failed.replace(true) {
                        panic!("synthetic publisher failure");
                    }
                    let _ = sender.send(event);
                }
            }),
        );
        let session = runtime
            .start_session(AcpStartRequest {
                execution: first,
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "first");
        assert!(
            rows.is_empty(),
            "the panicking publisher's row was delivered"
        );
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        assert!(!runtime.is_running(&session.agent_session_id));

        runtime
            .run_turn(resume(&session, "second", "second", &sender))
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        answered(&rows, "second:2");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_turn_panic_after_activation_fails_its_run_once_and_replaces_its_process() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (_, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "first");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));

        let fault = garcon_base::panic_containment::test_fault::arm_once("acp.turn");
        let error = runtime
            .run_turn(resume(&session, "second", "second", &sender))
            .await
            .unwrap_err();
        drop(fault);
        assert_eq!(error.to_string(), "ACP turn failed");
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        let ProviderRunOutcome::Failed { error: Some(error) } = outcome else {
            panic!("expected the panicked run to fail");
        };
        assert_eq!(error.code, "PROVIDER_FAILURE");
        assert_eq!(error.message.as_deref(), Some("ACP turn failed"));
        assert!(
            matches!(rows.last(), Some(ChatMessage::Error(row)) if row.content == "ACP turn failed")
        );
        assert!(events.try_recv().is_err(), "the panicked run ended twice");
        let id = &session.agent_session_id;
        assert!(!runtime.is_running(id));
        assert!(runtime.session(id).is_none());
        assert!(runtime.0.state.borrow().pending_permissions.is_empty());

        runtime
            .run_turn(resume(&session, "third", "third", &sender))
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "third");
        answered(&rows, "third:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_panic_while_a_start_activates_fails_the_start_and_frees_its_session() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let error = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: Some(Rc::new(
                    |_: &AcpStartedSession| -> ExecutorResult<()> {
                        panic!("synthetic activation failure")
                    },
                )),
            })
            .await
            .err()
            .expect("a start whose activation panicked fails");
        assert_eq!(error.to_string(), "ACP turn failed");
        let (_, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "first");
        assert!(matches!(outcome, ProviderRunOutcome::Failed { .. }));
        assert!(runtime.get_running_sessions().is_empty());
        assert!(runtime.session("native-1").is_none());

        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("second", "second", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        answered(&rows, "second:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        assert!(!runtime.is_running(&session.agent_session_id));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_unwind_after_a_settled_turn_still_retires_its_session() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let fault = garcon_base::panic_containment::test_fault::arm_once("acp.turn.settled");
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        drop(fault);
        assert_eq!(run_id, "first");
        answered(&rows, "first:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        assert!(events.try_recv().is_err(), "the settled turn ended twice");
        let id = &session.agent_session_id;
        assert!(!runtime.is_running(id));
        assert!(runtime.session(id).is_none());

        runtime
            .run_turn(resume(&session, "second", "second", &sender))
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        answered(&rows, "second:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_turn_dropped_by_an_outer_boundary_after_a_sibling_panic_frees_its_session() {
    bounded(async {
        let (runtime, sender, mut events) = setup(AcpAbortStrategy::Cancel, None);
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (_, run_id, _) = through_terminal(&mut events).await;
        assert_eq!(run_id, "first");
        let id = session.agent_session_id.clone();

        let outer = garcon_base::panic_containment::contain_future("test.outer", {
            let runtime = runtime.clone();
            let resumed = resume(&session, "second", "hold", &sender);
            let id = id.clone();
            async move {
                let turn = runtime.run_turn(resumed);
                let sibling = async {
                    while !runtime
                        .session(&id)
                        .is_some_and(|session| session.borrow().active_turn.is_some())
                    {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    panic!("synthetic sibling failure");
                };
                tokio::join!(turn, sibling)
            }
        })
        .await;
        assert!(outer.is_err());
        let (_, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        assert!(matches!(outcome, ProviderRunOutcome::Failed { .. }));
        assert!(!runtime.is_running(&id));
        assert!(runtime.session(&id).is_none());

        runtime
            .run_turn(resume(&session, "third", "third", &sender))
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "third");
        answered(&rows, "third:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_converter_release_panic_during_abandoned_turn_cleanup_closes_its_process() {
    bounded(async {
        let converter = Rc::new(Converter::default());
        let (runtime, sender, mut events) = setup_with_converter(
            AcpAbortStrategy::Cancel,
            None,
            converter.clone(),
            Rc::new(TestProxy::direct()),
        );
        let session = runtime
            .start_session(AcpStartRequest {
                execution: request("first", "first", &sender),
                on_session_activated: None,
            })
            .await
            .unwrap();
        let (_, _, outcome) = through_terminal(&mut events).await;
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));

        let id = &session.agent_session_id;
        let client = Rc::clone(&runtime.session(id).unwrap().borrow().client);
        let received_update = Rc::new(Deferred::new());
        let _rpc = client.on_rpc_message({
            let received_update = received_update.clone();
            move |message| {
                if message.method() == Some("session/update") {
                    received_update.resolve(());
                }
                Ok(())
            }
        });
        let exited = Rc::new(Deferred::new());
        let _exit = client.on_exit({
            let exited = exited.clone();
            move |code| exited.resolve(code)
        });
        let mut abandoned = Box::pin(runtime.run_turn(resume(&session, "second", "hold", &sender)));
        tokio::select! {
            result = &mut abandoned => panic!("held turn unexpectedly settled: {result:?}"),
            update = received_update.shared() => update.unwrap(),
        }
        assert!(client.is_connected());
        converter.release_fault.set(ReleaseFault::Armed);
        drop(abandoned);
        let (_, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "second");
        let ProviderRunOutcome::Failed { error: Some(error) } = outcome else {
            panic!("expected the abandoned run to fail");
        };
        assert_eq!(error.code, "PROVIDER_FAILURE");
        assert_eq!(error.message.as_deref(), Some("ACP turn failed"));
        assert_eq!(converter.release_fault.get(), ReleaseFault::Fired);
        assert!(runtime.session(id).is_none());
        assert!(
            !client.is_connected(),
            "abandoned turn left its process connected"
        );
        exited.shared().await.unwrap();

        runtime
            .run_turn(resume(&session, "third", "third", &sender))
            .await
            .unwrap();
        let (rows, run_id, outcome) = through_terminal(&mut events).await;
        assert_eq!(run_id, "third");
        answered(&rows, "third:1");
        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[test]
fn a_turn_dropped_with_its_local_set_during_shutdown_publishes_no_terminal() {
    let tokio_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let (runtime, _sender, mut events, id) = local.block_on(&tokio_runtime, async {
        let (runtime, sender, events) = setup(AcpAbortStrategy::Cancel, None);
        let session = timeout(
            Duration::from_secs(10),
            runtime.start_session(AcpStartRequest {
                execution: request("first", "hold", &sender),
                on_session_activated: None,
            }),
        )
        .await
        .expect("the held turn activates")
        .unwrap();
        (runtime, sender, events, session.agent_session_id)
    });
    assert!(runtime.is_running(&id));

    let _entered = tokio_runtime.enter();
    runtime.0.shutdown.seal();
    drop(local);
    assert!(!runtime.is_running(&id));
    assert!(runtime.session(&id).is_none());
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, AgentRuntimeEvent::RunEnded { .. }),
            "a terminal was published after shutdown began"
        );
    }
    drop(runtime);
}

#[test]
fn cancel_delay_preserves_default_truncation_and_immediate_values() {
    assert_eq!(cancel_settle_timeout(None), Duration::from_secs(10));
    assert_eq!(cancel_settle_timeout(Some(12.9)), Duration::from_millis(12));
    for ms in [0.0, -1.0, 0.9, f64::NAN, f64::INFINITY] {
        assert_eq!(cancel_settle_timeout(Some(ms)), Duration::ZERO);
    }
}
