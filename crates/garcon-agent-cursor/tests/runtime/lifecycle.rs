use super::*;
use garcon_agents_common::{
    acp::{
        testing::{Deferred, FakeAcpControl, FakeAcpProcess},
        transport::{AcpTransport, AcpTransportOptions},
    },
    execution::runtime_events::runtime_event_type,
};
use garcon_interface::{
    host::AgentLogger,
    producer::{AgentFinalResponse, AgentTerminalPermission},
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use std::cell::RefCell;

struct Cursor {
    peer: Peer,
    runtime: AcpAgentRuntime,
    spawned: UnboundedReceiver<FakeAcpControl>,
}

impl Cursor {
    fn new(logger: Option<Rc<dyn AgentLogger>>) -> Self {
        let peer = Peer::new();
        let (spawned, received) = unbounded_channel();
        let runtime = AcpAgentRuntime::new(
            create_cursor_acp_policy(CursorConfig::new(peer.environment(None)), logger.clone()),
            AcpAgentRuntimeOptions {
                converter: Rc::new(CursorAcpEventConverter::default()),
                create_transport: Some(Rc::new(move || {
                    let spawned = spawned.clone();
                    AcpTransport::new(AcpTransportOptions {
                        spawn: Some(Rc::new(move |_| {
                            let (process, control) = FakeAcpProcess::create();
                            spawned.send(control).unwrap();
                            Ok(process)
                        })),
                        request_timeout_ms: None,
                    })
                })),
                logger,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: Some(Rc::new(garcon_js::ManualClock::new(0))),
                new_permission_id: None,
            },
        );
        Self {
            peer,
            runtime,
            spawned: received,
        }
    }

    fn start(
        &self,
        request: AcpExecutionRequest,
    ) -> tokio::task::JoinHandle<
        ExecutorResult<garcon_agents_common::acp::runtime_types::AcpStartedSession>,
    > {
        let runtime = self.runtime.clone();
        tokio::task::spawn_local(async move { runtime.start_session(start(request)).await })
    }

    fn resume(&self, request: AcpExecutionRequest) -> tokio::task::JoinHandle<ExecutorResult<()>> {
        let runtime = self.runtime.clone();
        tokio::task::spawn_local(async move { runtime.run_turn(resume(request)).await })
    }

    async fn connect(&mut self, method: &str, session: &str, mode: &str) -> Process {
        let mut process = self.next_process().await;
        let initialize = process.method("initialize").await;
        process.reply(
            &initialize,
            json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true},"authMethods":[]}),
        );
        let opening = process.method(method).await;
        process.reply(
            &opening,
            json!({"sessionId":session,"configOptions":options(mode)}),
        );
        process
    }

    async fn next_process(&mut self) -> Process {
        Process {
            control: self.spawned.recv().await.unwrap(),
            read: 0,
        }
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        drop(self.runtime.shutdown());
    }
}

struct Process {
    control: FakeAcpControl,
    read: usize,
}

fn options(mode: &str) -> Value {
    json!([
        {"id":"mode","currentValue":mode,"options":[{"value":"agent"},{"value":"ask"}]},
            {"id":"model","currentValue":"default","options":[{"value":"default"},{"value":"gpt-5.5"}]},
            {"id":"context","currentValue":"272k","options":[{"value":"272k"},{"value":"1m"}]},
            {"id":"reasoning","currentValue":"medium","options":[{"value":"medium"},{"value":"extra-high"}]},
            {"id":"fast","currentValue":"false","options":[{"value":"false"}]}
    ])
}

impl Process {
    async fn frame(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        loop {
            for frame in self.control.written().into_iter().skip(self.read) {
                self.read += 1;
                let frame = garcon_js::json::parse(&frame).unwrap();
                if predicate(&frame) {
                    return frame;
                }
            }
            sleep(Duration::from_millis(1)).await;
        }
    }

    async fn method(&mut self, name: &str) -> Value {
        self.frame(|frame| frame["method"] == name).await
    }

    async fn prompt(&mut self) -> Value {
        let mut config = options("agent");
        loop {
            let frame = self
                .frame(|frame| {
                    matches!(
                        frame["method"].as_str(),
                        Some("session/set_config_option" | "session/prompt")
                    )
                })
                .await;
            if frame["method"] == "session/prompt" {
                return frame;
            }
            let option = config
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|option| option["id"] == frame["params"]["configId"])
                .unwrap();
            option["currentValue"] = frame["params"]["value"].clone();
            self.reply(&frame, json!({"configOptions":config}));
        }
    }

    fn reply(&self, request: &Value, result: Value) {
        self.control
            .write_stdout_line(&json!({"jsonrpc":"2.0","id":request["id"],"result":result}));
    }

    fn update(&self, session: &str, text: &str) {
        self.control.write_stdout_line(&json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}
        }}));
    }

    fn finish(&self, prompt: &Value) {
        self.reply(prompt, json!({"stopReason":"end_turn"}));
    }

    fn request(&self, id: &str, method: &str, params: Value) {
        self.control
            .write_stdout_line(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    }

    fn standard_permission(&self, id: &str) {
        self.request(id, "session/request_permission", json!({
            "sessionId":"cursor-session", "toolCall": {
                "toolCallId":"tool-1", "toolName":"Bash", "rawInput":{"command":"echo synthetic"}
            }, "options":[{"optionId":"allow-once"},{"optionId":"reject-once"}]
        }));
    }

    async fn result(&mut self, id: &str) -> Value {
        self.frame(|frame| frame["id"] == id && frame.get("result").is_some())
            .await["result"]
            .clone()
    }
}

async fn permission(
    events: &mut UnboundedReceiver<AgentRuntimeEvent>,
) -> (
    String,
    String,
    Value,
    Rc<dyn garcon_agents_common::execution::runtime_events::RuntimePermissionResponse>,
) {
    let AgentRuntimeEvent::Permission {
        run_id,
        lifecycle:
            AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested {
                permission_occurrence_id,
                requested_tool,
                ..
            }),
        decision: Some(decision),
    } = events.recv().await.unwrap()
    else {
        panic!("expected a pending permission");
    };
    assert_eq!(
        decision.permission_occurrence_id(),
        permission_occurrence_id
    );
    (
        run_id,
        permission_occurrence_id,
        serde_json::to_value(requested_tool).unwrap(),
        decision,
    )
}

fn answer(allow: bool, response: Option<Value>) -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow,
        always_allow: None,
        response: response.map(|value| PermissionDecisionResponse::Provider(value.into())),
    }
}

async fn pending_turn(
    cursor: &mut Cursor,
) -> (Process, Value, UnboundedReceiver<AgentRuntimeEvent>) {
    let (send, events) = unbounded_channel();
    let start = cursor.start(cursor.peer.request(&send, "Synthetic prompt", "run-1"));
    let mut process = cursor
        .connect("session/new", "cursor-session", "agent")
        .await;
    let prompt = process.prompt().await;
    let started = start.await.unwrap().unwrap();
    assert_eq!(started.agent_session_id, "cursor-session");
    assert_eq!(
        started.native_path.as_deref(),
        Some("!cursor-acp:cursor-session")
    );
    (process, prompt, events)
}

#[tokio::test]
async fn advertises_cursor_parameterized_model_support_during_acp_initialization() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (process, prompt, mut events) = pending_turn(&mut cursor).await;
        let initialize = garcon_js::json::parse(&process.control.written()[0]).unwrap();
        assert_eq!(initialize["method"], "initialize");
        assert_eq!(
            initialize["params"]["clientCapabilities"],
            json!({"_meta":{"parameterizedModelPicker":true}})
        );
        process.finish(&prompt);
        wait_for_end(&mut events).await;
    })
    .await;
}

#[tokio::test]
async fn kills_the_cursor_acp_process_at_once_when_stop_lands_during_configuration() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (send, _events) = unbounded_channel();
        let starting = cursor.start(cursor.peer.request(&send, "never sent", "run"));
        let mut process = cursor
            .connect("session/new", "cursor-session", "agent")
            .await;
        process.method("session/set_config_option").await;
        assert!(cursor.runtime.abort("cursor-session"));
        assert_eq!(process.control.kills().len(), 1);
        assert!(!cursor.runtime.is_running("cursor-session"));
        assert!(starting.await.unwrap().is_err());
        assert!(
            process
                .control
                .written()
                .iter()
                .all(|frame| !frame.contains("session/prompt"))
        );
    })
    .await;
}

#[tokio::test]
async fn closes_a_cold_reconnect_cancelled_by_chat_deletion_before_registration() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (send, mut events) = unbounded_channel();
        let signal = CancellationToken::new();
        let mut request = cursor.peer.request(&send, "Never sent.", "deleted");
        request.execution_admission =
            Some(Rc::new(CancelledAdmission(signal.clone(), "chat deleted")));
        let turn = cursor.resume(request);
        let mut process = cursor.next_process().await;
        let initialize = process.method("initialize").await;
        signal.cancel();
        cursor
            .runtime
            .release_session("chat-1", Some("cursor-session"));
        process.reply(&initialize, json!({"protocolVersion":1,"authMethods":[]}));
        assert_eq!(turn.await.unwrap().unwrap_err().to_string(), "chat deleted");
        assert_eq!(process.control.kills().len(), 1);
        let writes = process.control.written();
        assert!(
            writes
                .iter()
                .all(|frame| !frame.contains("session/load") && !frame.contains("session/prompt"))
        );
        assert!(!cursor.runtime.is_running("cursor-session"));
        assert!(events.try_recv().is_err());
    })
    .await;
}

#[tokio::test]
async fn returns_typed_project_path_refusals_and_permits_retry_after_the_active_turn() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (process, prompt, mut events) = pending_turn(&mut cursor).await;
        let request = |chat_id: &str| AcpProjectPathUpdateRequest {
            chat_id: chat_id.into(),
            agent_session_id: Some("cursor-session".into()),
            previous_project_path: cursor.peer.work(),
            next_project_path: "/next".into(),
            native_path: None,
        };
        for (chat_id, detail) in [
            ("other-chat", "Chat ID mismatch"),
            ("chat-1", "Session cursor-session is already running"),
        ] {
            let error = cursor
                .runtime
                .prepare_project_path_update(request(chat_id))
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentIntegrationError>().unwrap().code,
                Code::SESSION_BUSY
            );
            assert_eq!(error.to_string(), detail);
        }
        assert!(process.control.kills().is_empty());
        process.finish(&prompt);
        wait_for_end(&mut events).await;
        cursor
            .runtime
            .prepare_project_path_update(request("chat-1"))
            .await
            .unwrap();
        assert_eq!(process.control.kills().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn kills_the_cursor_acp_process_and_marks_the_session_idle_immediately_on_abort() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (process, _prompt, _events) = pending_turn(&mut cursor).await;
        assert!(cursor.runtime.is_running("cursor-session"));
        assert!(cursor.runtime.abort("cursor-session"));
        assert!(!cursor.runtime.is_running("cursor-session"));
        assert_eq!(process.control.kills().len(), 1);
        assert!(
            process
                .control
                .written()
                .iter()
                .all(|frame| !frame.contains("session/cancel"))
        );
    })
    .await;
}

#[tokio::test]
async fn reconnects_after_abort_and_sends_the_next_prompt_to_cursor() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (first, _, _events) = pending_turn(&mut cursor).await;
        assert!(cursor.runtime.abort("cursor-session"));
        assert_eq!(first.control.kills().len(), 1);
        let (send, mut events) = unbounded_channel();
        let mut request = cursor.peer.request(&send, "second message", "run-2");
        request.model = "gpt-5.5-extra-high".into();
        let resumed = cursor.resume(request);
        let mut restarted = cursor
            .connect("session/load", "cursor-session", "agent")
            .await;
        let prompt = restarted.prompt().await;
        assert_eq!(
            prompt["params"]["prompt"],
            json!([{"type":"text","text":"second message"}])
        );
        let frames: Vec<_> = restarted
            .control
            .written()
            .iter()
            .map(|frame| garcon_js::json::parse(frame).unwrap())
            .collect();
        let methods: Vec<_> = frames
            .iter()
            .map(|frame| frame["method"].as_str().unwrap())
            .collect();
        let load = methods
            .iter()
            .position(|method| *method == "session/load")
            .unwrap();
        let configuration = methods
            .iter()
            .position(|method| *method == "session/set_config_option")
            .unwrap();
        let sent = methods
            .iter()
            .position(|method| *method == "session/prompt")
            .unwrap();
        assert_eq!(frames[load]["params"]["sessionId"], "cursor-session");
        assert!(load < configuration && configuration < sent);
        restarted.finish(&prompt);
        resumed.await.unwrap().unwrap();
        wait_for_end(&mut events).await;
    })
    .await;
}

#[tokio::test]
async fn emits_standard_acp_permission_requests_and_responds_with_selected_option_outcomes() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (mut process, prompt, mut events) = pending_turn(&mut cursor).await;
        process.standard_permission("permission");
        let (run_id, _, tool, permission) = permission(&mut events).await;
        assert_eq!(run_id, "run-1");
        assert_eq!(tool["type"], "bash-tool-use");
        assert_eq!(tool["command"], "echo synthetic");
        permission.respond(answer(true, None)).await.unwrap();
        assert_eq!(
            process.result("permission").await,
            json!({"outcome":{"outcome":"selected","optionId":"allow-once"}})
        );
        process.finish(&prompt);
        wait_for_end(&mut events).await;
    })
    .await;
}

#[tokio::test]
async fn keeps_reused_acp_request_ids_bound_to_separate_permission_capabilities() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (mut process, prompt, mut events) = pending_turn(&mut cursor).await;
        let id = "permission-reused";
        process.standard_permission(id);
        let (_, first_id, _, first) = permission(&mut events).await;
        process.standard_permission(id);
        let (_, second_id, _, second) = permission(&mut events).await;
        assert_eq!(
            uuid::Uuid::parse_str(&first_id).unwrap().get_version_num(),
            4
        );
        assert_eq!(
            uuid::Uuid::parse_str(&second_id).unwrap().get_version_num(),
            4
        );
        assert_ne!(first_id, second_id);
        first.respond(answer(true, None)).await.unwrap();
        assert!(
            first
                .respond(answer(false, None))
                .await
                .unwrap_err()
                .to_string()
                .contains("no longer pending")
        );
        second.respond(answer(false, None)).await.unwrap();
        for selected in ["allow-once", "reject-once"] {
            assert_eq!(
                process.result(id).await,
                json!({"outcome":{"outcome":"selected","optionId":selected}})
            );
        }
        process.finish(&prompt);
        wait_for_end(&mut events).await;
    })
    .await;
}

#[tokio::test]
async fn uses_live_manual_bypass_setting_updates_for_subsequent_acp_permission_requests() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (mut process, prompt, mut events) = pending_turn(&mut cursor).await;
        cursor.runtime.update_session_settings(
            "cursor-session",
            AcpSessionSettingsPatch {
                permission_mode: Some(PermissionMode::ManualBypass),
                ..Default::default()
            },
        );
        process.standard_permission("permission");
        assert_eq!(
            process.result("permission").await,
            json!({"outcome":{"outcome":"selected","optionId":"allow-once"}})
        );
        assert!(events.try_recv().is_err());
        process.finish(&prompt);
        wait_for_end(&mut events).await;
    })
    .await;
}

#[tokio::test]
async fn preserves_cursor_question_identities_and_answered_selections() {
    bounded(async {
        for multiple in [false, true] {
            let mut cursor = Cursor::new(None);
            let (mut process, prompt, mut events) = pending_turn(&mut cursor).await;
            let questions = json!([{"id":"q1","prompt":"Which mode?","allowMultiple":multiple,
                "options":[{"id":"agent","label":"Agent"},{"id":"plan","label":"Plan"}]}]);
            process.request("question-1", "cursor/ask_question", json!({"toolCallId":"call-question","title":"Need input","questions":questions}));
            let (_, _, tool, permission) = permission(&mut events).await;
            assert_eq!(tool["type"], "ask-user-question-tool-use");
            assert_eq!(tool["title"], "Need input");
            assert_eq!(tool["questions"], questions);
            let selected = if multiple { vec!["plan", "agent"] } else { vec!["agent"] };
            let answers = json!([{"questionId":"q1","selectedOptionIds":selected}]);
            permission.respond(answer(true, Some(json!({"type":"ask-user-question-response","outcome":"answered","answers":answers})))).await.unwrap();
            assert_eq!(process.result("question-1").await, json!({"outcome":{"outcome":"answered","answers":answers}}));
            process.finish(&prompt);
            wait_for_end(&mut events).await;
        }
    }).await;
}

#[tokio::test]
async fn returns_the_exact_cursor_question_envelope_for_deny_skip_and_cancel_without_selecting_a_default()
 {
    bounded(async {
        for action in ["deny", "skip", "cancel"] {
            let mut cursor = Cursor::new(None);
            let (mut process, prompt, mut events) = pending_turn(&mut cursor).await;
            process.request("question-1", "cursor/ask_question", json!({"toolCallId":"call-question","title":"Need input","questions":[{
                "id":"q1","prompt":"Which mode?","options":[{"id":"agent","label":"Agent"}]
            }]}));
            let (_, permission_occurrence_id, _, permission) = permission(&mut events).await;
            let outcome = match action {
                "cancel" => {
                    assert!(cursor.runtime.abort("cursor-session"));
                    let AgentRuntimeEvent::Permission { lifecycle: AgentProviderPermissionLifecycle::Terminal(lifecycle), .. } = events.recv().await.unwrap() else { panic!("expected cancellation") };
                    assert_eq!(lifecycle, AgentTerminalPermission::Cancelled { permission_occurrence_id, reason: Some("aborted".into()) });
                    json!({"outcome":"cancelled"})
                }
                "skip" => {
                    permission.respond(answer(false, Some(json!({"type":"ask-user-question-response","outcome":"skipped","reason":"Not now"})))).await.unwrap();
                    json!({"outcome":"skipped","reason":"Not now"})
                }
                _ => {
                    permission.respond(answer(false, None)).await.unwrap();
                    json!({"outcome":"skipped","reason":"User skipped question"})
                }
            };
            assert_eq!(process.result("question-1").await, json!({"outcome":outcome}));
            if action != "cancel" {
                process.finish(&prompt);
                wait_for_end(&mut events).await;
            }
        }
    }).await;
}

async fn next_rows(
    events: &mut UnboundedReceiver<AgentRuntimeEvent>,
) -> Vec<garcon_interface::producer::AgentProducedRow> {
    let event = events.recv().await.unwrap();
    let AgentRuntimeEvent::Rows { rows } = event else {
        panic!("expected rows, got {}", runtime_event_type(&event));
    };
    rows
}

#[tokio::test]
async fn publishes_split_assistant_action_envelopes_intact_for_provider_neutral_extraction() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (send, mut events) = unbounded_channel();
        let started = cursor.start(cursor.peer.request(&send, "Synthetic prompt", "actions"));
        let mut process = cursor.connect("session/new", "cursor-session", "agent").await;
        let prompt = process.prompt().await;
        started.await.unwrap().unwrap();
        let content = concat!(
            "<garcon-start-agent ref=\"child\" agent=\"cursor\" model=\"default\">Synthetic child.</garcon-start-agent>\n",
            "<garcon-resume-agent ref=\"followup\" chat-id=\"1111111111111111\">Synthetic followup.</garcon-resume-agent>\n",
            "<garcon-schedule every=\"5m\" />"
        );
        let (first, second) = content.split_at(27);
        process.update("cursor-session", first);
        process.update("cursor-session", second);
        process.finish(&prompt);
        let rows = next_rows(&mut events).await;
        assert_eq!(rows.len(), 1);
        let message = serde_json::to_value(&rows[0].message).unwrap();
        assert_eq!(message["type"], "assistant-message");
        assert_eq!(message["content"], content);
        let transformed = garcon_contract::garcon_commands::extract_garcon_commands(&rows[0].message).unwrap();
        assert!(transformed.issues.is_empty());
        assert!(transformed.message.is_none());
        let commands = serde_json::to_value(transformed.commands).unwrap();
        assert_eq!(commands.as_array().unwrap().len(), 3);
        assert_eq!(commands[0]["type"], "start-agent");
        assert_eq!(commands[0]["agentId"], "cursor");
        assert_eq!(commands[0]["prompt"], "Synthetic child.");
        assert_eq!(commands[1]["type"], "resume-agent");
        assert_eq!(commands[1]["ref"], "followup");
        assert_eq!(commands[1]["chatId"], "1111111111111111");
        assert_eq!(commands[1]["prompt"], "Synthetic followup.");
        assert_eq!(commands[2]["type"], "schedule");
        assert_eq!(commands[2]["intervalMinutes"], 5);
        assert_eq!(commands[2]["body"], "");
        let ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) } = wait_for_end(&mut events).await else { panic!("missing final response") };
        assert_eq!(text, content);
    }).await;
}

#[tokio::test]
async fn binds_each_sequential_prompt_to_its_concrete_publisher_through_source_retirement() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (first, mut first_events) = unbounded_channel();
        let (second, mut second_events) = unbounded_channel();
        let started = cursor.start(cursor.peer.request(&first, "first", "run-a"));
        let mut process = cursor.connect("session/new", "cursor-session", "agent").await;
        let first_prompt = process.prompt().await;
        started.await.unwrap().unwrap();
        process.finish(&first_prompt);
        assert_eq!(runtime_event_type(&first_events.recv().await.unwrap()), "run-ended");
        process.update("cursor-session", "late A output");
        assert_eq!(serde_json::to_value(next_rows(&mut first_events).await).unwrap()[0]["message"]["content"], "late A output");

        let next = cursor.resume(cursor.peer.request(&second, "next prompt", "run-b"));
        let second_prompt = process.prompt().await;
        assert_eq!(second_prompt["params"]["prompt"][0]["text"], "next prompt");
        process.update("cursor-session", "B output");
        process.finish(&second_prompt);
        next.await.unwrap().unwrap();
        assert_eq!(serde_json::to_value(next_rows(&mut second_events).await).unwrap()[0]["message"]["content"], "B output");
        assert_eq!(runtime_event_type(&second_events.recv().await.unwrap()), "run-ended");
        assert!(first_events.try_recv().is_err());
        assert!(second_events.try_recv().is_err());
    }).await;
}

#[tokio::test]
async fn rejects_cross_chat_native_session_collisions_without_rebinding_the_original_source() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (first, mut first_events) = unbounded_channel();
        let (second, mut second_events) = unbounded_channel();
        let started = cursor.start(cursor.peer.request(&first, "first", "run-a"));
        let mut process = cursor.connect("session/new", "cursor-session", "agent").await;
        let prompt = process.prompt().await;
        started.await.unwrap().unwrap();
        process.finish(&prompt);
        wait_for_end(&mut first_events).await;

        let mut request = cursor.peer.request(&second, "second", "run-b");
        request.chat_id = "chat-b".into();
        let collision = cursor.start(request);
        let rejected = cursor.connect("session/new", "cursor-session", "agent").await;
        assert!(collision.await.unwrap().err().unwrap().to_string().contains("already bound to another chat"));
        assert_eq!(rejected.control.kills().len(), 1);
        assert!(process.control.kills().is_empty());
        process.update("cursor-session", "only chat A receives this");
        assert_eq!(serde_json::to_value(next_rows(&mut first_events).await).unwrap()[0]["message"]["content"], "only chat A receives this");
        assert!(second_events.try_recv().is_err());
    }).await;
}

#[tokio::test]
async fn ignores_buffered_updates_from_a_retired_acp_client_after_reconnect() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (first, mut first_events) = unbounded_channel();
        let (second, mut second_events) = unbounded_channel();
        let started = cursor.start(cursor.peer.request(&first, "first", "run-a"));
        let mut retired = cursor.connect("session/new", "cursor-session", "agent").await;
        let exit = Deferred::new();
        retired.control.exit_after_kill(&exit);
        retired.prompt().await;
        started.await.unwrap().unwrap();
        assert!(cursor.runtime.abort("cursor-session"));
        assert_eq!(retired.control.kills().len(), 1);
        assert!(!cursor.runtime.is_running("cursor-session"));
        let turn = cursor.resume(cursor.peer.request(&second, "second", "run-b"));
        let mut live = cursor.connect("session/load", "cursor-session", "agent").await;
        let prompt = live.prompt().await;
        retired.update("cursor-session", "stale output");
        retired.control.write_stdout_line(&json!({"jsonrpc":"2.0","id":"stale","method":"session/request_permission","params":{
            "sessionId":"cursor-session","toolCall":{"toolCallId":"stale-tool","toolName":"Bash","rawInput":{"command":"echo stale"}},"options":[{"optionId":"allow-once"},{"optionId":"reject-once"}]
        }}));
        tokio::task::yield_now().await;
        live.finish(&prompt);
        turn.await.unwrap().unwrap();
        assert!(first_events.try_recv().is_err());
        assert_eq!(runtime_event_type(&second_events.recv().await.unwrap()), "run-ended");
        assert!(second_events.try_recv().is_err());
        exit.resolve(());
    }).await;
}

type Fields = IndexMap<String, Opaque>;

#[derive(Default)]
struct Warnings(RefCell<Vec<(String, Value)>>);

impl AgentLogger for Warnings {
    fn debug(&self, _: &str, _: Option<&Fields>) {}
    fn info(&self, _: &str, _: Option<&Fields>) {}
    fn error(&self, _: &str, _: Option<&Fields>) {}
    fn warn(&self, message: &str, fields: Option<&Fields>) {
        self.0
            .borrow_mut()
            .push((message.into(), serde_json::to_value(fields).unwrap()));
    }
}

#[tokio::test]
async fn logs_and_drops_session_updates_without_a_native_session_identity() {
    bounded(async {
        let warnings = Rc::new(Warnings::default());
        let mut cursor = Cursor::new(Some(warnings.clone()));
        let (send, mut events) = unbounded_channel();
        let started = cursor.start(cursor.peer.request(&send, "first", "run"));
        let mut process = cursor.connect("session/new", "cursor-session", "agent").await;
        let prompt = process.prompt().await;
        started.await.unwrap().unwrap();
        process.control.write_stdout_line(&json!({"jsonrpc":"2.0","method":"session/update","params":{
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"must be dropped"}}
        }}));
        process.finish(&prompt);
        assert_eq!(runtime_event_type(&events.recv().await.unwrap()), "run-ended");
        assert!(events.try_recv().is_err());
        assert_eq!(*warnings.0.borrow(), [(
            "Dropped an ACP session update without its owning native session.".into(),
            json!({"agentId":"cursor","sessionId":"cursor-session"})
        )]);
    }).await;
}

#[tokio::test]
async fn keeps_an_established_publisher_when_a_fresh_session_fails_before_prompting() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (first, mut first_events) = unbounded_channel();
        let (second, mut second_events) = unbounded_channel();
        let first_start = cursor.start(cursor.peer.request(&first, "first", "established"));
        let mut established = cursor.connect("session/new", "cursor-session", "agent").await;
        let prompt = established.prompt().await;
        first_start.await.unwrap().unwrap();
        established.finish(&prompt);
        wait_for_end(&mut first_events).await;

        let mut request = cursor.peer.request(&second, "second", "replacement");
        request.model = "gpt-5.5-extra-high".into();
        let replacement = cursor.start(request);
        let mut failed = cursor.connect("session/new", "cursor-replacement", "agent").await;
        let mut config = options("agent");
        for id in ["mode", "model", "context", "reasoning"] {
            let setter = failed.method("session/set_config_option").await;
            assert_eq!(setter["params"]["configId"], id);
            if id != "reasoning" {
                let option = config.as_array_mut().unwrap().iter_mut().find(|option| option["id"] == id).unwrap();
                option["currentValue"] = setter["params"]["value"].clone();
            }
            failed.reply(&setter, json!({"configOptions":config}));
        }
        assert!(replacement.await.unwrap().err().unwrap().to_string().contains("Cursor did not apply requested model"));
        assert_eq!(failed.control.kills().len(), 1);
        assert!(failed.control.written().iter().all(|frame| !frame.contains("session/prompt")));
        established.update("cursor-session", "still belongs to the established source");
        assert_eq!(serde_json::to_value(next_rows(&mut first_events).await).unwrap()[0]["message"]["content"], "still belongs to the established source");
        while let Ok(event) = second_events.try_recv() {
            if let AgentRuntimeEvent::Rows { rows } = event {
                assert!(!serde_json::to_string(&rows).unwrap().contains("still belongs to the established source"));
            }
        }
    }).await;
}

#[tokio::test]
async fn releases_an_idle_or_active_session_without_closing_another_chat() {
    bounded(async {
        for idle in [true, false] {
            let mut cursor = Cursor::new(None);
            let (first, mut first_events) = unbounded_channel();
            let (second, _second_events) = unbounded_channel();
            let start_a = cursor.start(cursor.peer.request(&first, "first", "a"));
            let mut a = cursor.connect("session/new", "session-a", "agent").await;
            let prompt_a = a.prompt().await;
            start_a.await.unwrap().unwrap();
            if idle {
                a.finish(&prompt_a);
                wait_for_end(&mut first_events).await;
            }
            let mut request = cursor.peer.request(&second, "second", "b");
            request.chat_id = "chat-b".into();
            let start_b = cursor.start(request);
            let mut b = cursor.connect("session/new", "session-b", "agent").await;
            b.prompt().await;
            start_b.await.unwrap().unwrap();
            cursor
                .runtime
                .release_session("wrong-chat", Some("session-a"));
            cursor.runtime.release_session("chat-1", None);
            assert!(a.control.kills().is_empty());
            cursor.runtime.release_session("chat-1", Some("session-a"));
            cursor.runtime.release_session("chat-1", Some("session-a"));
            assert_eq!(a.control.kills().len(), 1);
            assert!(b.control.kills().is_empty());
            assert!(cursor.runtime.is_running("session-b"));
        }
    })
    .await;
}

#[tokio::test]
async fn rejects_a_start_cancelled_during_configuration_without_sending_a_prompt() {
    bounded(async {
        let mut cursor = Cursor::new(None);
        let (send, _events) = unbounded_channel();
        let mut request = cursor.peer.request(&send, "never sent", "held");
        let signal = CancellationToken::new();
        request.execution_admission = Some(Rc::new(CancelledAdmission(
            signal.clone(),
            "server shutting down",
        )));
        let start = cursor.start(request);
        let mut process = cursor.connect("session/new", "cursor-session", "ask").await;
        let configuration = process.method("session/set_config_option").await;
        signal.cancel();
        process.reply(&configuration, json!({"configOptions":options("agent")}));
        assert_eq!(
            start.await.unwrap().err().unwrap().to_string(),
            "server shutting down"
        );
        assert!(
            process
                .control
                .written()
                .iter()
                .all(|frame| !frame.contains("session/prompt"))
        );
    })
    .await;
}
