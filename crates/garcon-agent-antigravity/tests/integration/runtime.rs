use std::{collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration};

use garcon_agent_antigravity::{
    AntigravityAgentIntegration,
    antigravity_acp_event_converter::AntigravityAcpEventConverter,
    antigravity_acp_policy::create_antigravity_acp_policy,
    config::AntigravityConfig,
    run_single_query::{AntigravitySingleQueryOptions, run_antigravity_single_query},
};
use garcon_agents_common::{
    acp::{
        agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
        runtime_types::{AcpExecutionRequest, AcpResumeRequest, AcpStartRequest},
        transport::{AcpTransport, AcpTransportOptions},
    },
    direct::conformance_host::conformance_host,
    execution::runtime_events::{
        AgentRuntimeEvent, ProviderRunOutcome, RuntimeSteerRequest, runtime_operation,
    },
};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::PermissionDecisionPayload,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    integration::AgentIntegrationClass,
    native_history::AgentHistoryImportRequest,
    producer::{AgentProviderPermissionLifecycle, AgentRequestedPermission},
    services::{AgentSingleQueryRequest, AgentSteerResult},
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use serde_json::{Value, json};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use crate::support::{bounded, environment, executable};

struct Peer {
    config: AntigravityConfig,
    root: tempfile::TempDir,
    binary: PathBuf,
}

impl Peer {
    fn new(key: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("agy.ts");
        executable(&binary, include_str!("../fixtures/agy-peer.ts"));
        let config = AntigravityConfig::new(environment(&binary, None, key));
        Self {
            config,
            root,
            binary,
        }
    }

    fn work(&self) -> String {
        self.root.path().to_string_lossy().into_owned()
    }

    fn frames(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.path().join("received.jsonl"))
            .map(|lines| {
                lines
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| garcon_js::json::from_str(line).unwrap())
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn wait_for_method(&self, method: &str) {
        while !self.frames().iter().any(|frame| frame["method"] == method) {
            sleep(Duration::from_millis(5)).await;
        }
    }

    fn method_params(&self, method: &str) -> Vec<Value> {
        self.frames()
            .into_iter()
            .filter(|frame| frame["method"] == method)
            .map(|frame| frame["params"].clone())
            .collect()
    }

    fn runtime(
        &self,
    ) -> (
        AcpAgentRuntime,
        UnboundedSender<AgentRuntimeEvent>,
        UnboundedReceiver<AgentRuntimeEvent>,
    ) {
        let runtime = AcpAgentRuntime::new(
            create_antigravity_acp_policy(self.config.clone()),
            AcpAgentRuntimeOptions {
                converter: Rc::new(AntigravityAcpEventConverter::default()),
                create_transport: Some(Rc::new(|| {
                    AcpTransport::new(AcpTransportOptions {
                        request_timeout_ms: Some(2500.0),
                        ..Default::default()
                    })
                })),
                logger: None,
                clock: Some(Rc::new(garcon_js::ManualClock::new(0))),
                new_permission_id: None,
                cancel_settle_timeout_ms: Some(100.0),
                steer_decision_timeout_ms: Some(1000.0),
            },
        );
        let (sender, receiver) = unbounded_channel();
        (runtime, sender, receiver)
    }

    fn request(
        &self,
        sender: &UnboundedSender<AgentRuntimeEvent>,
        command: &str,
        run: &str,
    ) -> AcpExecutionRequest {
        let sender = sender.clone();
        AcpExecutionRequest {
            chat_id: "chat-1".into(),
            project_path: self.work(),
            model: "default".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            execution_admission: None,
            command: command.into(),
            images: None,
            operation: runtime_operation(
                run.into(),
                Rc::new(move |event| {
                    let _ = sender.send(event);
                }),
            ),
            env_overrides: BTreeMap::new(),
        }
    }

    fn query(&self, timeout_ms: Option<f64>) -> AntigravitySingleQueryOptions {
        AntigravitySingleQueryOptions {
            project_path: self.work(),
            model: None,
            thinking_mode: ThinkingMode::None,
            timeout_ms,
            signal: Default::default(),
            create_transport: None,
        }
    }
}

fn start(execution: AcpExecutionRequest) -> AcpStartRequest {
    AcpStartRequest {
        execution,
        on_session_activated: None,
    }
}

fn resume(execution: AcpExecutionRequest) -> AcpResumeRequest {
    AcpResumeRequest {
        execution,
        agent_session_id: "session-1".into(),
        native_path: None,
    }
}

async fn ended(
    receiver: &mut UnboundedReceiver<AgentRuntimeEvent>,
) -> (ProviderRunOutcome, Vec<Value>) {
    let mut messages = Vec::new();
    loop {
        match receiver.recv().await.unwrap() {
            AgentRuntimeEvent::Rows { rows } => messages.extend(
                rows.into_iter()
                    .map(|row| serde_json::to_value(row.message).unwrap()),
            ),
            AgentRuntimeEvent::RunEnded { outcome, .. } => return (outcome, messages),
            _ => (),
        }
    }
}

#[tokio::test]
async fn satisfies_conformance_and_declares_provider_facets() {
    bounded(async {
        let peer = Peer::new(None);
        let class = AntigravityAgentIntegration;
        let mut host = conformance_host(class.integration_id(), peer.root.path()).unwrap();
        host.environment = environment(&peer.binary, None, None);
        let integration = class.create(host);
        run_agent_integration_conformance(AgentIntegrationConformanceOptions {
            integration_id: class.integration_id(),
            api_version: class.api_version(),
            integration: &integration,
        })
        .await
        .unwrap();
        assert!(integration.descriptor.supports_images);
        assert!(!integration.descriptor.supports_project_path_update);
        assert!(integration.project_path_updates.is_none() && integration.forking.is_none());
        assert!(integration.native_history_import.is_none());
        assert!(integration.steering.is_some());
    })
    .await;
}

#[tokio::test]
async fn authenticates_sets_model_and_mode_and_sends_only_the_image_when_text_is_blank() {
    bounded(async {
        let peer = Peer::new(Some("synthetic"));
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, " \u{a0} ", "first");
        request.model = "gemini-test-high".into();
        request.permission_mode = PermissionMode::AcceptEdits;
        request.images = Some(vec![AgentAttachment {
            kind: AgentAttachmentKind::Image,
            name: Some("image.png".into()),
            mime_type: "image/png".into(),
            data: "data:image/png;base64,YQ==".into(),
        }]);
        let session = runtime.start_session(start(request)).await.unwrap();
        assert_eq!(
            session.native_path.as_deref(),
            Some("!antigravity:session-1")
        );
        assert!(matches!(
            ended(&mut events).await.0,
            ProviderRunOutcome::Finished { .. }
        ));
        assert_eq!(
            peer.method_params("authenticate"),
            [json!({"methodId":"gemini-api-key"})]
        );
        assert_eq!(
            peer.method_params("session/set_model"),
            [json!({"sessionId":"session-1","modelId":"gemini-test-high"})]
        );
        assert_eq!(
            peer.method_params("session/set_config_option"),
            [json!({"sessionId":"session-1","configId":"mode","value":"accept-edits"})]
        );
        assert_eq!(
            peer.method_params("session/prompt")[0]["prompt"],
            json!([{"type":"image","mimeType":"image/png","data":"YQ=="}])
        );

        runtime
            .run_turn(resume(peer.request(&send, "Default again.", "second")))
            .await
            .unwrap();
        assert_eq!(
            peer.method_params("session/set_model")[1]["modelId"],
            "gemini-test-low"
        );
        assert_eq!(
            peer.method_params("session/set_config_option")[1]["value"],
            "default"
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[test]
fn passes_the_configured_gemini_api_key_to_the_agent_process() {
    let peer = Peer::new(Some("synthetic-key"));
    let (send, _) = unbounded_channel();
    let request = peer.request(&send, "Answer.", "first");
    let policy = create_antigravity_acp_policy(peer.config.clone());
    let env = policy.build_env.unwrap()(&request).unwrap();
    assert_eq!(
        env.get("GEMINI_API_KEY").and_then(Option::as_deref),
        Some("synthetic-key")
    );
}

#[tokio::test]
async fn keeps_the_current_model_but_reapplies_the_mode_even_when_it_matches() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let request = |run| {
            let mut request = peer.request(&send, "Answer.", run);
            request.permission_mode = PermissionMode::Plan;
            request.model = "gemini-test-low".into();
            request
        };
        runtime
            .start_session(start(request("first")))
            .await
            .unwrap();
        assert!(matches!(
            ended(&mut events).await.0,
            ProviderRunOutcome::Finished { .. }
        ));
        runtime.run_turn(resume(request("second"))).await.unwrap();
        assert!(peer.method_params("session/set_model").is_empty());
        assert_eq!(
            peer.method_params("session/set_config_option"),
            [
                json!({"sessionId":"session-1","configId":"mode","value":"plan"}),
                json!({"sessionId":"session-1","configId":"mode","value":"plan"}),
            ]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn returns_to_the_agent_default_model_when_the_request_names_none() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "First.", "first");
        request.model = "gemini-test-high".into();
        runtime.start_session(start(request)).await.unwrap();
        ended(&mut events).await;
        let mut request = peer.request(&send, "Second.", "second");
        request.model.clear();
        runtime.run_turn(resume(request)).await.unwrap();
        assert_eq!(
            peer.method_params("session/set_model"),
            [
                json!({"sessionId":"session-1","modelId":"gemini-test-high"}),
                json!({"sessionId":"session-1","modelId":"gemini-test-low"}),
            ]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn selects_model_families_and_clamps_thinking_levels_through_config_options() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let request = |run, model: &str, thinking_mode| {
            let mut request = peer.request(&send, "Answer.", run);
            request.model = model.into();
            request.thinking_mode = thinking_mode;
            request
                .env_overrides
                .insert("GARCON_TEST_AGY_SETTING".into(), "model-options".into());
            request
        };
        runtime
            .start_session(start(request("first", "gemini-test", ThinkingMode::Low)))
            .await
            .unwrap();
        ended(&mut events).await;
        for (run, model, thinking_mode) in [
            ("second", "gemini-test-compact", ThinkingMode::Xhigh),
            ("third", "gemini-test-orchestrator", ThinkingMode::Medium),
            ("fourth", "gemini-test-medium", ThinkingMode::None),
            ("fifth", "gemini-test", ThinkingMode::None),
        ] {
            runtime
                .run_turn(resume(request(run, model, thinking_mode)))
                .await
                .unwrap();
            ended(&mut events).await;
        }
        let option =
            |id: &str, value: &str| json!({"sessionId":"session-1","configId":id,"value":value});
        assert!(peer.method_params("session/set_model").is_empty());
        assert_eq!(
            peer.method_params("session/set_config_option"),
            [
                option("thought_level", "low"),
                option("mode", "default"),
                option("model", "gemini-test-compact"),
                option("mode", "default"),
                option("model", "gemini-test-orchestrator"),
                option("mode", "default"),
                option("model", "gemini-test"),
                option("thought_level", "medium"),
                option("mode", "default"),
                option("thought_level", "high"),
                option("mode", "default"),
            ]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn records_the_new_family_when_agy_does_not_apply_the_level() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let request = |run, model: &str, thinking_mode| {
            let mut request = peer.request(&send, "Answer.", run);
            request.model = model.into();
            request.thinking_mode = thinking_mode;
            request
                .env_overrides
                .insert("GARCON_TEST_AGY_SETTING".into(), "model-options".into());
            request
                .env_overrides
                .insert("GARCON_TEST_AGY_REJECT_LEVEL".into(), "1".into());
            request
        };
        runtime
            .start_session(start(request("first", "gemini-test", ThinkingMode::None)))
            .await
            .unwrap();
        ended(&mut events).await;
        let rejected = runtime
            .run_turn(resume(request(
                "second",
                "gemini-test-compact",
                ThinkingMode::Low,
            )))
            .await;
        assert_eq!(
            rejected.err().map(|error| error.to_string()).as_deref(),
            Some("Antigravity did not apply low for the thought_level option.")
        );
        runtime
            .run_turn(resume(request("third", "gemini-test", ThinkingMode::None)))
            .await
            .unwrap();
        let option =
            |id: &str, value: &str| json!({"sessionId":"session-1","configId":id,"value":value});
        assert_eq!(
            peer.method_params("session/set_config_option"),
            [
                option("mode", "default"),
                option("model", "gemini-test-compact"),
                option("thought_level", "low"),
                option("model", "gemini-test"),
                option("mode", "default"),
            ]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn clamps_thinking_levels_to_listed_ids_without_a_model_option() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let request = |run, model: &str, thinking_mode| {
            let mut request = peer.request(&send, "Answer.", run);
            request.model = model.into();
            request.thinking_mode = thinking_mode;
            request
        };
        runtime
            .start_session(start(request("first", "gemini-test", ThinkingMode::Medium)))
            .await
            .unwrap();
        ended(&mut events).await;
        for (run, model, thinking_mode) in [
            ("second", "gemini-test", ThinkingMode::None),
            ("third", "", ThinkingMode::Xhigh),
            ("fourth", "", ThinkingMode::Low),
        ] {
            runtime
                .run_turn(resume(request(run, model, thinking_mode)))
                .await
                .unwrap();
            ended(&mut events).await;
        }
        let model = |id: &str| json!({"sessionId":"session-1","modelId":id});
        assert_eq!(
            peer.method_params("session/set_model"),
            [model("gemini-test-high"), model("gemini-test-low"),]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn rejects_unavailable_models_unconfirmed_modes_and_unsupported_input_before_prompt() {
    bounded(async {
        for (model, mode, command, setting, detail) in [
            (
                "unavailable",
                PermissionMode::Default,
                "send",
                "",
                "Antigravity model unavailable is not available for this account.",
            ),
            (
                "default",
                PermissionMode::Plan,
                "send",
                "wrong-mode",
                "Antigravity did not apply the requested mode: expected plan, got default.",
            ),
            (
                "default",
                PermissionMode::Default,
                "send",
                "unconfirmed",
                "Antigravity did not confirm the requested default mode.",
            ),
            (
                "default",
                PermissionMode::Default,
                "send",
                "malformed-options",
                "Antigravity returned invalid session config options.",
            ),
            (
                "default",
                PermissionMode::Plan,
                "send",
                "no-plan",
                "Antigravity does not offer the plan mode for this session.",
            ),
            (
                "default",
                PermissionMode::Default,
                "   ",
                "",
                "Antigravity needs a message or an image to send.",
            ),
        ] {
            let peer = Peer::new(None);
            let (runtime, send, _) = peer.runtime();
            let mut request = peer.request(&send, command, "first");
            request.model = model.into();
            request.permission_mode = mode;
            request
                .env_overrides
                .insert("GARCON_TEST_AGY_SETTING".into(), setting.into());
            let error = runtime.start_session(start(request)).await.err().unwrap();
            assert_eq!(error.to_string(), detail);
            assert!(peer.method_params("session/prompt").is_empty());
            if command.trim().is_empty() {
                assert!(peer.frames().is_empty());
            }
            runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn resumes_after_ignored_cancel_without_selecting_an_unavailable_remembered_default() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "hold", "first");
        request
            .env_overrides
            .insert("GARCON_TEST_AGY_SETTING".into(), "ignore-cancel".into());
        runtime.start_session(start(request)).await.unwrap();
        peer.wait_for_method("session/prompt").await;
        assert!(runtime.abort("session-1"));
        let mut request = peer.request(&send, "Only new text.", "second");
        request.env_overrides.insert(
            "GARCON_TEST_AGY_SETTING".into(),
            "resume-default-unavailable".into(),
        );
        runtime.run_turn(resume(request)).await.unwrap();
        assert_eq!(peer.method_params("initialize").len(), 2);
        assert_eq!(peer.method_params("session/resume").len(), 1);
        assert_eq!(
            peer.method_params("session/resume")[0]["sessionId"],
            "session-1"
        );
        assert_eq!(peer.method_params("session/prompt").len(), 2);
        assert!(peer.method_params("session/set_model").is_empty());
        assert!(matches!(
            ended(&mut events).await.0,
            ProviderRunOutcome::Finished { .. }
        ));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn accept_edits_keeps_non_edit_permissions_interactive_and_uses_the_native_deny_id() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "permission", "first");
        request.permission_mode = PermissionMode::AcceptEdits;
        runtime.start_session(start(request)).await.unwrap();
        let decision = loop {
            if let AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested { requested_tool, .. }),
                decision: Some(decision), ..
            } = events.recv().await.unwrap() {
                assert_eq!(requested_tool.tool_id(), "tool-1");
                break decision;
            }
        };
        assert!(runtime.capture_steer_target("session-1").is_none());
        decision.respond(PermissionDecisionPayload { allow: false, always_allow: None, response: None }).await.unwrap();
        let (_, rows) = ended(&mut events).await;
        assert!(rows.iter().any(|row| row["content"] == "Denied."));
        assert!(peer.frames().iter().any(|frame| frame["id"] == "permission-1" && frame["result"]["outcome"]["optionId"] == "deny"));
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn bypass_uses_the_native_allow_once_option_even_when_a_persistent_grant_is_offered() {
    bounded(async {
        for setting in ["", "persistent-grant"] {
            let peer = Peer::new(None);
            let (runtime, send, mut events) = peer.runtime();
            let mut request = peer.request(&send, "permission", "first");
            request.permission_mode = PermissionMode::BypassPermissions;
            request
                .env_overrides
                .insert("GARCON_TEST_AGY_SETTING".into(), setting.into());
            runtime.start_session(start(request)).await.unwrap();
            loop {
                match events.recv().await.unwrap() {
                    AgentRuntimeEvent::Permission { .. } => panic!("bypass asked for approval"),
                    AgentRuntimeEvent::RunEnded { outcome, .. } => {
                        assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
                        break;
                    }
                    _ => {}
                }
            }
            let reply = peer
                .frames()
                .into_iter()
                .find(|frame| frame["id"] == "permission-1")
                .unwrap();
            assert_eq!(
                reply["result"],
                json!({"outcome":{"outcome":"selected","optionId":"allow"}})
            );
            assert_eq!(
                peer.method_params("session/set_config_option")[0]["value"],
                "default"
            );
            runtime.shutdown().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_refused_steer_leaves_the_predecessor_in_charge() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "hold", "first");
        request
            .env_overrides
            .insert("GARCON_TEST_AGY_SETTING".into(), "refuse-steer".into());
        runtime.start_session(start(request)).await.unwrap();
        let result = runtime
            .steer(RuntimeSteerRequest {
                question_reply: None,
                chat_id: "chat-1".into(),
                project_path: peer.work(),
                agent_session_id: "session-1".into(),
                native_session: None,
                target: runtime.capture_steer_target("session-1"),
                input: "Refused.".into(),
                client_message_id: "steer-1".into(),
                prepare_delivery: Rc::new(|| Box::pin(async { Ok(()) })),
            })
            .await
            .unwrap();
        assert!(matches!(result, AgentSteerResult::Rejected { .. }));
        assert!(runtime.is_running("session-1"));
        assert!(runtime.abort("session-1"));
        runtime
            .run_turn(resume(peer.request(&send, "Fresh turn.", "second")))
            .await
            .unwrap();
        let (_, rows) = ended(&mut events).await;
        assert!(rows.iter().any(|row| row["content"] == "Fresh turn."));
        assert!(!rows.iter().any(|row| {
            row["content"]
                .as_str()
                .is_some_and(|text| text.contains("Refused."))
        }));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn reapplies_mode_after_resume_and_cancels_without_killing_a_live_process() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        runtime
            .start_session(start(peer.request(&send, "hold", "first")))
            .await
            .unwrap();
        peer.wait_for_method("session/prompt").await;
        assert!(runtime.abort("session-1"));
        while runtime.is_running("session-1") {
            sleep(Duration::from_millis(5)).await;
        }
        let mut rows = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                AgentRuntimeEvent::Rows { rows: next } => rows.extend(
                    next.into_iter()
                        .map(|row| serde_json::to_value(row.message).unwrap()),
                ),
                AgentRuntimeEvent::RunEnded { .. } => panic!("Stop does not publish a run outcome"),
                _ => (),
            }
        }
        assert!(rows.iter().any(|row| {
            row["content"]
                .as_str()
                .is_some_and(|text| text.contains("Stopped."))
        }));
        runtime
            .run_turn(resume(peer.request(&send, "Next.", "second")))
            .await
            .unwrap();
        assert_eq!(peer.method_params("initialize").len(), 1);
        assert!(peer.method_params("session/resume").is_empty());
        runtime.release_session("chat-1", Some("session-1"));

        let mut request = peer.request(&send, "Resume.", "third");
        request.permission_mode = PermissionMode::Plan;
        runtime.run_turn(resume(request)).await.unwrap();
        assert_eq!(peer.method_params("initialize").len(), 2);
        assert_eq!(peer.method_params("session/new").len(), 1);
        assert_eq!(
            peer.method_params("session/resume"),
            [json!({"sessionId":"session-1","cwd":peer.work(),"mcpServers":[]}),]
        );
        assert_eq!(
            peer.method_params("session/set_config_option"),
            [
                json!({"sessionId":"session-1","configId":"mode","value":"default"}),
                json!({"sessionId":"session-1","configId":"mode","value":"default"}),
                json!({"sessionId":"session-1","configId":"mode","value":"plan"}),
            ]
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn steer_reuses_the_turn_and_late_text_does_not_hide_native_failure() {
    bounded(async {
        let peer = Peer::new(None);
        let (runtime, send, mut events) = peer.runtime();
        runtime
            .start_session(start(peer.request(&send, "hold", "first")))
            .await
            .unwrap();
        peer.wait_for_method("session/prompt").await;
        let result = runtime
            .steer(RuntimeSteerRequest {
                question_reply: None,
                chat_id: "chat-1".into(),
                project_path: peer.work(),
                agent_session_id: "session-1".into(),
                native_session: None,
                target: runtime.capture_steer_target("session-1"),
                input: "Next.".into(),
                client_message_id: "steer-1".into(),
                prepare_delivery: Rc::new(|| Box::pin(async { Ok(()) })),
            })
            .await
            .unwrap();
        assert!(matches!(
            result,
            garcon_interface::services::AgentSteerResult::Accepted
        ));
        let (_, rows) = ended(&mut events).await;
        assert!(rows.iter().any(|row| row["content"] == "First. Next."));

        assert_eq!(
            runtime
                .run_turn(resume(peer.request(&send, "upstream-error", "second")))
                .await
                .unwrap_err()
                .to_string(),
            "Antigravity agent executor error: Error 429"
        );
        let (outcome, rows) = ended(&mut events).await;
        assert!(matches!(outcome, ProviderRunOutcome::Failed { .. }));
        assert_eq!(
            rows.iter()
                .filter(|row| row["type"] == "error")
                .filter_map(|row| row["content"].as_str())
                .collect::<Vec<_>>(),
            ["Antigravity agent executor error: Error 429"]
        );
        assert!(rows.iter().any(|row| row["content"] == "After the reply."));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn native_session_access_resolves_legacy_references_without_loading_history() {
    bounded(async {
        let peer = Peer::new(None);
        let integration = AntigravityAgentIntegration.create(conformance_host("antigravity", peer.root.path()).unwrap());
        let native = integration.native_sessions.unwrap();
        let settings = integration.settings.defaults().unwrap();
        let mut request = AgentHistoryImportRequest {
            chat: AgentChatReference {
                chat_id: "chat-1".into(), agent_id: "antigravity".into(), agent_session_id: None,
                project_path: peer.work(), model: "default".into(), native_seed_receipt: None,
                carry_over_revision: "0".into(), settings,
                native_session: Some(AgentNativeSessionRef {
                    owner_id: "antigravity".into(), schema_version: 1, value: json!({"path":"!antigravity:native-old"}).into(),
                }),
            },
            signal: CancellationToken::new(),
        };
        let encoded = native.resolve_native_session(request.clone()).await.unwrap().unwrap();
        assert_eq!(encoded.value.as_value(), &json!({"path":"!antigravity:native-old","agentSessionId":"native-old"}));
        request.chat.agent_session_id = Some("preferred".into());
        assert!(matches!(native.describe_source(request.clone()).await.unwrap(),
            Some(AgentTranscriptSourceLocation::FilesystemPath { value }) if value.ends_with(".gemini/antigravity-cli/conversations/preferred.db")));
        request.signal.cancel();
        assert_eq!(native.resolve_native_session(request).await.unwrap_err().to_string(), "The operation was aborted.");
        assert!(peer.frames().is_empty());
    }).await;
}

#[tokio::test]
async fn integration_queries_remove_their_isolated_directory_after_success_and_failure() {
    bounded(async {
        let peer = Peer::new(None);
        let mut host = conformance_host("antigravity", peer.root.path()).unwrap();
        host.environment = environment(&peer.binary, None, None);
        let integration = AntigravityAgentIntegration.create(host);
        let query = integration.single_query.unwrap();
        let request = |prompt: &str| AgentSingleQueryRequest {
            prompt: prompt.into(),
            model: "default".into(),
            thinking_mode: ThinkingMode::None,
            timeout_ms: None,
            endpoint: None,
            signal: Default::default(),
            settings: AgentSettingsEnvelope {
                owner_id: "antigravity".into(),
                schema_version: 1,
                values: json!({}).into(),
            },
        };
        assert_eq!(query.run(request("Title.")).await.unwrap(), "Title.");
        let error = query.run(request("upstream-error")).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Antigravity agent executor error: Error 429"
        );
        let dirs: Vec<_> = peer
            .method_params("session/new")
            .into_iter()
            .map(|frame| PathBuf::from(frame["cwd"].as_str().unwrap()))
            .collect();
        assert_eq!(dirs.len(), 2);
        assert_ne!(dirs[0], dirs[1]);
        for dir in dirs {
            assert!(
                dir.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("garcon-single-query-")
            );
            assert!(!dir.exists());
        }
    })
    .await;
}

#[tokio::test]
async fn disposable_queries_use_plan_reject_permissions_and_only_fail_on_final_markers() {
    bounded(async {
        let peer = Peer::new(None);
        let run = |prompt: &str| {
            run_antigravity_single_query(prompt.into(), peer.query(None), &peer.config)
        };
        assert_eq!(run("permission").await.unwrap(), "Denied.");
        assert_eq!(
            peer.method_params("session/set_config_option")[0]["value"],
            "plan"
        );
        assert!(
            peer.frames()
                .iter()
                .any(|frame| frame["id"] == "permission-1"
                    && frame["result"]["outcome"]["optionId"] == "deny")
        );
        assert_eq!(
            run("upstream-error").await.unwrap_err().to_string(),
            "Antigravity agent executor error: Error 429"
        );
        assert_eq!(
            run("quoted-error").await.unwrap(),
            "Quote:\n\u{26a0} agent executor error: quoted"
        );

        let mut options = peer.query(Some(400.0));
        options.create_transport = Some(Rc::new(|| {
            AcpTransport::new(AcpTransportOptions {
                request_timeout_ms: Some(2000.0),
                ..Default::default()
            })
        }));
        let error = run_antigravity_single_query("hold".into(), options, &peer.config)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Single query timed out after 400ms.");
    })
    .await;
}

#[tokio::test]
async fn matches_bun_runtime_output_after_resume_and_native_failure() {
    bounded(async {
        let peer = Peer::new(None);
        let oracle = tokio::process::Command::new("bun")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/runtime-wire.ts"))
            .arg(&peer.binary).arg(peer.root.path()).kill_on_drop(true).output().await.unwrap();
        assert!(oracle.status.success(), "{}", String::from_utf8_lossy(&oracle.stderr));

        let (runtime, send, mut events) = peer.runtime();
        let session = runtime.start_session(start(peer.request(&send, "First.", "first"))).await.unwrap();
        let first = ended(&mut events).await;
        runtime.release_session("chat-1", Some("session-1"));
        assert!(runtime.run_turn(resume(peer.request(&send, "upstream-error", "second"))).await.is_err());
        let second = ended(&mut events).await;

        let mut output = vec![];
        for (run_id, (outcome, rows)) in [("first", first), ("second", second)] {
            output.extend(rows.into_iter().map(|mut row| {
                row.as_object_mut().unwrap().shift_remove("timestamp");
                row
            }));
            output.push(match outcome {
                ProviderRunOutcome::Finished { final_response } => json!({"runId":run_id,"outcome":"finished","finalResponse":final_response}),
                ProviderRunOutcome::Failed { error } => json!({"runId":run_id,"outcome":"failed","error":error}),
            });
        }
        let actual = json!({"session":{"agentSessionId":session.agent_session_id,"nativePath":session.native_path},"output":output});
        assert_eq!(serde_json::to_string(&actual).unwrap(), String::from_utf8(oracle.stdout).unwrap().trim_end());
        runtime.shutdown().await.unwrap();
    }).await;
}
