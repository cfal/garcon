#![cfg(unix)]

mod auth;
mod integration;
mod lifecycle;

use std::{collections::BTreeMap, future::Future, path::PathBuf, rc::Rc, time::Duration};

use garcon_agent_cursor::{
    CursorAgentIntegration, config::CursorConfig,
    cursor_acp_event_converter::CursorAcpEventConverter,
    cursor_acp_policy::create_cursor_acp_policy,
};
use garcon_agents_common::{
    acp::{
        agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
        runtime_types::{
            AcpExecutionRequest, AcpProjectPathUpdateRequest, AcpResumeRequest,
            AcpSessionSettingsPatch, AcpStartRequest,
        },
    },
    direct::conformance_host::conformance_host,
    execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome, runtime_operation},
};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind, AgentAuthSource},
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::{PermissionDecisionPayload, PermissionDecisionResponse},
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    execution::AgentExecutionAdmission,
    host::AgentEnvironmentReader,
    integration::AgentIntegrationClass,
    producer::{AgentProviderPermissionLifecycle, AgentRequestedPermission},
    resources::ExecutorResult,
    services::{AgentCatalogRequest, AgentSingleQueryRequest},
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use serde_json::{Value, json};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::LocalSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

struct Environment {
    path: String,
    key: Option<String>,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "GARCON_CURSOR_BINARY" => Some(self.path.clone()),
            "CURSOR_API_KEY" => self.key.clone(),
            _ => None,
        })
    }
}

struct Peer {
    root: tempfile::TempDir,
    binary: PathBuf,
}

impl Peer {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("cursor-agent.ts");
        garcon_cases::fixtures::write_executable(
            &binary,
            include_bytes!("../fixtures/cursor-peer.ts"),
            0o700,
        )
        .unwrap();
        Self { root, binary }
    }

    fn work(&self) -> String {
        self.root.path().to_string_lossy().into_owned()
    }

    fn environment(&self, key: Option<&str>) -> Rc<Environment> {
        Rc::new(Environment {
            path: self.binary.to_string_lossy().into_owned(),
            key: key.map(str::to_owned),
        })
    }

    fn frames(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.path().join("received.jsonl"))
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| garcon_js::json::from_str(line).unwrap())
            .collect()
    }

    fn params(&self, method: &str) -> Vec<Value> {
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
        let (send, events) = unbounded_channel();
        let runtime = AcpAgentRuntime::new(
            create_cursor_acp_policy(CursorConfig::new(self.environment(None)), None),
            AcpAgentRuntimeOptions {
                converter: Rc::new(CursorAcpEventConverter::default()),
                create_transport: None,
                logger: None,
                clock: Some(Rc::new(garcon_js::ManualClock::new(0))),
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                new_permission_id: Some(Rc::new(|| "occurrence-1".into())),
            },
        );
        (runtime, send, events)
    }

    fn integration(&self, key: Option<&str>) -> garcon_interface::integration::AgentIntegration {
        let mut host = conformance_host("cursor", self.root.path()).unwrap();
        host.environment = self.environment(key);
        CursorAgentIntegration.create(host)
    }

    fn request(
        &self,
        send: &UnboundedSender<AgentRuntimeEvent>,
        command: &str,
        run_id: &str,
    ) -> AcpExecutionRequest {
        let send = send.clone();
        AcpExecutionRequest {
            chat_id: "chat-1".into(),
            project_path: self.work(),
            model: "default".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            execution_admission: None,
            command: command.into(),
            images: None,
            env_overrides: BTreeMap::new(),
            operation: runtime_operation(
                run_id.into(),
                Rc::new(move |event| {
                    let _ = send.send(event);
                }),
            ),
        }
    }
}

async fn bounded(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(12), test).await.unwrap();
        })
        .await;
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
        agent_session_id: "cursor-session".into(),
        native_path: None,
    }
}

async fn wait_for_end(events: &mut UnboundedReceiver<AgentRuntimeEvent>) -> ProviderRunOutcome {
    loop {
        if let AgentRuntimeEvent::RunEnded { outcome, .. } = events.recv().await.unwrap() {
            return outcome;
        }
    }
}

#[tokio::test]
async fn integration_conforms_and_probes_status_and_catalog_through_the_cli() {
    bounded(async {
        let peer = Peer::new();
        let integration = peer.integration(None);
        run_agent_integration_conformance(AgentIntegrationConformanceOptions {
            integration_id: "cursor",
            api_version: 5,
            integration: &integration,
        })
        .await
        .unwrap();
        assert!(integration.project_path_updates.is_some() && integration.steering.is_none());
        assert!(
            integration.native_history_import.is_some()
                && integration.legacy_history_import.is_some()
        );
        let auth = integration.auth.as_ref().unwrap();
        assert!(auth.status(CancellationToken::new()).await.is_err());
        integration.lifecycle.start().await.unwrap();
        let status = auth.status(CancellationToken::new()).await.unwrap();
        assert!(status.authenticated);
        assert_eq!(status.label, "dev@example.test");
        assert_eq!(status.source, AgentAuthSource::Cli);
        std::fs::write(peer.root.path().join("bad-status"), "").unwrap();
        let status = auth.status(CancellationToken::new()).await.unwrap();
        assert_eq!(
            status.detail.as_deref(),
            Some("Cursor status output is not valid JSON.")
        );
        let auth = peer.integration(Some("synthetic-key")).auth.unwrap();
        assert_eq!(
            auth.status(CancellationToken::new()).await.unwrap().source,
            AgentAuthSource::Environment
        );
        let catalog = integration
            .catalog
            .snapshot(AgentCatalogRequest {
                strict: true,
                signal: CancellationToken::new(),
                require_native_discovery: None,
                timeout_ms: None,
                dispatch_deadline: None,
            })
            .await
            .unwrap();
        assert_eq!(
            catalog
                .models
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            ["gpt-5.5-extra-high", "auto"]
        );
        integration.lifecycle.stop().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn configures_the_selected_cursor_model_through_acp_config_options_before_prompting() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "  Go.  ", "one");
        request.model = "gpt-5.5-xhigh-fast".into();
        let session = runtime.start_session(start(request)).await.unwrap();
        assert_eq!(
            session.native_path.as_deref(),
            Some("!cursor-acp:cursor-session")
        );
        assert!(matches!(
            wait_for_end(&mut events).await,
            ProviderRunOutcome::Finished { .. }
        ));
        let params = peer.params("session/set_config_option");
        assert_eq!(
            params
                .iter()
                .map(|p| (
                    p["configId"].as_str().unwrap(),
                    p["value"].as_str().unwrap()
                ))
                .collect::<Vec<_>>(),
            [
                ("mode", "agent"),
                ("model", "gpt-5.5"),
                ("context", "1m"),
                ("reasoning", "extra-high"),
                ("fast", "true")
            ]
        );
        assert_eq!(
            peer.params("session/prompt")[0]["prompt"],
            json!([{"type":"text","text":"Go."}])
        );
        let frames = peer.frames();
        let prompt = frames
            .iter()
            .position(|frame| frame["method"] == "session/prompt")
            .unwrap();
        assert!(frames[prompt]["params"].get("config").is_none());
        assert!(
            frames
                .iter()
                .enumerate()
                .all(
                    |(index, frame)| frame["method"] != "session/set_config_option"
                        || index < prompt
                )
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn fails_before_prompting_when_cursor_reports_a_model_config_mismatch() {
    bounded(async {
        for (setting, detail) in [
            ("wrong-reasoning", "Cursor did not apply requested model gpt-5.5-extra-high. Expected reasoning=extra-high, got medium."),
            ("omit-reasoning", "Cursor model gpt-5.5-extra-high requires reasoning=extra-high, but Cursor only offered none, low, medium, high"),
        ] {
            let peer = Peer::new();
            let (runtime, send, mut events) = peer.runtime();
            let mut request = peer.request(&send, "Never sent.", "one");
            request.model = "gpt-5.5-extra-high".into();
            request.env_overrides.insert("GARCON_TEST_CURSOR_SETTING".into(), setting.into());
            assert_eq!(runtime.start_session(start(request)).await.err().unwrap().to_string(), detail);
            assert!(peer.params("session/prompt").is_empty());
            let event = events.recv().await.unwrap();
            let AgentRuntimeEvent::Rows { rows } = event else { panic!("expected configuration failure row") };
            assert!(rows.iter().any(|row| {
                let message = serde_json::to_value(&row.message).unwrap();
                message["type"] == "error" && message["content"].as_str().is_some_and(|message| message.contains(detail))
            }));
            runtime.shutdown().await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn stop_during_configuration_or_prompt_kills_the_process_without_cancel_rpc() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "Never Sent.", "one");
        request
            .env_overrides
            .insert("GARCON_TEST_CURSOR_SETTING".into(), "hold-config".into());
        let launching = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move { runtime.start_session(start(request)).await }
        });
        while peer.params("session/set_config_option").is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        assert!(runtime.abort("cursor-session"));
        assert!(launching.await.unwrap().is_err());
        assert!(peer.params("session/prompt").is_empty());

        runtime
            .start_session(start(peer.request(&send, "hold", "two")))
            .await
            .unwrap();
        assert!(runtime.abort("cursor-session"));
        assert!(!runtime.is_running("cursor-session"));
        runtime
            .run_turn(resume(peer.request(&send, "Next.", "three")))
            .await
            .unwrap();
        assert_eq!(peer.params("initialize").len(), 3);
        assert_eq!(peer.params("session/load").len(), 1);
        assert!(peer.params("session/cancel").is_empty());
        assert_eq!(
            peer.params("session/prompt").last().unwrap()["prompt"],
            json!([{"type":"text","text":"Next."}])
        );
        assert!(matches!(
            wait_for_end(&mut events).await,
            ProviderRunOutcome::Finished { .. }
        ));
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn keeps_question_identity_and_project_path_busy_until_the_answered_turn_settles() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        runtime.start_session(start(peer.request(&send, "question", "one"))).await.unwrap();
        let path_change = || AcpProjectPathUpdateRequest {
            chat_id: "chat-1".into(), agent_session_id: Some("cursor-session".into()), previous_project_path: peer.work(),
            next_project_path: peer.work(), native_path: None,
        };
        let mismatch = runtime.prepare_project_path_update(AcpProjectPathUpdateRequest {
            chat_id: "other-chat".into(),
            ..path_change()
        }).await.unwrap_err();
        assert_eq!(mismatch.downcast_ref::<AgentIntegrationError>().unwrap().code, Code::SESSION_BUSY);
        assert_eq!(mismatch.to_string(), "Chat ID mismatch");
        let error = runtime.prepare_project_path_update(path_change()).await.unwrap_err();
        assert_eq!(error.downcast_ref::<AgentIntegrationError>().unwrap().code, Code::SESSION_BUSY);
        assert_eq!(error.to_string(), "Session cursor-session is already running");
        let decision = loop {
            if let AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested { requested_tool, .. }),
                decision: Some(decision), ..
            } = events.recv().await.unwrap() {
                assert_eq!(requested_tool.tool_id(), "call-1");
                break decision;
            }
        };
        let answer = json!({"type":"ask-user-question-response","outcome":"answered","answers":[{"questionId":"question-1","selectedOptionIds":["answer-1"]}]});
        decision.respond(PermissionDecisionPayload { allow: true, always_allow: None, response: Some(PermissionDecisionResponse::Provider(answer.into())) }).await.unwrap();
        wait_for_end(&mut events).await;
        let response = peer.frames().into_iter().find(|frame| frame["id"] == "permission-1").unwrap();
        assert_eq!(response["result"], json!({"outcome":{"outcome":"answered","answers":[{"questionId":"question-1","selectedOptionIds":["answer-1"]}]}}));
        runtime.prepare_project_path_update(path_change()).await.unwrap();
        runtime.shutdown().await.unwrap();
    }).await;
}

struct CancelledAdmission(CancellationToken, &'static str);

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for CancelledAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }
    fn abort_reason(&self) -> Option<String> {
        self.0.is_cancelled().then(|| self.1.into())
    }
    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("cancelled admission must not be activated")
    }
}

#[tokio::test]
async fn emits_cursor_create_plan_requests_and_can_reject_them() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        runtime.start_session(start(peer.request(&send, "plan", "plan"))).await.unwrap();
        let decision = loop {
            if let AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested { requested_tool, .. }),
                decision: Some(decision), ..
            } = events.recv().await.unwrap() {
                let row = serde_json::to_value(requested_tool).unwrap();
                assert_eq!(row["type"], "cursor-create-plan-tool-use");
                assert_eq!(row["plan"], "Synthetic plan.");
                break decision;
            }
        };
        decision.respond(PermissionDecisionPayload {
            allow: false, always_allow: None, response: None,
        }).await.unwrap();
        assert!(matches!(wait_for_end(&mut events).await, ProviderRunOutcome::Finished { .. }));
        let result = peer.frames().into_iter().find(|frame| frame["id"] == "permission-1").unwrap();
        assert_eq!(result["result"], json!({"outcome":{"outcome":"rejected","reason":"User rejected plan"}}));
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn auto_approves_standard_acp_permission_requests_in_manual_bypass_without_emitting_a_row() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "permission", "bypass");
        request.permission_mode = PermissionMode::ManualBypass;
        runtime.start_session(start(request)).await.unwrap();
        loop {
            match events.recv().await.unwrap() {
                AgentRuntimeEvent::Permission {
                    lifecycle: AgentProviderPermissionLifecycle::Requested(_),
                    ..
                } => {
                    panic!("an automatic permission must not reach the controller");
                }
                AgentRuntimeEvent::RunEnded { outcome, .. } => {
                    assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
                    break;
                }
                _ => (),
            }
        }
        let response = peer
            .frames()
            .into_iter()
            .find(|frame| frame["id"] == "permission-1")
            .unwrap();
        assert_eq!(
            response["result"],
            json!({"outcome":{"outcome":"selected","optionId":"yes"}})
        );
        assert_eq!(
            peer.frames()
                .iter()
                .filter(|frame| frame["id"] == "permission-1")
                .count(),
            1
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn rejects_permissions_in_noninteractive_cursor_single_query_mode_without_hanging() {
    bounded(async {
        let peer = Peer::new();
        let integration = peer.integration(None);
        let query = integration.single_query.unwrap();
        let request = |input: &str| AgentSingleQueryRequest {
            prompt: input.into(),
            model: "gpt-5.5-extra-high".into(),
            thinking_mode: ThinkingMode::None,
            timeout_ms: None,
            endpoint: None,
            signal: Default::default(),
            settings: AgentSettingsEnvelope {
                owner_id: "cursor".into(),
                schema_version: 1,
                values: json!({}).into(),
            },
        };
        assert_eq!(
            query.run(request("question")).await.unwrap(),
            "Answered: skipped"
        );
        assert_eq!(
            query.run(request("plan")).await.unwrap(),
            "Answered: rejected"
        );
        assert_eq!(
            query.run(request("permission")).await.unwrap(),
            "Answered: no"
        );
        let options = peer.params("session/set_config_option");
        assert_eq!(options.len(), 15);
        for chunk in options.as_chunks::<5>().0 {
            assert_eq!(
                chunk
                    .iter()
                    .map(|param| (
                        param["configId"].as_str().unwrap(),
                        param["value"].as_str().unwrap()
                    ))
                    .collect::<Vec<_>>(),
                [
                    ("mode", "ask"),
                    ("model", "gpt-5.5"),
                    ("context", "1m"),
                    ("reasoning", "extra-high"),
                    ("fast", "false")
                ]
            );
        }
        let prompts = peer.params("session/prompt");
        assert_eq!(prompts.len(), 3);
        assert!(prompts.iter().all(|params| params.get("config").is_none()));
        let responses: Vec<_> = peer
            .frames()
            .into_iter()
            .filter(|frame| frame["id"] == "permission-1")
            .map(|frame| frame["result"].clone())
            .collect();
        assert_eq!(
            responses[2],
            json!({"outcome":{"outcome":"selected","optionId":"no"}})
        );
    })
    .await;
}

#[tokio::test]
async fn rejects_explicit_generic_one_shot_effort_before_opening_acp_transport() {
    bounded(async {
        let peer = Peer::new();
        let query = peer.integration(None).single_query.unwrap();
        let error = query
            .run(AgentSingleQueryRequest {
                prompt: "hello".into(),
                model: "default".into(),
                thinking_mode: ThinkingMode::Max,
                timeout_ms: None,
                endpoint: None,
                signal: Default::default(),
                settings: AgentSettingsEnvelope {
                    owner_id: "cursor".into(),
                    schema_version: 1,
                    values: json!({}).into(),
                },
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            Code::OPERATION_UNSUPPORTED
        );
        assert_eq!(
            error.to_string(),
            "cursor does not support explicit one-shot effort max."
        );
        assert!(peer.frames().is_empty());
    })
    .await;
}

#[tokio::test]
async fn cli_discovery_outputs_match_bun_against_the_same_real_process() {
    use garcon_interface::host::AgentLogger;
    use garcon_js::json::Opaque;
    use indexmap::IndexMap;
    use std::cell::RefCell;
    type Fields = IndexMap<String, Opaque>;

    #[derive(Default)]
    struct Warnings(RefCell<Vec<String>>);

    impl AgentLogger for Warnings {
        fn debug(&self, _: &str, _: Option<&Fields>) {}
        fn info(&self, _: &str, _: Option<&Fields>) {}
        fn error(&self, _: &str, _: Option<&Fields>) {}
        fn warn(&self, _: &str, fields: Option<&Fields>) {
            if let Some(error) = fields
                .and_then(|fields| fields.get("error"))
                .and_then(|error| error.as_str())
            {
                self.0.borrow_mut().push(error.into());
            }
        }
    }

    bounded(async {
        let peer = Peer::new();
        for failing in [false, true] {
            if failing {
                for marker in ["bad-status", "bad-models"] {
                    std::fs::write(peer.root.path().join(marker), "").unwrap();
                }
            }
            let oracle = tokio::process::Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/discovery-wire.ts"
                ))
                .arg(&peer.binary)
                .kill_on_drop(true)
                .output()
                .await
                .unwrap();
            assert!(
                oracle.status.success(),
                "{}",
                String::from_utf8_lossy(&oracle.stderr)
            );
            let config = CursorConfig::new(peer.environment(None));
            let warnings = Warnings::default();
            let auth = garcon_agent_cursor::cursor_auth::get_cursor_auth_status(&config)
                .await
                .unwrap();
            let models =
                garcon_agent_cursor::cursor_models::get_cursor_models(&config, &warnings).await;
            let actual = json!({"auth":auth,"models":models,"warnings":warnings.0.into_inner()});
            assert_eq!(
                serde_json::to_string(&actual).unwrap(),
                String::from_utf8(oracle.stdout).unwrap().trim_end()
            );
        }
    })
    .await;
}

#[tokio::test]
async fn matches_bun_runtime_rows_and_outcomes_when_reconnecting_and_loading_a_native_session() {
    bounded(async {
        let peer = Peer::new();
        let oracle = tokio::process::Command::new("bun")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/runtime-wire.ts"))
            .arg(&peer.binary).arg(peer.root.path()).kill_on_drop(true).output().await.unwrap();
        assert!(oracle.status.success(), "{}", String::from_utf8_lossy(&oracle.stderr));
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "First.", "first");
        request.model = "gpt-5.5-xhigh-fast".into();
        let session = runtime.start_session(start(request)).await.unwrap();
        let mut output = vec![];
        for run_id in ["first", "second"] {
            if run_id == "second" {
                runtime.release_session("chat-1", Some("cursor-session"));
                runtime.run_turn(resume(peer.request(&send, "Second.", run_id))).await.unwrap();
            }
            loop {
                match events.recv().await.unwrap() {
                    AgentRuntimeEvent::Rows { rows } => output.extend(rows.into_iter().map(|row| {
                        let mut value = serde_json::to_value(row.message).unwrap();
                        value.as_object_mut().unwrap().shift_remove("timestamp");
                        value
                    })),
                    AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response }, .. } => {
                        output.push(json!({"runId":run_id,"outcome":"finished","finalResponse":final_response}));
                        break;
                    }
                    AgentRuntimeEvent::RunEnded { .. } => panic!("unexpected failed run"),
                    _ => (),
                }
            }
        }
        let expected = String::from_utf8(oracle.stdout).unwrap();
        let actual = json!({"session":{"agentSessionId":session.agent_session_id,"nativePath":session.native_path},"output":output});
        assert_eq!(serde_json::to_string(&actual).unwrap(), expected.trim_end());
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn one_time_edit_grants_apply_under_accept_edits_but_command_permissions_are_interactive() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "edit-permission", "edit");
        request.permission_mode = PermissionMode::AcceptEdits;
        runtime.start_session(start(request)).await.unwrap();
        loop {
            match events.recv().await.unwrap() {
                AgentRuntimeEvent::Permission {
                    decision: Some(_), ..
                } => panic!("edit was not automatically approved"),
                AgentRuntimeEvent::RunEnded { outcome, .. } => {
                    assert!(matches!(outcome, ProviderRunOutcome::Finished { .. }));
                    break;
                }
                _ => (),
            }
        }
        assert_eq!(
            peer.frames()
                .into_iter()
                .find(|frame| frame["id"] == "permission-1")
                .unwrap()["result"],
            json!({"outcome":{"outcome":"selected","optionId":"yes"}})
        );

        let mut request = peer.request(&send, "permission", "command");
        request.permission_mode = PermissionMode::AcceptEdits;
        let running = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move { runtime.run_turn(resume(request)).await }
        });
        let decision = loop {
            if let AgentRuntimeEvent::Permission {
                decision: Some(decision),
                ..
            } = events.recv().await.unwrap()
            {
                break decision;
            }
        };
        decision
            .respond(PermissionDecisionPayload {
                allow: false,
                always_allow: None,
                response: None,
            })
            .await
            .unwrap();
        running.await.unwrap().unwrap();
        assert_eq!(
            peer.frames()
                .into_iter()
                .rfind(|frame| frame["id"] == "permission-1")
                .unwrap()["result"],
            json!({"outcome":{"outcome":"selected","optionId":"no"}})
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn honors_a_downgrade_during_cursor_load_only_an_edit_offering_a_one_time_grant_runs_automatically()
 {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, mut events) = peer.runtime();
        let mut request = peer.request(&send, "resume-permissions", "run-1");
        request.model.clear();
        request.permission_mode = PermissionMode::ManualBypass;
        request.env_overrides.insert("GARCON_TEST_CURSOR_SETTING".into(), "hold-load".into());
        let turn = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move { runtime.run_turn(resume(request)).await }
        });
        while peer.params("session/load").is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        runtime.update_session_settings("cursor-session", AcpSessionSettingsPatch {
            permission_mode: Some(PermissionMode::AcceptEdits),
            ..Default::default()
        });
        std::fs::write(peer.root.path().join("release-load"), "").unwrap();

        let answers = loop {
            let answers: Vec<_> = peer.frames().into_iter().filter(|frame| {
                matches!(frame["id"].as_str(), Some("edit-once" | "command" | "persistent-edit" | "persistent-command"))
            }).map(|frame| json!([frame["id"], frame["result"]])).collect();
            if answers.len() >= 3 {
                break answers;
            }
            sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(answers, [
            json!(["edit-once", {"outcome": {"outcome": "selected", "optionId": "once"}}]),
            json!(["persistent-edit", {"outcome": {"outcome": "cancelled"}}]),
            json!(["persistent-command", {"outcome": {"outcome": "cancelled"}}]),
        ]);

        let decision = loop {
            if let AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(AgentRequestedPermission::Requested { requested_tool, .. }),
                decision: Some(decision), ..
            } = events.recv().await.unwrap() {
                assert_eq!(requested_tool.tool_id(), "command");
                break decision;
            }
        };
        decision.respond(PermissionDecisionPayload {
            allow: false,
            always_allow: None,
            response: None,
        }).await.unwrap();
        turn.await.unwrap().unwrap();
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, AgentRuntimeEvent::Permission {
                lifecycle: AgentProviderPermissionLifecycle::Requested(_), ..
            }));
        }
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn rejects_image_input_before_spawning_the_cli() {
    bounded(async {
        let peer = Peer::new();
        let (runtime, send, _) = peer.runtime();
        let mut request = peer.request(&send, "Image.", "one");
        request.images = Some(vec![AgentAttachment {
            kind: AgentAttachmentKind::Image,
            name: None,
            mime_type: "image/png".into(),
            data: "data:image/png;base64,YQ==".into(),
        }]);
        assert_eq!(
            runtime
                .start_session(start(request))
                .await
                .err()
                .unwrap()
                .to_string(),
            "Cursor ACP does not currently support image attachments in Garcon."
        );
        assert!(peer.frames().is_empty());
        runtime.shutdown().await.unwrap();
    })
    .await;
}
