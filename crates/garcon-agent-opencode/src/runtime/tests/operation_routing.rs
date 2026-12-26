use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimePermissionResponse,
};
use garcon_base::log::AgentLogger;
use garcon_contract::{
    chat_command_contracts::{PermissionDecisionPayload, PermissionDecisionResponse},
    chat_modes::PermissionMode,
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    producer::{
        AgentFinalResponse, AgentProviderPermissionLifecycle, AgentRequestedPermission,
        AgentRunFailureDetail,
    },
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use serde_json::{Map, Value, json};
use tokio::{
    sync::mpsc,
    task::{JoinHandle, spawn_local},
};

use super::{
    abort::{HeldReply, called, calls, connect, flush_events, stream_for, wait_for},
    *,
};
use garcon_test_doubles::{LogLevel, RecordingLogger};

mod permissions;
mod session_status;

const UNROUTED: &str = "Ignoring an OpenCode event without an operation identity";
const DROPPING_COMPACTION_PART: &str = "Dropping an OpenCode compaction part";

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => *byte == b'4',
            19 => matches!(byte, b'8'..=b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

fn matches(actual: &Value, expected: &Value) -> bool {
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
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| matches(actual, expected))
        }
        _ => actual == expected,
    }
}

fn assert_matches(actual: &Value, expected: &Value) {
    assert!(
        matches(actual, expected),
        "expected {actual} to match {expected}"
    );
}

#[derive(Default)]
struct Operation {
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    steerable: Rc<Cell<usize>>,
}

#[derive(Debug, PartialEq)]
enum Terminal {
    Finished {
        run: String,
        final_response: Option<AgentFinalResponse>,
    },
    Failed {
        run: String,
        error: Option<AgentRunFailureDetail>,
    },
}

struct Requested {
    run_id: String,
    lifecycle: AgentProviderPermissionLifecycle,
    decision: Rc<dyn RuntimePermissionResponse>,
}

impl Requested {
    fn lifecycle(&self) -> Value {
        serde_json::to_value(&self.lifecycle).unwrap()
    }

    fn occurrence_id(&self) -> &str {
        let AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
            permission_occurrence_id,
            ..
        }) = &self.lifecycle
        else {
            unreachable!("fixture only records requested permissions");
        };
        permission_occurrence_id
    }

    fn requested_tool(&self) -> Value {
        let lifecycle = self.lifecycle();
        lifecycle["requestedTool"].clone()
    }
}

fn event_json(event: &AgentRuntimeEvent) -> Value {
    match event {
        AgentRuntimeEvent::Rows { rows } => json!({"type": "rows", "rows": rows}),
        AgentRuntimeEvent::Session { .. } => json!({"type": "session"}),
        AgentRuntimeEvent::Notice {
            run_id,
            content,
            title,
        } => json!({"type": "notice", "runId": run_id, "content": content, "title": title}),
        AgentRuntimeEvent::Permission {
            run_id, lifecycle, ..
        } => json!({"type": "permission", "runId": run_id, "lifecycle": lifecycle}),
        AgentRuntimeEvent::RunEnded { run_id, .. } => json!({"type": "run-ended", "runId": run_id}),
        AgentRuntimeEvent::Steerable => json!({"type": "steerable"}),
        AgentRuntimeEvent::PublicationGap => json!({"type": "publication-gap"}),
    }
}

impl Operation {
    fn request(
        &self,
        run: &str,
        command: &str,
        chat_id: &str,
        mode: PermissionMode,
    ) -> OpenCodeStartRequest {
        OpenCodeStartRequest {
            command: command.to_owned(),
            images: vec![],
            on_session_activated: None,
            execution: OpenCodeExecutionRequest {
                chat_id: chat_id.to_owned(),
                project_path: "/repo".to_owned(),
                model: None,
                permission_mode: mode,
                thinking_mode: None,
                execution_admission: None,
                operation: AgentRuntimeOperation {
                    run_id: run.to_owned(),
                    publish: Rc::new({
                        let events = self.events.clone();
                        let steerable = self.steerable.clone();
                        move |event| match event {
                            AgentRuntimeEvent::Steerable => steerable.set(steerable.get() + 1),
                            other => events.borrow_mut().push(other),
                        }
                    }),
                },
            },
        }
    }

    fn len(&self) -> usize {
        self.events.borrow().len()
    }

    fn types(&self) -> Vec<&'static str> {
        self.events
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

    fn json(&self) -> String {
        let events = self.events.borrow();
        serde_json::to_string(&events.iter().map(event_json).collect::<Vec<_>>()).unwrap()
    }

    fn rows(&self) -> Vec<Value> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Rows { rows } => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|row| serde_json::to_value(row).unwrap())
            .collect()
    }

    fn contents(&self) -> Vec<String> {
        self.rows()
            .iter()
            .map(|row| row["message"]["content"].as_str().unwrap().to_owned())
            .collect()
    }

    fn permissions(&self) -> Vec<Requested> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::Permission {
                    run_id,
                    lifecycle,
                    decision: Some(decision),
                } => Some(Requested {
                    run_id: run_id.clone(),
                    lifecycle: lifecycle.clone(),
                    decision: decision.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn terminal(&self) -> Option<Terminal> {
        let terminals = self
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Finished { final_response },
                    ..
                } => Some(Terminal::Finished {
                    run: run_id.clone(),
                    final_response: final_response.clone(),
                }),
                AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Failed { error },
                    ..
                } => Some(Terminal::Failed {
                    run: run_id.clone(),
                    error: error.clone(),
                }),
                _ => None,
            })
            .collect::<Vec<_>>();
        match terminals.len() {
            1 => terminals.into_iter().next(),
            count => panic!("expected one terminal event, got {count}"),
        }
    }

    fn ended(&self) -> bool {
        self.events
            .borrow()
            .iter()
            .any(|event| matches!(event, AgentRuntimeEvent::RunEnded { .. }))
    }
}

fn assert_finished(operation: &Operation, run: &str) {
    assert_eq!(
        operation.terminal(),
        Some(Terminal::Finished {
            run: run.to_owned(),
            final_response: None,
        }),
        "{}",
        operation.json()
    );
}

fn allow() -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    }
}

fn deny() -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow: false,
        always_allow: None,
        response: None,
    }
}

fn question(response: Value) -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: Some(PermissionDecisionResponse::Provider(Opaque::from_value(
            response,
        ))),
    }
}

fn missing_request() -> OpenCodeSdkResult {
    OpenCodeSdkResult::failure(
        json!({"name": "NotFoundError", "data": {"message": "Question request not found"}}),
        404,
    )
}

struct Completion {
    prompt: usize,
    result: ExecutorResult<OpenCodeSdkResult>,
}

struct PendingPrompt {
    part_id: String,
    reply: HeldReply,
}

#[derive(Clone, Copy)]
enum CompactionPart {
    Control,
    Continuation,
}

struct Stream {
    events: mpsc::UnboundedSender<Value>,
    prompts: Vec<Option<PendingPrompt>>,
    by_part: HashMap<String, usize>,
    by_session: HashMap<String, usize>,
    by_message: HashMap<String, usize>,
    completions: VecDeque<Completion>,
}

impl Stream {
    fn new(instance: &InstanceFixture) -> Self {
        let events = stream_for(instance);
        connect(&events);
        Self {
            events,
            prompts: Vec::new(),
            by_part: HashMap::new(),
            by_session: HashMap::new(),
            by_message: HashMap::new(),
            completions: VecDeque::new(),
        }
    }

    fn part_id(&self, call_index: usize) -> &str {
        &self.prompts[call_index]
            .as_ref()
            .expect("prompt request held")
            .part_id
    }

    fn hold(&mut self, parameters: &Map<String, Value>, reply: HeldReply) {
        let part_id = parameters["parts"][0]["id"].as_str().unwrap().to_owned();
        self.by_session.insert(
            parameters["sessionID"].as_str().unwrap().to_owned(),
            self.prompts.len(),
        );
        self.by_part.insert(part_id.clone(), self.prompts.len());
        self.prompts.push(Some(PendingPrompt { part_id, reply }));
    }

    fn observe(&mut self, event: &Value, complete_prompt: bool) {
        let payload = &event["payload"];
        let properties = &payload["properties"];
        match payload["type"].as_str() {
            Some("message.part.updated") => {
                let part = &properties["part"];
                let request = part["metadata"]["garcon_operation_part_id"]
                    .as_str()
                    .or_else(|| part["id"].as_str())
                    .and_then(|part_id| self.by_part.get(part_id).copied())
                    .or_else(|| {
                        (part["metadata"]["compaction_continue"] == json!(true)).then(|| {
                            let session_id = part["sessionID"].as_str().unwrap_or_else(|| {
                                properties["sessionID"].as_str().unwrap_or_default()
                            });
                            self.by_session.get(session_id).copied()
                        })?
                    });
                if let Some(request) = request
                    && let Some(message_id) = part["messageID"].as_str()
                {
                    self.by_message.insert(message_id.to_owned(), request);
                }
            }
            Some("message.updated") if complete_prompt => {
                let info = &properties["info"];
                if info["time"]["completed"].is_number() {
                    self.resolve_prompt(info, Vec::new());
                }
            }
            _ => {}
        }
    }

    fn resolve_prompt(&mut self, info: &Value, parts: Vec<Value>) {
        if let Some(&prompt) = info["parentID"]
            .as_str()
            .and_then(|parent| self.by_message.get(parent))
        {
            self.completions.push_back(Completion {
                prompt,
                result: Ok(OpenCodeSdkResult::success(
                    json!({"info": info, "parts": parts}),
                    200,
                )),
            });
        }
    }

    fn fail_prompt(&mut self, message_id: &str, message: &str) {
        let prompt = *self
            .by_message
            .get(message_id)
            .expect("a prompt request bound to the message");
        self.completions.push_back(Completion {
            prompt,
            result: Ok(OpenCodeSdkResult::thrown(json!({
                "name": "ProviderError", "data": {"message": message},
            }))),
        });
    }

    async fn abort_prompt(&mut self, session_id: &str) {
        let prompt = *self
            .by_session
            .get(session_id)
            .expect("a prompt request for the session");
        let part_id = self.part_id(prompt).to_owned();
        self.by_part.remove(&part_id);
        let pending = self.prompts[prompt].take().expect("prompt request held");
        pending
            .reply
            .send(Err(error("Error", "OpenCode operation route retired")))
            .await;
    }

    async fn settle(&mut self) {
        while let Some(Completion { prompt, result }) = self.completions.pop_front() {
            if let Some(pending) = self.prompts[prompt].take() {
                pending.reply.send(result).await;
            }
        }
    }
}

struct Fixture {
    runtime: Rc<OpenCodeRuntime>,
    instance: InstanceFixture,
    stream: Stream,
    diagnostics: Rc<RecordingLogger>,
}

fn parameters(
    client: &Client,
    operation: OpenCodeRequest,
    occurrence: usize,
) -> Map<String, Value> {
    calls(&[client])
        .into_iter()
        .filter(|(called, _)| *called == operation)
        .map(|(_, parameters)| parameters)
        .nth(occurrence)
        .unwrap_or_else(|| panic!("no {operation:?} call {occurrence}"))
}

async fn fixture(session_ids: &[&str]) -> Fixture {
    let instance = InstanceFixture::new(true);
    *instance.client.sessions.borrow_mut() = session_ids.iter().map(|id| json!(id)).collect();
    let stream = Stream::new(&instance);
    let diagnostics = Rc::new(RecordingLogger::default());
    let logger: Rc<dyn AgentLogger> = diagnostics.clone();
    let runtime = runtime_with_options(
        &[&instance],
        OpenCodeRuntimeOptions {
            logger: Some(logger),
            ..Default::default()
        },
    );
    Fixture {
        runtime,
        instance,
        stream,
        diagnostics,
    }
}

fn event(kind: &str, id: &str, properties: Value) -> Value {
    json!({"directory": "/repo", "payload": {"id": id, "type": kind, "properties": properties}})
}

fn event_number(number: u64) -> String {
    format!("event-{number:02}")
}

impl Fixture {
    async fn start(
        &mut self,
        operation: &Operation,
        run: &str,
        command: &str,
        chat_id: &str,
        mode: PermissionMode,
    ) -> ExecutorResult<String> {
        let reply = HeldReply::install(&self.instance.client.prompt_reply);
        let result = self
            .runtime
            .start_session(operation.request(run, command, chat_id, mode))
            .await;
        if result.is_ok() {
            self.register(reply).await;
        } else {
            self.instance.client.prompt_reply.take();
        }
        result
    }

    async fn resume(
        &mut self,
        operation: &Operation,
        run: &str,
        command: &str,
        chat_id: &str,
        session: &str,
    ) -> JoinHandle<ExecutorResult<()>> {
        let reply = HeldReply::install(&self.instance.client.prompt_reply);
        let resume = OpenCodeResumeRequest {
            agent_session_id: session.to_owned(),
            start: operation.request(run, command, chat_id, PermissionMode::Default),
        };
        let turn = spawn_local({
            let runtime = self.runtime.clone();
            async move { runtime.run_turn(resume).await }
        });
        self.register(reply).await;
        turn
    }

    fn part_id(&self, call_index: usize) -> &str {
        self.stream.part_id(call_index)
    }

    fn client(&self) -> &Client {
        &self.instance.client
    }

    async fn register(&mut self, reply: HeldReply) {
        let occurrence = self.stream.prompts.len();
        wait_for(|| called(&[&*self.instance.client], OpenCodeRequest::SessionPrompt) > occurrence)
            .await;
        let prompt = parameters(
            &self.instance.client,
            OpenCodeRequest::SessionPrompt,
            occurrence,
        );
        self.stream.hold(&prompt, reply);
    }

    async fn push(&mut self, event: Value) {
        self.push_event(event, true).await;
    }

    async fn push_without_completing(&mut self, event: Value) {
        self.push_event(event, false).await;
    }

    async fn push_event(&mut self, event: Value, complete_prompt: bool) {
        self.stream.observe(&event, complete_prompt);
        self.stream.events.send(event).unwrap();
        flush_events(&self.runtime, &self.stream.events).await;
    }

    async fn settle(&mut self) {
        self.stream.settle().await;
    }

    async fn push_prompt(
        &mut self,
        event_id: &str,
        message_id: &str,
        part_id: &str,
        session_id: &str,
        text: &str,
    ) {
        self.push(event(
            "message.part.updated",
            event_id,
            json!({"sessionID": session_id, "part": {
                "id": part_id, "messageID": message_id, "type": "text", "text": text,
            }}),
        ))
        .await;
    }

    async fn push_assistant(
        &mut self,
        number: u64,
        message_id: &str,
        parent_id: &str,
        session_id: &str,
        text: &str,
    ) {
        self.push(event(
            "message.updated",
            &event_number(number),
            json!({"sessionID": session_id, "info": {
                "id": message_id, "role": "assistant", "parentID": parent_id,
            }}),
        ))
        .await;
        self.push(event(
            "message.part.updated",
            &event_number(number + 1),
            json!({"sessionID": session_id, "part": {
                "id": format!("part-{message_id}"), "messageID": message_id,
                "type": "text", "text": text,
            }}),
        ))
        .await;
    }

    fn terminal(event_id: &str, message_id: &str, parent_id: &str, session_id: &str) -> Value {
        event(
            "message.updated",
            event_id,
            json!({"sessionID": session_id, "info": {
                "id": message_id, "role": "assistant", "parentID": parent_id,
                "finish": "stop", "time": {"completed": 1},
            }}),
        )
    }

    async fn push_terminal(
        &mut self,
        event_id: &str,
        message_id: &str,
        parent_id: &str,
        session_id: &str,
    ) {
        let terminal = Self::terminal(event_id, message_id, parent_id, session_id);
        self.push(terminal).await;
    }

    async fn push_terminal_without_completing(
        &mut self,
        event_id: &str,
        message_id: &str,
        parent_id: &str,
        session_id: &str,
    ) {
        let terminal = Self::terminal(event_id, message_id, parent_id, session_id);
        self.push_without_completing(terminal).await;
    }

    async fn push_compaction_part(
        &mut self,
        event_id: &str,
        kind: CompactionPart,
        message_id: Option<&str>,
        part_id: Option<&str>,
        session_id: &str,
    ) {
        let mut part = match kind {
            CompactionPart::Control => json!({"type": "compaction", "auto": true}),
            CompactionPart::Continuation => json!({
                "type": "text", "synthetic": true,
                "metadata": {"compaction_continue": true},
                "text": "Continue after automatic compaction.",
            }),
        };
        if let Some(part_id) = part_id {
            part["id"] = json!(part_id);
        }
        if let Some(message_id) = message_id {
            part["messageID"] = json!(message_id);
        }
        self.push(event(
            "message.part.updated",
            event_id,
            json!({"sessionID": session_id, "part": part}),
        ))
        .await;
    }

    async fn push_completed_compaction_summary(
        &mut self,
        event_id: &str,
        message_id: &str,
        parent_id: &str,
        session_id: &str,
    ) {
        self.push_without_completing(event(
            "message.updated",
            event_id,
            json!({"sessionID": session_id, "info": {
                "id": message_id, "role": "assistant", "parentID": parent_id,
                "summary": true, "finish": "stop", "time": {"completed": 1},
            }}),
        ))
        .await;
    }

    async fn push_task_child(
        &mut self,
        child_session_id: &str,
        event_id: &str,
        message_id: &str,
        parent_session_id: &str,
    ) {
        self.push(event(
            "message.part.updated",
            event_id,
            json!({"sessionID": parent_session_id, "part": {
                "id": format!("part-task-{child_session_id}"), "messageID": message_id,
                "type": "tool", "tool": "task", "callID": format!("call-task-{child_session_id}"),
                "state": {
                    "status": "running",
                    "input": {"description": "Run a deterministic child task"},
                    "metadata": {"sessionId": child_session_id},
                },
            }}),
        ))
        .await;
    }
}

const CONTROL: CompactionPart = CompactionPart::Control;
const CONTINUATION: CompactionPart = CompactionPart::Continuation;

#[tokio::test(start_paused = true)]
async fn captures_only_the_final_http_assistant_multipart_response_independently_of_streamed_parts()
{
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-final", "Synthetic task.", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-prompt", "user-prompt", &part, "session-1", "Synthetic task.")
                .await;
            fixture
                .push_assistant(2, "commentary", "user-prompt", "session-1", "Progress only.")
                .await;
            let info = json!({"id": "final-message", "role": "assistant", "parentID": "user-prompt",
                "finish": "stop", "time": {"completed": 1}});
            fixture.stream.resolve_prompt(
                &info,
                vec![
                    json!({"id": "final-a", "messageID": "final-message", "type": "text", "text": "Final A."}),
                    json!({"id": "thinking", "messageID": "final-message", "type": "reasoning",
                        "text": "Private reasoning."}),
                    json!({"id": "final-b", "messageID": "final-message", "type": "text", "text": "Final B.\r"}),
                ],
            );
            fixture.settle().await;
            assert_eq!(
                events.terminal(),
                Some(Terminal::Finished {
                    run: "run-final".to_owned(),
                    final_response: Some(AgentFinalResponse::Text {
                        text: "Final A.\n\nFinal B.\r".to_owned(),
                    }),
                })
            );
            assert!(events.json().contains("Progress only."));
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn preserves_an_established_operation_when_a_replacement_start_fails() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let established = Operation::default();
            let replacement = Operation::default();
            fixture
                .start(
                    &established,
                    "run-a",
                    "first",
                    "chat-1",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            fixture.client().answer(
                OpenCodeRequest::SessionCreate,
                Answer::Reject("replacement start failed".to_owned()),
            );

            let failure = fixture
                .start(
                    &replacement,
                    "run-b",
                    "replacement",
                    "chat-1",
                    PermissionMode::Default,
                )
                .await
                .unwrap_err();
            assert_eq!(failure.to_string(), "replacement start failed");

            let part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-01", "user-a", &part, "session-1", "first")
                .await;
            fixture
                .push_assistant(2, "assistant-a", "user-a", "session-1", "established reply")
                .await;
            fixture
                .push_terminal("event-04", "assistant-a", "user-a", "session-1")
                .await;
            fixture.settle().await;

            assert!(established.json().contains("established reply"));
            assert_eq!(replacement.len(), 0);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn logs_and_drops_output_without_an_operation_identity() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();

            fixture
                .push(event(
                    "message.part.updated",
                    "event-orphan",
                    json!({"sessionID": "session-1", "part": {
                        "id": "part-orphan", "messageID": "message-orphan", "type": "text",
                        "text": "synthetic assistant text that must stay out of diagnostics",
                    }}),
                ))
                .await;
            wait_for(|| fixture.diagnostics.any_level(UNROUTED)).await;

            assert_eq!(events.len(), 0);
            assert_eq!(
                fixture.diagnostics.warnings(),
                [(
                    UNROUTED.to_owned(),
                    json!({
                        "eventId": "event-orphan",
                        "eventType": "message.part.updated",
                        "sessionId": "session-1",
                        "partId": "part-orphan",
                        "messageId": "message-orphan",
                        "parentId": null,
                        "infoId": null,
                        "toolMessageId": null,
                    })
                )]
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn quietly_drops_fork_replay_from_unknown_sessions_but_warns_for_managed_sessions() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();

            fixture
                .push(event(
                    "message.updated",
                    "event-fork-message",
                    json!({"sessionID": "forked-session",
                        "info": {"id": "message-forked", "role": "user"}}),
                ))
                .await;
            fixture
                .push(event(
                    "message.part.updated",
                    "event-fork-part",
                    json!({"sessionID": "forked-session", "part": {
                        "id": "part-forked", "messageID": "message-forked", "type": "text",
                        "text": "copied",
                    }}),
                ))
                .await;
            wait_for(|| fixture.diagnostics.debug_count(UNROUTED) == 2).await;
            assert!(fixture.diagnostics.warnings().is_empty());

            fixture
                .push(event(
                    "message.part.updated",
                    "event-managed-orphan",
                    json!({"sessionID": "session-1", "part": {
                        "id": "part-orphan", "messageID": "message-orphan", "type": "text",
                        "text": "orphan",
                    }}),
                ))
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 1).await;
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(warnings[0].0, UNROUTED);
            assert_matches(
                &warnings[0].1,
                &json!({"eventId": "event-managed-orphan", "sessionId": "session-1"}),
            );
            assert_eq!(events.len(), 0);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn logs_and_drops_a_permission_without_an_operation_identity() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();

            fixture
                .push(event(
                    "permission.asked",
                    "unowned-permission-event",
                    json!({
                        "sessionID": "session-1",
                        "requestID": "sensitive-native-request-id",
                        "permission": "bash",
                        "metadata": {"command": "sensitive-command-must-not-be-logged"},
                        "tool": {"messageID": "unowned-provider-message"},
                    }),
                ))
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 1).await;

            assert_eq!(events.len(), 0);
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(warnings[0].0, UNROUTED);
            assert_eq!(
                warnings[0].1,
                json!({
                    "eventId": "unowned-permission-event",
                    "eventType": "permission.asked",
                    "sessionId": "session-1",
                    "partId": null,
                    "messageId": null,
                    "parentId": null,
                    "infoId": null,
                    "toolMessageId": "unowned-provider-message",
                }),
            );
            let logged = fixture.diagnostics.json("warn");
            assert!(!logged.contains("sensitive-native-request-id"));
            assert!(!logged.contains("sensitive-command-must-not-be-logged"));
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn logs_and_drops_a_question_without_an_operation_identity() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();

            fixture
                .push(event(
                    "question.asked",
                    "unowned-question-event",
                    json!({
                        "id": "sensitive-native-question-id",
                        "sessionID": "session-1",
                        "questions": [{
                            "header": "Private",
                            "question": "sensitive-question-must-not-be-logged",
                            "options": [],
                        }],
                        "tool": {
                            "callID": "sensitive-tool-call-id",
                            "messageID": "unowned-provider-message",
                        },
                    }),
                ))
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 1).await;

            assert_eq!(events.len(), 0);
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(warnings[0].0, UNROUTED);
            assert_eq!(
                warnings[0].1,
                json!({
                    "eventId": "unowned-question-event",
                    "eventType": "question.asked",
                    "sessionId": "session-1",
                    "partId": null,
                    "messageId": null,
                    "parentId": null,
                    "infoId": null,
                    "toolMessageId": "unowned-provider-message",
                }),
            );
            let logged = fixture.diagnostics.json("warn");
            assert!(!logged.contains("sensitive-native-question-id"));
            assert!(!logged.contains("sensitive-tool-call-id"));
            assert!(!logged.contains("sensitive-question-must-not-be-logged"));
            fixture.runtime.shutdown().await;
        })
        .await;
}

async fn questioning(
    fixture: &mut Fixture,
    events: &Operation,
    mode: PermissionMode,
    announcement: &str,
) {
    fixture
        .start(events, "run-a", "first", "chat-1", mode)
        .await
        .unwrap();
    let part = fixture.part_id(0).to_owned();
    fixture
        .push_prompt("event-01", "user-a", &part, "session-1", "first")
        .await;
    fixture
        .push_assistant(2, "assistant-a", "user-a", "session-1", announcement)
        .await;
}

async fn finish(fixture: &mut Fixture, events: &Operation) {
    fixture
        .push_terminal("event-terminal", "assistant-a", "user-a", "session-1")
        .await;
    fixture.settle().await;
    wait_for(|| events.ended()).await;
}

#[tokio::test(start_paused = true)]
async fn routes_an_open_code_question_and_retains_its_capability_after_invalid_input() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(&mut fixture, &events, PermissionMode::BypassPermissions, "Preparing a question.").await;
            fixture
                .push(event(
                    "question.asked",
                    "event-question-asked",
                    json!({
                        "id": "provider-question-request",
                        "sessionID": "session-1",
                        "questions": [
                            {
                                "header": "Mode",
                                "question": "Which mode?",
                                "options": [
                                    {"label": "Fast", "description": "Complete quickly."},
                                    {"label": "Careful", "description": "Check boundaries."},
                                ],
                            },
                            {
                                "header": "Checks",
                                "question": "Which checks?",
                                "multiple": true,
                                "options": [
                                    {"label": "Unit", "description": "Run unit tests."},
                                    {"label": "Integration", "description": "Run integration tests."},
                                ],
                            },
                            {
                                "header": "Optional",
                                "question": "Additional check?",
                                "options": [{"label": "Lint", "description": "Lint the code."}],
                            },
                        ],
                        "tool": {"callID": "call-question", "messageID": "assistant-a"},
                    }),
                ))
                .await;
            wait_for(|| !events.permissions().is_empty()).await;

            let request = events.permissions().remove(0);
            assert!(is_uuid_v4(request.occurrence_id()));
            assert_ne!(request.occurrence_id(), "provider-question-request");
            assert_matches(
                &request.requested_tool(),
                &json!({
                    "type": "ask-user-question-tool-use",
                    "toolId": "call-question",
                    "questions": [
                        {
                            "id": "question-1",
                            "prompt": "Which mode?",
                            "allowMultiple": false,
                            "options": [
                                {
                                    "id": "question-1-option-1",
                                    "label": "Fast",
                                    "description": "Complete quickly.",
                                },
                                {
                                    "id": "question-1-option-2",
                                    "label": "Careful",
                                    "description": "Check boundaries.",
                                },
                            ],
                        },
                        {
                            "id": "question-2",
                            "prompt": "Which checks?",
                            "allowMultiple": true,
                        },
                        {"id":"question-3","prompt":"Additional check?"},
                    ],
                }),
            );

            let decision = question(json!({
                "type": "ask-user-question-response",
                "outcome": "answered",
                "answers": [
                    {"questionId": "question-1", "selectedOptionIds": ["question-1-option-2"]},
                    {"questionId": "question-2",
                        "selectedOptionIds": ["question-2-option-1", "question-2-option-2"]},
                ],
            }));
            assert_eq!(
                request
                    .decision
                    .respond(question(json!({
                        "type": "ask-user-question-response",
                        "outcome": "answered",
                        "answers": [{
                            "questionId": "question-1",
                            "selectedOptionIds": ["invalid"]
                        }]
                    })))
                    .await
                    .unwrap_err()
                    .to_string(),
                "OpenCode question decision contains an unknown option ID"
            );
            request.decision.respond(decision).await.unwrap();
            let client = fixture.client();
            assert_eq!(called(&[client], OpenCodeRequest::QuestionReply), 1);
            assert_eq!(parameters(client, OpenCodeRequest::QuestionReply, 0)["answer"],json!({"q0":"Careful","q1":["Unit","Integration"]}));
            assert_matches(
                &Value::Object(parameters(client, OpenCodeRequest::QuestionReply, 0)),
                &json!({
                    "requestID": "provider-question-request",
                    "sessionID":"session-1","answer":{"q0":"Careful","q1":["Unit","Integration"]},
                }),
            );
            assert_eq!(called(&[client], OpenCodeRequest::QuestionReject), 0);

            finish(&mut fixture, &events).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_an_open_code_question_when_the_generic_question_response_is_skipped() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(
                &mut fixture,
                &events,
                PermissionMode::Default,
                "Preparing a question.",
            )
            .await;
            fixture
                .push(event(
                    "question.asked",
                    "event-question-asked",
                    json!({
                        "id": "provider-question-request",
                        "sessionID": "session-1",
                        "questions": [{
                            "header": "Continue",
                            "question": "Continue?",
                            "options": [{"label": "Yes", "description": "Continue."}],
                        }],
                        "tool": {"callID": "call-question", "messageID": "assistant-a"},
                    }),
                ))
                .await;
            wait_for(|| !events.permissions().is_empty()).await;

            let request = events.permissions().remove(0);
            request
                .decision
                .respond(PermissionDecisionPayload {
                    allow: false,
                    always_allow: None,
                    response: Some(PermissionDecisionResponse::Provider(Opaque::from_value(
                        json!({
                            "type": "ask-user-question-response",
                            "outcome": "skipped",
                            "reason": "User skipped question",
                        }),
                    ))),
                })
                .await
                .unwrap();
            let client = fixture.client();
            assert_eq!(called(&[client], OpenCodeRequest::QuestionReject), 1);
            assert_matches(
                &Value::Object(parameters(client, OpenCodeRequest::QuestionReject, 0)),
                &json!({"requestID": "provider-question-request"}),
            );
            assert_eq!(called(&[client], OpenCodeRequest::QuestionReply), 0);

            finish(&mut fixture, &events).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_an_owned_question_that_has_no_renderable_prompts() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(
                &mut fixture,
                &events,
                PermissionMode::BypassPermissions,
                "Preparing a question.",
            )
            .await;
            fixture
                .push(event(
                    "question.asked",
                    "event-question-empty",
                    json!({
                        "id": "provider-question-empty",
                        "sessionID": "session-1",
                        "questions": [],
                        "tool": {"callID": "call-question-empty", "messageID": "assistant-a"},
                    }),
                ))
                .await;
            wait_for(|| called(&[fixture.client()], OpenCodeRequest::QuestionReject) == 1).await;
            assert_matches(
                &Value::Object(parameters(
                    fixture.client(),
                    OpenCodeRequest::QuestionReject,
                    0,
                )),
                &json!({"requestID": "provider-question-empty"}),
            );
            assert!(events.permissions().is_empty());

            finish(&mut fixture, &events).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn treats_missing_and_conflicting_unrenderable_question_requests_as_settled() {
    LocalSet::new()
        .run_until(async {
            for failure in [
                missing_request(),
                OpenCodeSdkResult::failure(json!({"message":"already settled"}), 409),
            ] {
                let mut fixture = fixture(&["session-1"]).await;
                fixture
                    .client()
                    .answer(OpenCodeRequest::QuestionReject, Answer::Failure(failure));
                let events = Operation::default();
                questioning(
                    &mut fixture,
                    &events,
                    PermissionMode::BypassPermissions,
                    "Preparing a question.",
                )
                .await;
                fixture
                    .push(event(
                        "question.asked",
                        "event-question-missing",
                        json!({
                            "id": "provider-question-missing",
                            "sessionID": "session-1",
                            "questions": [],
                            "tool": {"callID": "call-question-missing", "messageID": "assistant-a"},
                        }),
                    ))
                    .await;
                wait_for(|| {
                    fixture.diagnostics.debug_count(
                        "Ignoring an OpenCode rejection for a missing question request",
                    ) > 0
                        || events.ended()
                })
                .await;
                assert!(!events.ended());

                finish(&mut fixture, &events).await;
                assert_finished(&events, "run-a");
                fixture.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn treats_a_missing_manual_bypass_permission_request_as_already_settled() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            fixture.client().answer(
                OpenCodeRequest::PermissionReply,
                Answer::Failure(missing_request()),
            );
            let events = Operation::default();
            questioning(
                &mut fixture,
                &events,
                PermissionMode::ManualBypass,
                "Preparing a permission request.",
            )
            .await;
            fixture
                .push(event(
                    "permission.asked",
                    "event-permission-missing",
                    json!({
                        "sessionID": "session-1",
                        "requestID": "provider-permission-missing",
                        "permission": "bash",
                        "tool": {"callID": "call-permission-missing", "messageID": "assistant-a"},
                    }),
                ))
                .await;
            wait_for(|| {
                fixture
                    .diagnostics
                    .debug_count("Ignoring an OpenCode reply for a missing permission request")
                    > 0
                    || events.ended()
            })
            .await;
            assert!(!events.ended());

            finish(&mut fixture, &events).await;
            assert_finished(&events, "run-a");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn routes_a_task_child_permission_through_its_exact_parent_operation_and_hides_child_output()
{
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(
                &mut fixture,
                &events,
                PermissionMode::Default,
                "Starting a child task.",
            )
            .await;
            fixture
                .push_task_child("session-child", "event-04", "assistant-a", "session-1")
                .await;
            fixture
                .push(event(
                    "message.updated",
                    "event-child-user",
                    json!({"sessionID": "session-child",
                        "info": {"id": "child-user", "role": "user"}}),
                ))
                .await;
            fixture
                .push_assistant(
                    6,
                    "child-assistant",
                    "child-user",
                    "session-child",
                    "CHILD_OUTPUT_MUST_STAY_HIDDEN",
                )
                .await;
            fixture
                .push(event(
                    "permission.asked",
                    "event-child-permission",
                    json!({
                        "id": "provider-child-permission",
                        "sessionID": "session-child",
                        "permission": "doom_loop",
                        "patterns": ["bash"],
                        "metadata": {"tool": "bash", "input": {"command": "true"}},
                        "tool": {"callID": "call-child-bash", "messageID": "child-assistant"},
                    }),
                ))
                .await;
            wait_for(|| !events.permissions().is_empty()).await;

            let requested = events.permissions().remove(0);
            assert_eq!(requested.run_id, "run-a");
            requested
                .decision
                .respond(PermissionDecisionPayload {
                    allow: true,
                    always_allow: Some(false),
                    response: None,
                })
                .await
                .unwrap();
            assert_matches(
                &Value::Object(parameters(
                    fixture.client(),
                    OpenCodeRequest::PermissionReply,
                    0,
                )),
                &json!({"requestID": "provider-child-permission", "reply": "once"}),
            );
            fixture
                .push(event(
                    "permission.asked",
                    "event-child-sibling",
                    json!({"id": "per_sibling", "sessionID": "session-child", "permission": "bash", "patterns": ["sibling"]}),
                ))
                .await;
            let sibling = events.permissions().pop().unwrap();
            assert_ne!(sibling.occurrence_id(), requested.occurrence_id());
            for (session, id) in [
                ("session-1", "unrelated-reply"),
                ("session-child", "child-reply"),
                ("session-child", "duplicate-reply"),
            ] {
                fixture
                    .push(event("permission.replied", id, json!({
                        "sessionID": session, "requestID": "per_sibling", "reply": "once",
                    })))
                    .await;
                let cancellations: Vec<_> = events.events.borrow().iter().filter_map(|event| {
                    let event = event_json(event);
                    (event["lifecycle"]["kind"] == "cancelled").then_some(event)
                }).collect();
                if session == "session-1" {
                    assert!(cancellations.is_empty());
                } else {
                    assert_eq!(cancellations, [json!({"type":"permission", "runId":"run-a", "lifecycle":{
                        "kind":"cancelled", "permissionOccurrenceId":sibling.occurrence_id(), "reason":"provider-replied-once",
                    }})]);
                }
            }
            let stale = sibling.decision.respond(PermissionDecisionPayload {
                allow: true, always_allow: None, response: None,
            }).await.unwrap_err();
            assert_eq!(stale.to_string(), "OpenCode permission occurrence is no longer pending");
            assert_eq!(called(&[fixture.client()], OpenCodeRequest::PermissionReply), 1);
            assert!(!events.json().contains("CHILD_OUTPUT_MUST_STAY_HIDDEN"));
            assert!(fixture.diagnostics.warnings().is_empty());

            finish(&mut fixture, &events).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn routes_a_task_child_question_through_its_exact_parent_operation() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(
                &mut fixture,
                &events,
                PermissionMode::BypassPermissions,
                "Starting a child task.",
            )
            .await;
            fixture
                .push_task_child("session-child", "event-04", "assistant-a", "session-1")
                .await;
            fixture
                .push(event(
                    "question.asked",
                    "event-child-question",
                    json!({
                        "id": "provider-child-question",
                        "sessionID": "session-child",
                        "questions": [{
                            "header": "Choice",
                            "question": "Choose one",
                            "options": [{"label": "Alpha", "description": "First choice"}],
                        }],
                        "tool": {"callID": "call-child-question", "messageID": "child-assistant"},
                    }),
                ))
                .await;
            wait_for(|| !events.permissions().is_empty()).await;

            let requested = events.permissions().remove(0);
            assert_eq!(
                requested.requested_tool()["type"],
                "ask-user-question-tool-use"
            );
            requested
                .decision
                .respond(question(json!({
                    "type": "ask-user-question-response",
                    "outcome": "answered",
                    "answers": [
                        {"questionId": "question-1", "selectedOptionIds": ["question-1-option-1"]},
                    ],
                })))
                .await
                .unwrap();
            assert_matches(
                &Value::Object(parameters(
                    fixture.client(),
                    OpenCodeRequest::QuestionReply,
                    0,
                )),
                &json!({"requestID": "provider-child-question", "sessionID":"session-child","answer":{"q0":"Alpha"}}),
            );

            finish(&mut fixture, &events).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_turn_steerable_once_opencode_records_its_prompt() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            assert_eq!(events.steerable.get(), 0);
            assert!(
                fixture
                    .runtime
                    .steering
                    .capture_target("session-1")
                    .is_none()
            );

            let part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-01", "user-a", &part, "session-1", "first")
                .await;
            wait_for(|| events.steerable.get() > 0).await;

            assert_eq!(events.steerable.get(), 1);
            assert!(
                fixture
                    .runtime
                    .steering
                    .capture_target("session-1")
                    .is_some()
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn publishes_late_named_rows_and_permissions_through_the_operation_that_produced_them() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let first = Operation::default();
            let second = Operation::default();
            fixture
                .start(&first, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let first_part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-01", "user-a", &first_part, "session-1", "first")
                .await;
            fixture
                .push_assistant(2, "assistant-a", "user-a", "session-1", "first reply")
                .await;
            fixture
                .push_terminal_without_completing("event-04", "assistant-a", "user-a", "session-1")
                .await;
            assert!(!first.ended());

            fixture
                .push_assistant(
                    5,
                    "assistant-a-late",
                    "user-a",
                    "session-1",
                    "late first reply",
                )
                .await;
            fixture
                .push(event(
                    "permission.asked",
                    "event-07",
                    json!({"sessionID": "session-1", "requestID": "permission-a",
                        "permission": "bash", "tool": {"messageID": "assistant-a-late"}}),
                ))
                .await;
            wait_for(|| !first.permissions().is_empty()).await;
            let permission = first.permissions().remove(0);
            permission.decision.respond(allow()).await.unwrap();
            let replies = called(&[fixture.client()], OpenCodeRequest::PermissionReply);
            assert_matches(
                &Value::Object(parameters(
                    fixture.client(),
                    OpenCodeRequest::PermissionReply,
                    replies - 1,
                )),
                &json!({"requestID": "permission-a", "reply": "once"}),
            );
            fixture.stream.resolve_prompt(
                &json!({"id": "assistant-a", "role": "assistant", "parentID": "user-a",
                    "finish": "stop", "time": {"completed": 1}}),
                Vec::new(),
            );
            fixture.settle().await;
            wait_for(|| first.ended()).await;
            let retired_event_count = first.len();
            fixture
                .push(event(
                    "message.part.updated",
                    "event-after-source-retirement",
                    json!({"sessionID": "session-1", "part": {
                        "id": "part-after-source-retirement", "messageID": "assistant-a",
                        "type": "text", "text": "too late for the retired source",
                    }}),
                ))
                .await;
            assert_eq!(first.len(), retired_event_count);

            let successor = fixture
                .resume(&second, "run-b", "second", "chat-1", "session-1")
                .await;
            let second_part = fixture.part_id(1).to_owned();
            fixture
                .push_prompt("event-08", "user-b", &second_part, "session-1", "second")
                .await;
            fixture
                .push_assistant(9, "assistant-b", "user-b", "session-1", "second reply")
                .await;
            fixture
                .push_terminal("event-11", "assistant-b", "user-b", "session-1")
                .await;
            fixture.settle().await;
            successor.await.unwrap().unwrap();

            assert_eq!(first.types(), ["rows", "rows", "permission", "run-ended"]);
            assert_eq!(first.contents(), ["first reply", "late first reply"]);
            assert_eq!(permission.run_id, "run-a");
            assert_matches(
                &permission.lifecycle(),
                &json!({"kind": "requested",
                    "requestedTool": {"type": "request-permissions-tool-use"}}),
            );
            assert_eq!(second.contents(), ["second reply"]);
            assert_finished(&second, "run-b");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn drops_old_session_scoped_terminal_events_after_a_successor_binds() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let first = Operation::default();
            let second = Operation::default();
            fixture
                .start(&first, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let first_part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-01", "user-a", &first_part, "session-1", "first")
                .await;
            fixture
                .push_assistant(2, "assistant-a", "user-a", "session-1", "first reply")
                .await;
            fixture
                .push_terminal("event-04", "assistant-a", "user-a", "session-1")
                .await;
            fixture.settle().await;
            wait_for(|| first.ended()).await;

            let successor = fixture
                .resume(&second, "run-b", "second", "chat-1", "session-1")
                .await;
            let second_part = fixture.part_id(1).to_owned();
            fixture
                .push_prompt("event-05", "user-b", &second_part, "session-1", "second")
                .await;
            let first_event_count = first.len();
            fixture
                .push(event(
                    "session.error",
                    "event-old-error",
                    json!({"sessionID": "session-1",
                        "error": {"name": "ProviderError", "data": {"message": "old failure"}}}),
                ))
                .await;
            fixture
                .push(event(
                    "session.status",
                    "event-old-idle",
                    json!({"sessionID": "session-1", "status": {"type": "idle"}}),
                ))
                .await;
            wait_for(|| fixture.diagnostics.warned(UNROUTED, "event-old-error")).await;

            assert_eq!(first.len(), first_event_count);
            assert_eq!(second.len(), 0);

            fixture
                .push_assistant(6, "assistant-b", "user-b", "session-1", "second reply")
                .await;
            fixture
                .push_terminal("event-08", "assistant-b", "user-b", "session-1")
                .await;
            fixture.settle().await;
            successor.await.unwrap().unwrap();
            assert_eq!(second.types(), ["rows", "run-ended"]);
            assert_finished(&second, "run-b");
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn retires_the_exact_permission_capability_after_an_ambiguous_forward() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            fixture.client().answer(
                OpenCodeRequest::PermissionReply,
                Answer::Reject("permission reply failed".to_owned()),
            );
            let events = Operation::default();
            questioning(&mut fixture, &events, PermissionMode::Default, "answer").await;
            fixture
                .push(event(
                    "permission.asked",
                    "event-04",
                    json!({"sessionID": "session-1", "requestID": "permission-a",
                        "permission": "bash", "tool": {"messageID": "assistant-a"}}),
                ))
                .await;
            wait_for(|| !events.permissions().is_empty()).await;
            let permission = events.permissions().remove(0);

            assert_eq!(
                permission
                    .decision
                    .respond(allow())
                    .await
                    .unwrap_err()
                    .to_string(),
                "permission reply failed"
            );
            let retired = permission.decision.respond(deny()).await.unwrap_err();
            assert_eq!(
                retired.downcast_ref::<AgentCallError>().unwrap().outcome,
                AgentDeliveryOutcome::Rejected
            );
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::PermissionReply),
                1
            );

            fixture
                .push_terminal("event-05", "assistant-a", "user-a", "session-1")
                .await;
            fixture.settle().await;
            wait_for(|| events.ended()).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_reused_provider_permission_ids_bound_to_separate_decision_capabilities() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            questioning(&mut fixture, &events, PermissionMode::Default, "answer").await;
            let reused = |event_id: &str| {
                event(
                    "permission.asked",
                    event_id,
                    json!({"sessionID": "session-1", "requestID": "permission-reused",
                        "permission": "bash", "tool": {"messageID": "assistant-a"}}),
                )
            };

            fixture.push(reused("event-04")).await;
            wait_for(|| events.permissions().len() == 1).await;
            let first = events.permissions().remove(0);

            fixture.push(reused("event-05")).await;
            wait_for(|| events.permissions().len() == 2).await;
            let second = events.permissions().remove(1);
            assert!(is_uuid_v4(first.occurrence_id()));
            assert!(is_uuid_v4(second.occurrence_id()));
            assert_ne!(first.occurrence_id(), "permission-reused");
            assert_ne!(second.occurrence_id(), first.occurrence_id());
            first.decision.respond(allow()).await.unwrap();
            assert!(
                first
                    .decision
                    .respond(deny())
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("no longer pending")
            );
            second.decision.respond(deny()).await.unwrap();
            let replies: Vec<(String, String)> = calls(&[fixture.client()])
                .into_iter()
                .filter(|(operation, _)| *operation == OpenCodeRequest::PermissionReply)
                .map(|(_, parameters)| {
                    (
                        parameters["requestID"].as_str().unwrap().to_owned(),
                        parameters["reply"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert_eq!(
                replies,
                [
                    ("permission-reused".to_owned(), "once".to_owned()),
                    ("permission-reused".to_owned(), "reject".to_owned()),
                ]
            );

            fixture
                .push_terminal("event-06", "assistant-a", "user-a", "session-1")
                .await;
            fixture.settle().await;
            wait_for(|| events.ended()).await;
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_cross_route_equal_provider_message_identities_from_different_sessions() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-a", "session-b"]).await;
            let first = Operation::default();
            let second = Operation::default();
            fixture
                .start(&first, "run-a", "first", "chat-a", PermissionMode::Default)
                .await
                .unwrap();
            fixture
                .start(
                    &second,
                    "run-b",
                    "second",
                    "chat-b",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            let (first_part, second_part) =
                (fixture.part_id(0).to_owned(), fixture.part_id(1).to_owned());
            fixture
                .push_prompt(
                    "event-a-1",
                    "shared-user",
                    &first_part,
                    "session-a",
                    "first",
                )
                .await;
            fixture
                .push_prompt(
                    "event-b-1",
                    "shared-user",
                    &second_part,
                    "session-b",
                    "second",
                )
                .await;
            fixture
                .push_assistant(2, "shared-assistant", "shared-user", "session-a", "from A")
                .await;
            fixture
                .push(event(
                    "message.updated",
                    "event-b-2",
                    json!({"sessionID": "session-b", "info": {
                        "id": "shared-assistant", "role": "assistant", "parentID": "shared-user"}}),
                ))
                .await;
            fixture
                .push(event(
                    "message.part.updated",
                    "event-b-3",
                    json!({"sessionID": "session-b", "part": {
                        "id": "part-shared-assistant", "messageID": "shared-assistant",
                        "type": "text", "text": "from B"}}),
                ))
                .await;
            wait_for(|| first.len() == 1 && second.len() == 1).await;

            assert_eq!(first.contents(), ["from A"]);
            assert_eq!(second.contents(), ["from B"]);
            fixture.runtime.shutdown().await;
        })
        .await;
}

async fn prompted(fixture: &mut Fixture, events: &Operation) {
    fixture
        .start(events, "run-a", "first", "chat-1", PermissionMode::Default)
        .await
        .unwrap();
    let part = fixture.part_id(0).to_owned();
    fixture
        .push_prompt("event-prompt", "user-prompt", &part, "session-1", "first")
        .await;
}

#[tokio::test(start_paused = true)]
async fn publishes_separate_automatic_boundaries_while_hiding_compaction_summary_chains() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            prompted(&mut fixture, &events).await;
            fixture
                .push_compaction_part(
                    "event-control",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-1",
                )
                .await;
            fixture
                .push_completed_compaction_summary(
                    "event-summary-message",
                    "assistant-summary",
                    "user-compaction",
                    "session-1",
                )
                .await;
            fixture
                .push(event(
                    "message.part.updated",
                    "event-summary-part",
                    json!({"sessionID": "session-1", "part": {
                        "id": "part-summary", "messageID": "assistant-summary",
                        "type": "text", "text": "provider-created summary"}}),
                ))
                .await;
            fixture
                .push(event(
                    "message.part.delta",
                    "event-summary-delta",
                    json!({"sessionID": "session-1", "messageID": "assistant-summary",
                        "partID": "part-summary", "delta": "provider-created summary delta"}),
                ))
                .await;
            fixture
                .push_completed_compaction_summary(
                    "event-summary-message-replayed",
                    "assistant-summary",
                    "user-compaction",
                    "session-1",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-control-second",
                    CONTROL,
                    Some("user-compaction-second"),
                    Some("part-compaction-second"),
                    "session-1",
                )
                .await;
            fixture
                .push_completed_compaction_summary(
                    "event-summary-message-second",
                    "assistant-summary-second",
                    "user-compaction-second",
                    "session-1",
                )
                .await;

            assert_eq!(events.types(), ["rows", "rows"]);
            for (row, summary) in events
                .rows()
                .iter()
                .zip(["assistant-summary", "assistant-summary-second"])
            {
                assert_matches(
                    &row["message"],
                    &json!({"type": "compaction", "trigger": "auto", "summary": ""}),
                );
                assert_eq!(row["providerMeta"], json!({"entryId": summary}));
            }
            assert!(!events.json().contains("provider-created summary"));
            assert!(fixture.diagnostics.warnings().is_empty());
            assert_eq!(
                fixture
                    .diagnostics
                    .debug_count("Adopted an OpenCode compaction part"),
                2
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_an_automatic_summary_failure_internal_when_the_prompt_fails() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            prompted(&mut fixture, &events).await;
            fixture
                .push_compaction_part(
                    "event-control",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-1",
                )
                .await;
            fixture
                .push_without_completing(event(
                    "message.updated",
                    "event-summary-failed",
                    json!({"sessionID": "session-1", "info": {
                        "id": "assistant-summary", "role": "assistant",
                        "parentID": "user-compaction", "summary": true,
                        "time": {"completed": 1},
                        "error": {"name": "ProviderError",
                            "data": {"message": "internal summary failure"}},
                    }}),
                ))
                .await;
            fixture
                .stream
                .fail_prompt("user-prompt", "visible prompt failure");
            fixture.settle().await;
            wait_for(|| events.ended()).await;

            assert_eq!(events.types(), ["run-ended"]);
            assert_eq!(
                events.terminal(),
                Some(Terminal::Failed {
                    run: "run-a".to_owned(),
                    error: Some(AgentRunFailureDetail {
                        code: "PROVIDER_FAILURE".to_owned(),
                        message: Some("visible prompt failure".to_owned()),
                    }),
                })
            );
            assert!(!events.json().contains("internal summary failure"));
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn routes_a_post_compaction_answer_and_hides_provider_created_user_bookkeeping() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            prompted(&mut fixture, &events).await;
            fixture
                .push(event(
                    "message.updated",
                    "event-continuation-user",
                    json!({"sessionID": "session-1",
                        "info": {"id": "user-continuation", "role": "user"}}),
                ))
                .await;
            fixture
                .push_compaction_part(
                    "event-continuation-part",
                    CONTINUATION,
                    Some("user-continuation"),
                    Some("part-continuation"),
                    "session-1",
                )
                .await;
            fixture
                .push_assistant(
                    10,
                    "assistant-answer",
                    "user-continuation",
                    "session-1",
                    "user-facing answer",
                )
                .await;
            fixture
                .push_terminal(
                    "event-12",
                    "assistant-answer",
                    "user-continuation",
                    "session-1",
                )
                .await;
            fixture.settle().await;
            wait_for(|| events.ended()).await;

            assert_eq!(events.contents(), ["user-facing answer"]);
            assert_finished(&events, "run-a");
            assert!(
                !events
                    .json()
                    .contains("Continue after automatic compaction.")
            );
            assert!(fixture.diagnostics.compaction_warning_codes().is_empty());
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].0, UNROUTED);
            assert_matches(
                &warnings[0].1,
                &json!({"eventId": "event-continuation-user"}),
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn drops_compaction_parts_without_a_session_or_an_observed_prompt_exactly_once() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            fixture
                .push_compaction_part(
                    "event-no-session",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-missing",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-before-prompt-control",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-1",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-before-prompt-continuation",
                    CONTINUATION,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-1",
                )
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 3).await;

            assert_eq!(
                fixture.diagnostics.compaction_warning_codes(),
                [
                    "COMPACTION_PART_NO_SESSION",
                    "COMPACTION_PART_BEFORE_PROMPT",
                    "COMPACTION_PART_BEFORE_PROMPT",
                ]
            );
            assert_eq!(events.len(), 0);
            assert!(
                !fixture
                    .diagnostics
                    .json("warn")
                    .contains("Continue after automatic compaction.")
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn drops_compaction_parts_for_completed_and_aborted_sessions_exactly_once() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-complete", "session-abort"]).await;
            let completed = Operation::default();
            fixture
                .start(
                    &completed,
                    "run-complete",
                    "complete",
                    "chat-complete",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            let complete_part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt(
                    "event-complete-prompt",
                    "user-complete",
                    &complete_part,
                    "session-complete",
                    "complete",
                )
                .await;
            fixture
                .push_terminal(
                    "event-complete-terminal",
                    "assistant-complete",
                    "user-complete",
                    "session-complete",
                )
                .await;
            fixture.settle().await;
            wait_for(|| completed.ended()).await;
            fixture
                .push_compaction_part(
                    "event-after-complete",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-complete",
                )
                .await;

            let aborted = Operation::default();
            fixture
                .start(
                    &aborted,
                    "run-abort",
                    "abort",
                    "chat-abort",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            let abort_part = fixture.part_id(1).to_owned();
            fixture
                .push_prompt(
                    "event-abort-prompt",
                    "user-abort",
                    &abort_part,
                    "session-abort",
                    "abort",
                )
                .await;
            assert!(fixture.runtime.is_running("session-abort"));
            assert!(fixture.runtime.abort("session-abort").await);
            fixture.stream.abort_prompt("session-abort").await;
            fixture
                .push_compaction_part(
                    "event-after-abort",
                    CONTINUATION,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-abort",
                )
                .await;
            wait_for(|| fixture.diagnostics.compaction_warning_codes().len() == 2).await;

            assert_eq!(
                fixture.diagnostics.compaction_warning_codes(),
                [
                    "COMPACTION_PART_SESSION_NOT_RUNNING",
                    "COMPACTION_PART_SESSION_NOT_RUNNING",
                ]
            );
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_adopt_into_another_session_after_the_owning_route_retires() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-old", "session-new"]).await;
            let old = Operation::default();
            let new = Operation::default();
            fixture
                .start(&old, "run-old", "old", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let old_part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt(
                    "event-old-prompt",
                    "user-old",
                    &old_part,
                    "session-old",
                    "old",
                )
                .await;
            fixture
                .start(&new, "run-new", "new", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let new_part = fixture.part_id(1).to_owned();
            fixture
                .push_prompt(
                    "event-new-prompt",
                    "user-new",
                    &new_part,
                    "session-new",
                    "new",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-retired-route",
                    CONTROL,
                    Some("user-compaction"),
                    Some("part-compaction"),
                    "session-old",
                )
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 1).await;

            assert_eq!(
                fixture.diagnostics.compaction_warning_codes(),
                ["COMPACTION_PART_ROUTE_RETIRED"]
            );
            assert_eq!(old.len(), 0);
            assert_eq!(new.len(), 0);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn drops_malformed_compaction_identities_once_without_transcript_content() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            prompted(&mut fixture, &events).await;
            fixture
                .push_compaction_part(
                    "event-missing-part-id",
                    CONTROL,
                    Some("user-compaction"),
                    None,
                    "session-1",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-missing-message-id",
                    CONTROL,
                    None,
                    Some("part-compaction"),
                    "session-1",
                )
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 2).await;

            assert_eq!(
                fixture.diagnostics.compaction_warning_codes(),
                [
                    "COMPACTION_PART_INVALID_IDENTIFIERS",
                    "COMPACTION_PART_INVALID_IDENTIFIERS",
                ]
            );
            assert_eq!(events.len(), 0);
            assert!(!fixture.diagnostics.json("warn").contains("first"));
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn logs_one_fixed_warning_when_compaction_identities_collide() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1", "session-1"]).await;
            let first = Operation::default();
            let second = Operation::default();
            fixture
                .start(&first, "run-a", "first", "chat-a", PermissionMode::Default)
                .await
                .unwrap();
            let first_part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt(
                    "event-first-prompt",
                    "user-first",
                    &first_part,
                    "session-1",
                    "first",
                )
                .await;
            fixture
                .start(
                    &second,
                    "run-b",
                    "second",
                    "chat-b",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            let second_part = fixture.part_id(1).to_owned();
            fixture
                .push_prompt(
                    "event-second-prompt",
                    "user-second",
                    &second_part,
                    "session-1",
                    "second",
                )
                .await;
            fixture
                .push_compaction_part(
                    "event-collision",
                    CONTROL,
                    Some("user-first"),
                    Some(&first_part),
                    "session-1",
                )
                .await;
            wait_for(|| fixture.diagnostics.warnings().len() == 1).await;

            assert_eq!(
                fixture.diagnostics.compaction_warning_codes(),
                ["COMPACTION_PART_IDENTITY_COLLISION"]
            );
            let warnings = fixture.diagnostics.warnings();
            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].0, DROPPING_COMPACTION_PART);
            assert!(
                !fixture
                    .diagnostics
                    .json("warn")
                    .contains("Ignoring an OpenCode operation identity collision")
            );
            assert_eq!(first.len(), 0);
            assert_eq!(second.len(), 0);
            fixture.runtime.shutdown().await;
        })
        .await;
}

fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => "debug",
        LogLevel::Info => "info",
        LogLevel::Warn => "warn",
        LogLevel::Error => "error",
    }
}

trait Diagnostics {
    fn of(&self, level: &str) -> Vec<(String, Value)>;
    fn warned(&self, message: &str, event_id: &str) -> bool;
    fn compaction_warning_codes(&self) -> Vec<String>;
    fn any_level(&self, message: &str) -> bool;
    fn debug_count(&self, message: &str) -> usize;
    fn json(&self, level: &str) -> String;
}

impl Diagnostics for RecordingLogger {
    fn of(&self, level: &str) -> Vec<(String, Value)> {
        self.calls()
            .into_iter()
            .filter(|(logged, _, _)| level_name(*logged) == level)
            .map(|(_, message, fields)| (message, fields))
            .collect()
    }

    fn warned(&self, message: &str, event_id: &str) -> bool {
        self.warnings()
            .iter()
            .any(|(logged, fields)| logged == message && fields["eventId"] == event_id)
    }

    fn compaction_warning_codes(&self) -> Vec<String> {
        self.warnings()
            .iter()
            .filter(|(message, _)| message == DROPPING_COMPACTION_PART)
            .map(|(_, fields)| fields["code"].as_str().unwrap().to_owned())
            .collect()
    }

    fn any_level(&self, message: &str) -> bool {
        self.has(|logged, _| logged == message)
    }

    fn debug_count(&self, message: &str) -> usize {
        self.of("debug")
            .iter()
            .filter(|(logged, _)| logged == message)
            .count()
    }

    fn json(&self, level: &str) -> String {
        serde_json::to_string(&self.of(level)).unwrap()
    }
}

async fn pending_question(fixture: &mut Fixture, events: &Operation, source: &str) -> Requested {
    questioning(fixture, events, PermissionMode::Default, "Question.").await;
    fixture
        .push_task_child("session-child", "evt-child", "assistant-a", "session-1")
        .await;
    fixture.push(event("question.asked", "evt-question", json!({
        "id":"form-1", "sessionID":source,
        "questions":[{"header":"Mode","question":"Continue?","options":[{"label":"Yes","description":"Continue"}]}],
        "tool":{"callID":"call","messageID":"assistant-a"}
    }))).await;
    wait_for(|| !events.permissions().is_empty()).await;
    events.permissions().remove(0)
}

fn question_cancellations(events: &Operation, request: &Requested) -> usize {
    events
        .events
        .borrow()
        .iter()
        .map(event_json)
        .filter(|event| {
            event["lifecycle"]["kind"] == "cancelled"
                && event["lifecycle"]["permissionOccurrenceId"] == request.occurrence_id()
        })
        .count()
}

#[tokio::test(start_paused = true)]
async fn external_form_settlement_only_retires_the_matching_question() {
    LocalSet::new()
        .run_until(async {
            for (source, kind) in [
                ("session-1", "form.replied"),
                ("session-child", "form.cancelled"),
            ] {
                let mut fixture = fixture(&["session-1"]).await;
                let events = Operation::default();
                let request = pending_question(&mut fixture, &events, source).await;
                fixture
                    .push(event(
                        kind,
                        "evt-other",
                        json!({"id":"form-1","sessionID":"session-other"}),
                    ))
                    .await;
                fixture
                    .push(event(
                        kind,
                        "evt-different",
                        json!({"id":"form-2","sessionID":source}),
                    ))
                    .await;
                assert_eq!(question_cancellations(&events, &request), 0);
                fixture
                    .push(event(
                        kind,
                        "evt-settled",
                        json!({"id":"form-1","sessionID":source}),
                    ))
                    .await;
                fixture
                    .push(event(
                        kind,
                        "evt-again",
                        json!({"id":"form-1","sessionID":source}),
                    ))
                    .await;
                assert_eq!(question_cancellations(&events, &request), 1);
                assert!(request.decision.respond(deny()).await.is_err());
                assert_eq!(
                    called(&[fixture.client()], OpenCodeRequest::QuestionReject),
                    0
                );
                finish(&mut fixture, &events).await;
                fixture.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn form_cancellation_racing_a_local_denial_only_publishes_if_another_client_won() {
    LocalSet::new()
        .run_until(async {
            for won in [true, false] {
                let mut fixture = fixture(&["session-1"]).await;
                let events = Operation::default();
                let request = pending_question(&mut fixture, &events, "session-1").await;
                let slot = Cell::new(None);
                let response = HeldReply::install(&slot);
                fixture.client().answer(
                    OpenCodeRequest::QuestionReject,
                    Answer::Held(slot.take().unwrap()),
                );
                let action = request.decision.clone();
                let denial = spawn_local(async move { action.respond(deny()).await });
                wait_for(|| called(&[fixture.client()], OpenCodeRequest::QuestionReject) == 1)
                    .await;
                let params = parameters(fixture.client(), OpenCodeRequest::QuestionReject, 0);
                assert_eq!(params["message"], "Question declined");
                fixture
                    .push(event(
                        "form.cancelled",
                        "evt-cancel",
                        json!({"id":"form-1","sessionID":"session-1"}),
                    ))
                    .await;
                assert_eq!(question_cancellations(&events, &request), 0);
                if won {
                    response.success(json!({})).await;
                } else {
                    response
                        .send(Ok(OpenCodeSdkResult::failure(
                            json!({"message":"already settled"}),
                            409,
                        )))
                        .await;
                }
                assert_eq!(denial.await.unwrap().is_ok(), won);
                assert_eq!(question_cancellations(&events, &request), usize::from(!won));
                finish(&mut fixture, &events).await;
                fixture.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_settled_form_without_an_event_rejects_the_occurrence_once() {
    LocalSet::new()
        .run_until(async {
            for status in [404, 409] {
                let mut fixture = fixture(&["session-1"]).await;
                let events = Operation::default();
                let request = pending_question(&mut fixture, &events, "session-1").await;
                fixture.client().answer(
                    OpenCodeRequest::QuestionReject,
                    Answer::Failure(OpenCodeSdkResult::failure(
                        json!({"message":"settled"}),
                        status,
                    )),
                );
                for _ in 0..2 {
                    let err = request.decision.respond(deny()).await.unwrap_err();
                    assert_eq!(
                        err.downcast_ref::<AgentCallError>().unwrap().outcome,
                        AgentDeliveryOutcome::Rejected
                    );
                }
                assert_eq!(question_cancellations(&events, &request), 1);
                assert_eq!(
                    called(&[fixture.client()], OpenCodeRequest::QuestionReject),
                    1
                );
                finish(&mut fixture, &events).await;
                fixture.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn ambiguous_form_delivery_retires_the_request_and_cancels_only_a_competing_settlement() {
    LocalSet::new()
        .run_until(async {
            for (operation, expected, opposing) in [
                (
                    OpenCodeRequest::QuestionReply,
                    "form.replied",
                    "form.cancelled",
                ),
                (
                    OpenCodeRequest::QuestionReject,
                    "form.cancelled",
                    "form.replied",
                ),
            ] {
                for (settlement, late) in [
                    (Some(expected), false),
                    (Some(expected), true),
                    (None, true),
                    (Some(opposing), false),
                ] {
                    let mut fixture = fixture(&["session-1"]).await;
                    let events = Operation::default();
                    let request = pending_question(&mut fixture, &events, "session-1").await;
                    let slot = Cell::new(None);
                    let response = HeldReply::install(&slot);
                    fixture
                        .client()
                        .answer(operation, Answer::Held(slot.take().unwrap()));
                    let action = request.decision.clone();
                    let payload = if operation == OpenCodeRequest::QuestionReply {
                        question(json!({
                            "type": "ask-user-question-response",
                            "outcome": "answered",
                            "answers": [{
                                "questionId": "question-1",
                                "selectedOptionIds": ["question-1-option-1"]
                            }]
                        }))
                    } else {
                        deny()
                    };
                    let result = spawn_local(async move { action.respond(payload).await });
                    wait_for(|| called(&[fixture.client()], operation) == 1).await;
                    let frame = |kind: &str| {
                        event(
                            kind,
                            "evt-settle",
                            json!({"id":"form-1","sessionID":"session-1"}),
                        )
                    };
                    if !late && let Some(kind) = settlement {
                        fixture.push(frame(kind)).await;
                    }
                    if late {
                        response.send(Err(error("Error", "dropped response"))).await;
                    } else {
                        response
                            .send(Ok(OpenCodeSdkResult::failure(
                                json!({"message":"server error"}),
                                500,
                            )))
                            .await;
                    }
                    assert!(result.await.unwrap().is_err());
                    if late && let Some(kind) = settlement {
                        fixture.push(frame(kind)).await;
                    }
                    let err = request.decision.respond(deny()).await.unwrap_err();
                    assert_eq!(
                        err.downcast_ref::<AgentCallError>().unwrap().outcome,
                        AgentDeliveryOutcome::Rejected
                    );
                    finish(&mut fixture, &events).await;
                    assert_eq!(
                        question_cancellations(&events, &request),
                        usize::from(settlement == Some(opposing))
                    );
                    assert_eq!(called(&[fixture.client()], operation), 1);
                    fixture.runtime.shutdown().await;
                }
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn declines_only_owned_unsupported_forms_without_showing_a_question() {
    LocalSet::new().run_until(unsupported_form_routing()).await;
}

async fn unsupported_form_routing() {
    let mut fixture = fixture(&["session-1"]).await;
    let events = Operation::default();
    questioning(&mut fixture, &events, PermissionMode::Default, "working").await;
    let feed = Rc::new(crate::session_feed::SessionFeed::default());
    let _submission = feed
        .register("session-1", "user-a", fixture.part_id(0), false, None)
        .unwrap();
    let project = |kind: &str, mut data: Value| {
        data["sessionID"] = json!("session-1");
        feed.project(json!({
            "id":format!("evt_{kind}"), "type":format!("session.{kind}"), "data":data
        }))
        .unwrap()
    };
    project("execution.started", json!({}));
    project("inbox.delivered", json!({"inboxID":"user-a"}));
    project("step.started", json!({"assistantMessageID":"assistant-a"}));
    let form = |id: &str, metadata: Value| {
        let field = json!({"key":"q0","type":"string","description":"private","options":[{"label":"a","value":"a"}]});
        let form = json!({"sessionID":"session-1","id":id,"metadata":metadata,"fields":[field]});
        feed.project(json!({"id":format!("evt_{id}"),"type":"form.created","data":{"form":form}}))
            .unwrap()
    };
    let search = json!({"kind":"websearch.provider"});
    assert!(form("unrelated", search.clone()).is_empty());
    project(
        "tool.input.started",
        json!({"id":"call","name":"websearch","assistantMessageID":"assistant-a"}),
    );
    project(
        "tool.called",
        json!({"id":"call","input":{"query":"topic"},"assistantMessageID":"assistant-a"}),
    );
    let secret = json!({"kind":"env-secret","tool":{"messageID":"assistant-a","id":"tool-secret"}});
    for (index, (id, metadata)) in [("secret", secret), ("search", search)]
        .into_iter()
        .enumerate()
    {
        let projected = form(id, metadata);
        assert_eq!(projected.len(), 1);
        let request = projected.into_iter().next().unwrap();
        assert!(!request.to_string().contains("private"));
        fixture.push(request).await;
        wait_for(|| called(&[fixture.client()], OpenCodeRequest::QuestionReject) == index + 1)
            .await;
        assert_eq!(
            parameters(fixture.client(), OpenCodeRequest::QuestionReject, index)["requestID"],
            id
        );
    }
    assert!(events.permissions().is_empty());
    assert_eq!(
        called(&[fixture.client()], OpenCodeRequest::QuestionReply),
        0
    );
    finish(&mut fixture, &events).await;
    fixture.runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn automatic_compaction_before_the_first_step_cannot_mask_execution_failure() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            let feed = Rc::new(crate::session_feed::SessionFeed::default());
            let submission = feed
                .register("session-1", "msg_input", fixture.part_id(0), false, None)
                .unwrap();
            for (index, (kind, mut data)) in [
                ("execution.started", json!({})),
                ("inbox.delivered", json!({"inboxID":"msg_input"})),
                ("compaction.started", json!({"reason":"auto"})),
                ("compaction.ended", json!({"reason":"auto"})),
                ("execution.failed", json!({"error":{"message":"context failed"}})),
            ].into_iter().enumerate() {
                data["sessionID"] = json!("session-1");
                let frame = json!({"id":format!("evt_{index}"),"type":format!("session.{kind}"),"created":1234,"data":data});
                for event in feed.project(frame).unwrap() {
                    fixture.push_without_completing(event).await;
                }
            }
            let result = submission.wait(&garcon_interface::abort_signal::AbortSignal::new()).await.unwrap();
            fixture.stream.resolve_prompt(&result["data"]["info"], Vec::new());
            fixture.settle().await;
            wait_for(|| events.ended()).await;
            assert_eq!(events.terminal(), Some(Terminal::Failed {
                run: "run-a".to_owned(),
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".to_owned(),
                    message: Some("context failed".to_owned()),
                }),
            }));
            let rows = events.rows();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["message"]["type"], "compaction");
            assert_eq!(rows[0]["providerMeta"]["entryId"], "msg_2");
            assert_eq!(rows[1]["message"]["content"], "context failed");
            assert_eq!(rows[1]["providerMeta"]["entryId"], "msg_input");
            fixture.runtime.shutdown().await;
        })
        .await;
}
