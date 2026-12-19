mod cli;
mod config;
mod converter;
mod models;
mod native;
mod policy;
mod status;
mod steering;
mod tools;

use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_acp::{
    agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
    execution::AcpExecution,
};
use garcon_agents_common::{
    execution::{
        control_adapters::{RuntimeSteering, create_agent_steering},
        producer_adapter::create_agent_producer_adapter,
        runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget},
    },
    lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
    logging::scoped_agent_logger::create_scoped_agent_logger,
    native_session::path_native_session::PathNativeSessionCodec,
};
use garcon_contract::{
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    chat_modes::PermissionMode,
};
use garcon_interface::{
    host::{AgentHost, AgentScopedStorage},
    integration::{AgentIntegration, AgentIntegrationDefinition},
    resources::ExecutorResult,
    services::AgentSteerResult,
    versioned_settings::VersionedSettings,
};
use serde_json::json;

use crate::{
    config::{FX_AGENT_ID, FX_BINARY_VARIABLE, FxConfig},
    converter::FxAcpEventConverter,
    models::{FX_THINKING_MODES, create_fx_catalog},
    policy::{FxSessionConfiguration, create_fx_acp_policy},
    status::{FxAuth, FxProbes},
};

#[derive(Clone)]
struct FxNativeContext {
    probes: Rc<FxProbes>,
    runtime: AcpAgentRuntime,
    storage: Rc<dyn AgentScopedStorage>,
}

fn fx_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: FX_AGENT_ID.into(),
        label: "Vercel fx".into(),
        icon: None,
        supported_permission_modes: vec![PermissionMode::Default],
        supported_thinking_modes: FX_THINKING_MODES.to_vec(),
        supports_images: false,
        supports_project_path_update: false,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: vec![],
        configuration: vec![AgentConfigurationDescriptor {
            key: FX_BINARY_VARIABLE.into(),
            source: AgentConfigurationSource::Environment,
            description: "Vercel fx coding-agent CLI (fx) binary.".into(),
        }],
    }
}

pub struct FxAgentIntegration;

impl AgentIntegrationDefinition for FxAgentIntegration {
    fn integration_id(&self) -> &str {
        FX_AGENT_ID
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let logger = create_scoped_agent_logger(host.logger.clone(), FX_AGENT_ID);
        let mut config = FxConfig::new(host.environment);
        config.proxy = host.proxy;
        let probes = Rc::new(FxProbes::new(config));
        let runtime = AcpAgentRuntime::new(
            create_fx_acp_policy(Rc::clone(&probes)),
            AcpAgentRuntimeOptions {
                converter: Rc::new(FxAcpEventConverter::default()),
                logger: Some(logger.clone()),
                create_transport: None,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: None,
                new_permission_id: None,
            },
        );
        probes.attach(runtime.shutdown_scope());
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: FX_AGENT_ID.into(),
                schema_version: 1,
                values: json!({}).into(),
            },
            vec![],
            None,
        ));
        let execution = Rc::new(AcpExecution {
            runtime: runtime.clone(),
            native_sessions: Rc::new(PathNativeSessionCodec::new(FX_AGENT_ID)),
        });
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let producer =
            create_agent_producer_adapter(execution, host.logger, host.scope, new_id.clone());
        let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
            start: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    let runtime = runtime.clone();
                    Box::pin(async move {
                        runtime.start_purge_timer();
                        Ok(())
                    })
                }
            })),
            stop: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    let runtime = runtime.clone();
                    Box::pin(async move { runtime.shutdown().await.map_err(Into::into) })
                }
            })),
        });
        let context = FxNativeContext {
            probes: Rc::clone(&probes),
            runtime: runtime.clone(),
            storage: host.storage,
        };
        let session_configuration = Rc::new(FxSessionConfiguration);
        AgentIntegration {
            descriptor: fx_descriptor(),
            literal_execution: None,
            attachments: None,
            execution: producer.clone(),
            producers: producer.clone(),
            permissions: producer.clone(),
            catalog: Rc::new(create_fx_catalog(Rc::clone(&probes), logger)),
            settings,
            lifecycle: Rc::new(lifecycle),
            readiness: None,
            auth: Some(Rc::new(FxAuth(probes))),
            commands: None,
            compaction: None,
            forking: None,
            steering: Some(create_agent_steering(
                producer,
                Rc::new(Steering(runtime.clone())),
                new_id,
            )),
            endpoints: None,
            single_query: None,
            native_history_import: Some(native::create_history_import(context)),
            native_availability: None,
            native_activity: None,
            native_sessions: Some(native::create_native_sessions(runtime)),
            configuration_validation: Some(session_configuration.clone()),
            session_configuration: Some(session_configuration),
            project_path_updates: None,
            usage_history: None,
            cli_updates: None,
        }
    }
}

struct Steering(AcpAgentRuntime);

#[async_trait(?Send)]
impl RuntimeSteering for Steering {
    fn capture_target(&self, id: &str) -> Option<RuntimeSteerTarget> {
        self.0.capture_steer_target(id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        self.0.steer(request).await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        time::Duration,
    };

    use garcon_agents_acp::{
        agent_runtime::AcpSessionRelease,
        testing::{FakeAcpControl, FakeAcpProcess},
        transport::{AcpSignal, AcpTransport, AcpTransportOptions},
    };
    use garcon_agents_common::execution::producer_adapter::AgentProducerAdapter;
    use garcon_base::subscription::Subscription;
    use garcon_contract::{
        chat_command_contracts::PermissionDecisionPayload, chat_types::ChatMessage,
    };
    use garcon_interface::{
        errors::{AgentIntegrationError, AgentIntegrationErrorCode},
        execution::{
            AgentConfigurationValidation, AgentExecution, AgentExecutionHandle,
            AgentExecutionStartRequest, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
            AgentSessionConfigurationUpdates,
        },
        native_history::{
            AgentHistoryImportRequest, AgentNativeSessionReleaseReason,
            AgentNativeSessionReleaseRequest,
        },
        producer::{
            AgentPermissionRespondRequest, AgentPermissions, AgentProducerBindRequest,
            AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
            AgentProducerPermission, AgentProducers, AgentRunOutcome,
        },
        resources::AgentResourceScope,
    };
    use garcon_js::ManualClock;
    use garcon_test_doubles::{SilentLogger, TestEnvironment};
    use serde_json::Value;
    use tokio::{task::LocalSet, time::timeout};

    use super::*;

    #[test]
    fn offers_only_the_modes_fx_backs_with_matching_semantics() {
        let descriptor = fx_descriptor();
        assert_eq!(descriptor.id, FX_AGENT_ID);
        assert_eq!(descriptor.label, "Vercel fx");
        assert_eq!(
            descriptor.supported_permission_modes,
            [PermissionMode::Default]
        );
        assert_eq!(
            descriptor
                .supported_thinking_modes
                .iter()
                .map(|mode| mode.as_str())
                .collect::<Vec<_>>(),
            ["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert!(!descriptor.supports_images);
        assert!(!descriptor.supports_project_path_update);
        assert!(descriptor.supported_endpoint_protocols.is_empty());
        assert_eq!(
            descriptor
                .configuration
                .iter()
                .map(|entry| (entry.key.as_str(), entry.source))
                .collect::<Vec<_>>(),
            [(FX_BINARY_VARIABLE, AgentConfigurationSource::Environment)]
        );
    }

    struct ProducerFixture {
        adapter: Rc<AgentProducerAdapter>,
        runtime: AcpAgentRuntime,
        peer: FakeAcpControl,
        source: AgentExecutionStartRequest,
        handle: AgentExecutionHandle,
        events: Rc<RefCell<Vec<AgentProducerNotification>>>,
        _subscription: Subscription,
    }

    fn ids() -> Rc<dyn Fn() -> String> {
        let next = Rc::new(Cell::new(0));
        Rc::new(move || {
            next.set(next.get() + 1);
            format!("synthetic-id-{}", next.get())
        })
    }

    fn config_options(effort: &str) -> Value {
        json!([
            {"id": "model", "currentValue": "synthetic/model", "options": [{"value": "synthetic/model"}]},
            {"id": "mode", "currentValue": "ask", "options": [{"value": "ask", "_meta": {"fx": {"permissionMode": "ask"}}}]},
            {"id": "effort", "currentValue": effort, "options": [{"value": "auto"}, {"value": "high"}]}
        ])
    }

    async fn peer_request(peer: &FakeAcpControl, index: usize) -> Value {
        loop {
            if let Some(line) = peer.written().get(index) {
                return garcon_js::json::from_str(line).unwrap();
            }
            tokio::task::yield_now().await;
        }
    }

    fn peer_response(peer: &FakeAcpControl, request: &Value, result: Value) {
        peer.write_stdout_line(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
    }

    fn prompt_request(peer: &FakeAcpControl) -> Value {
        peer.written()
            .iter()
            .map(|line| garcon_js::json::from_str(line).unwrap())
            .find(|request: &Value| request["method"] == "session/prompt")
            .unwrap()
    }

    async fn producer_fixture(initial_effort: &str) -> ProducerFixture {
        let (process, peer) = FakeAcpProcess::create();
        let process = Rc::new(RefCell::new(Some(process)));
        let probes = Rc::new(FxProbes::new(FxConfig::new(Rc::new(
            TestEnvironment::default(),
        ))));
        let mut policy = create_fx_acp_policy(probes);
        policy.command = Rc::new(|| Box::pin(std::future::ready(Ok("synthetic-fx".into()))));
        let runtime = AcpAgentRuntime::new(
            policy,
            AcpAgentRuntimeOptions {
                converter: Rc::new(FxAcpEventConverter::default()),
                logger: None,
                create_transport: Some(Rc::new(move || {
                    let process = process.clone();
                    AcpTransport::new(AcpTransportOptions {
                        spawn: Some(Rc::new(move |_| {
                            process
                                .borrow_mut()
                                .take()
                                .ok_or_else(|| "unexpected second spawn".into())
                        })),
                        ..Default::default()
                    })
                })),
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: Some(Rc::new(ManualClock::new(0))),
                new_permission_id: Some(ids()),
            },
        );
        let scope = AgentResourceScope {
            executor_id: "local".into(),
            instance_id: "synthetic-instance".into(),
            integration_id: FX_AGENT_ID.into(),
        };
        let execution = Rc::new(AcpExecution {
            runtime: runtime.clone(),
            native_sessions: Rc::new(PathNativeSessionCodec::new(FX_AGENT_ID)),
        });
        let adapter = create_agent_producer_adapter(execution, Rc::new(SilentLogger), scope, ids());
        let source: AgentExecutionStartRequest = garcon_js::json::from_str(r#"{
            "chatId":"synthetic-chat","projectPath":"/synthetic/project","model":"default",
            "permissionMode":"default","thinkingMode":"none",
            "settings":{"ownerId":"fx","schemaVersion":1,"values":{}},
            "endpoint":null,"runId":"synthetic-run",
            "producerBinding":{"executorId":"local","instanceId":"synthetic-instance","integrationId":"fx","kind":"producer","id":"synthetic-binding"},
            "prompt":"Synthetic prompt","attachments":[],"carriedContext":null
        }"#)
        .unwrap();
        adapter
            .bind(
                AgentProducerBindRequest {
                    chat_id: source.context.chat_id.clone(),
                    binding: source.context.producer_binding.clone(),
                },
                None,
            )
            .await
            .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let subscription = adapter.subscribe(Rc::new({
            let events = events.clone();
            move |notification| {
                events.borrow_mut().push(notification);
                Ok(())
            }
        }));
        let starting = tokio::task::spawn_local({
            let adapter = adapter.clone();
            let source = source.clone();
            async move { adapter.start(source, None).await }
        });
        let initialize = peer_request(&peer, 0).await;
        assert_eq!(initialize["method"], "initialize");
        peer_response(
            &peer,
            &initialize,
            json!({
                "protocolVersion": 1,
                "agentCapabilities": {"_meta": {"fx": {"steering": true, "historyPages": true}}},
                "agentInfo": {"name": "fx", "version": "0.0.20"},
                "authMethods": []
            }),
        );
        assert_eq!(
            peer_request(&peer, 1).await["method"],
            "notifications/initialized"
        );
        let new_session = peer_request(&peer, 2).await;
        assert_eq!(new_session["method"], "session/new");
        peer_response(
            &peer,
            &new_session,
            json!({"sessionId": "native-1", "configOptions": config_options(initial_effort)}),
        );
        let mut index = 3;
        loop {
            let request = peer_request(&peer, index).await;
            match request["method"].as_str().unwrap() {
                "session/set_config_option" => {
                    assert_eq!(request["params"]["configId"], "effort");
                    assert_eq!(request["params"]["value"], "auto");
                    peer_response(
                        &peer,
                        &request,
                        json!({"configOptions": config_options("auto")}),
                    );
                    index += 1;
                }
                "session/prompt" => break,
                method => panic!("unexpected fx request {method}"),
            }
        }
        let handle = starting.await.unwrap().unwrap();
        ProducerFixture {
            adapter,
            runtime,
            peer,
            source,
            handle,
            events,
            _subscription: subscription,
        }
    }

    async fn run_outcome(fixture: &ProducerFixture) -> AgentRunOutcome {
        loop {
            if let Some(outcome) = fixture.events.borrow().iter().find_map(|notification| {
                let AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    outcome,
                    ..
                }) = &notification.event
                else {
                    return None;
                };
                Some(outcome.clone())
            }) {
                return outcome;
            }
            tokio::task::yield_now().await;
        }
    }

    async fn permission_response(
        fixture: &ProducerFixture,
        index: usize,
    ) -> AgentPermissionRespondRequest {
        loop {
            let responses: Vec<_> = fixture
                .events
                .borrow()
                .iter()
                .filter_map(|notification| {
                    let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission {
                        permission: AgentProducerPermission::Requested { decision, .. },
                        ..
                    }) = &notification.event
                    else {
                        return None;
                    };
                    Some(AgentPermissionRespondRequest {
                        response: decision.response.clone(),
                        decision: PermissionDecisionPayload {
                            allow: true,
                            always_allow: None,
                            response: None,
                        },
                    })
                })
                .collect();
            if let Some(response) = responses.get(index) {
                return response.clone();
            }
            tokio::task::yield_now().await;
        }
    }

    fn rows(fixture: &ProducerFixture) -> Vec<ChatMessage> {
        fixture
            .events
            .borrow()
            .iter()
            .flat_map(|notification| {
                let AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                    rows, ..
                }) = &notification.event
                else {
                    return Vec::new();
                };
                rows.iter().map(|row| row.message.clone()).collect()
            })
            .collect()
    }

    fn request_permission(peer: &FakeAcpControl, id: &str, tool_id: &str) {
        peer.write_stdout_line(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": "native-1",
                "toolCall": {"toolCallId": tool_id, "title": "Synthetic permission", "kind": "execute"},
                "options": [{"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]
            }
        }));
    }

    #[tokio::test]
    async fn refusals_and_limits_fail_after_preserving_partial_rows() {
        LocalSet::new()
            .run_until(timeout(Duration::from_secs(10), async {
                for (reason, message) in [
                    ("refusal", "Vercel fx refused the prompt."),
                    (
                        "max_tokens",
                        "Vercel fx stopped after reaching the model output-token limit.",
                    ),
                    (
                        "max_turn_requests",
                        "Vercel fx stopped after reaching the model turn limit.",
                    ),
                ] {
                    let fixture = producer_fixture("auto").await;
                    fixture.peer.write_stdout_line(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "native-1",
                            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Partial synthetic answer"}}
                        }
                    }));
                    let prompt = prompt_request(&fixture.peer);
                    peer_response(&fixture.peer, &prompt, json!({"stopReason": reason}));
                    let AgentRunOutcome::Failed { error: Some(error) } = run_outcome(&fixture).await
                    else {
                        panic!("{reason} must fail")
                    };
                    assert_eq!(error.message.as_deref(), Some(message));
                    let rows = rows(&fixture);
                    assert!(rows.iter().any(|row| matches!(
                        row,
                        ChatMessage::Assistant(answer) if answer.content == "Partial synthetic answer"
                    )));
                    assert!(rows.iter().any(|row| matches!(
                        row,
                        ChatMessage::Error(error) if error.content == message
                    )));
                    fixture.runtime.shutdown().await.unwrap();
                }
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn native_release_terminates_and_detaches_the_idle_session() {
        LocalSet::new()
            .run_until(timeout(Duration::from_secs(10), async {
                for reason in [
                    AgentNativeSessionReleaseReason::Deleted,
                    AgentNativeSessionReleaseReason::Transferred,
                ] {
                    let fixture = producer_fixture("auto").await;
                    let prompt = prompt_request(&fixture.peer);
                    peer_response(&fixture.peer, &prompt, json!({"stopReason":"end_turn"}));
                    run_outcome(&fixture).await;
                    assert!(fixture.peer.kills().is_empty());
                    let sessions = native::create_native_sessions(fixture.runtime.clone());
                    let signal = tokio_util::sync::CancellationToken::new();
                    sessions
                        .release(AgentNativeSessionReleaseRequest {
                            request: AgentHistoryImportRequest {
                                chat: native::fixtures::chat(None, Some("native-1")),
                                signal: signal.clone(),
                            },
                            reason,
                        })
                        .await
                        .unwrap();
                    assert_eq!(fixture.peer.kills(), [AcpSignal::Sigterm]);
                    assert_eq!(
                        fixture
                            .runtime
                            .release_idle_session("synthetic-chat", "native-1", &signal)
                            .await
                            .unwrap(),
                        AcpSessionRelease::NotHeld
                    );
                    fixture.runtime.shutdown().await.unwrap();
                }
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cooperative_cancel_does_not_publish_a_terminal_failure() {
        LocalSet::new()
            .run_until(timeout(Duration::from_secs(10), async {
                let fixture = producer_fixture("auto").await;
                assert!(
                    fixture
                        .adapter
                        .abort(fixture.handle.clone(), None)
                        .await
                        .unwrap()
                );
                let prompt = prompt_request(&fixture.peer);
                peer_response(&fixture.peer, &prompt, json!({"stopReason": "cancelled"}));
                while fixture.runtime.is_running("native-1") {
                    tokio::task::yield_now().await;
                }
                assert!(fixture.events.borrow().iter().all(|notification| !matches!(
                    &notification.event,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                        outcome: AgentRunOutcome::Failed { .. },
                        ..
                    })
                )));
                assert!(!rows(&fixture).iter().any(|row| matches!(
                    row,
                    ChatMessage::Error(error) if error.content.contains("terminal stop reason")
                )));
                fixture.runtime.shutdown().await.unwrap();
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn default_effort_is_restored_and_mode_refusals_keep_permissions_interactive() {
        LocalSet::new()
            .run_until(timeout(Duration::from_secs(10), async {
                let fixture = producer_fixture("high").await;
                request_permission(&fixture.peer, "permission-1", "call-1");
                let first = permission_response(&fixture, 0).await;
                let configuration = AgentSessionConfiguration {
                    model: fixture.source.context.model.clone(),
                    permission_mode: PermissionMode::BypassPermissions,
                    thinking_mode: fixture.source.context.thinking_mode,
                    settings: fixture.source.context.settings.clone(),
                    endpoint: fixture.source.context.endpoint.clone(),
                };
                let validator = FxSessionConfiguration;
                let error = validator
                    .validate(configuration.clone(), None)
                    .await
                    .unwrap_err();
                assert_eq!(
                    error
                        .downcast_ref::<AgentIntegrationError>()
                        .map(|error| error.code),
                    Some(AgentIntegrationErrorCode::OPERATION_UNSUPPORTED)
                );
                let error = validator
                    .apply(
                        "native-1",
                        AgentSessionConfigurationUpdate {
                            configuration: configuration.clone(),
                            permission_mode_explicit: true,
                        },
                        AgentSessionConfiguration {
                            permission_mode: PermissionMode::Default,
                            ..configuration
                        },
                        None,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    error
                        .downcast_ref::<AgentIntegrationError>()
                        .map(|error| error.code),
                    Some(AgentIntegrationErrorCode::OPERATION_UNSUPPORTED)
                );
                fixture.adapter.respond(first, None).await.unwrap();
                request_permission(&fixture.peer, "permission-2", "call-2");
                let second = permission_response(&fixture, 1).await;
                fixture.adapter.respond(second, None).await.unwrap();
                let prompt = prompt_request(&fixture.peer);
                peer_response(&fixture.peer, &prompt, json!({"stopReason": "end_turn"}));
                assert!(matches!(
                    run_outcome(&fixture).await,
                    AgentRunOutcome::Finished { .. }
                ));
                fixture.runtime.shutdown().await.unwrap();
            }))
            .await
            .unwrap();
    }
}
