use std::{error::Error, rc::Rc};

use async_trait::async_trait;

use garcon_agents_acp::{
    config_options::{config_option_choices, config_option_value, find_config_option},
    policy::{
        AcpAgentPolicy, AcpPrompt, AcpResumeStrategy, AcpSessionConfigurationContext,
        AcpSessionStatePatch, AcpTerminalStatus, explicit_acp_model,
    },
    runtime_types::AcpExecutionRequest,
};
use garcon_agents_common::chats::artificial_native_path::create_artificial_native_path;
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode as Code,
    execution::{
        AgentConfigurationValidation, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::trim;
use serde_json::{Value, json};

use crate::config::{FX_AGENT_ID, acp_args, child_environment, integration_error};
use crate::status::{FxProbes, parse_fx_version};

const ASK_PERMISSION_MODE: &str = "ask";
const FX_AGENT_NAME: &str = "fx";
const MODE_OPTION: &str = "mode";
const MODEL_OPTION: &str = "model";
const EFFORT_OPTION: &str = "effort";
const UNNAMED_MODEL: &str = "the current model";

struct FxTerminalStatus;

impl AcpTerminalStatus for FxTerminalStatus {
    fn failure_reason(&self, result: &Value) -> Option<String> {
        let reason = match result.get("stopReason").and_then(Value::as_str) {
            Some("end_turn" | "cancelled") => return None,
            Some("refusal" | "refused") => "Vercel fx refused the prompt.",
            Some("max_tokens" | "max_output_tokens") => {
                "Vercel fx stopped after reaching the model output-token limit."
            }
            Some("max_turn_requests" | "max_model_turns") => {
                "Vercel fx stopped after reaching the model turn limit."
            }
            Some("yielded") => "Vercel fx yielded without completing the prompt.",
            _ => "Vercel fx returned an invalid terminal stop reason.",
        };
        Some(reason.to_owned())
    }
}

fn fx_session_permission_mode(options: &Value) -> Option<&str> {
    let mode = find_config_option(options, MODE_OPTION)?;
    let current = config_option_value(mode)?;
    let choice = mode
        .get("options")?
        .as_array()?
        .iter()
        .find(|choice| choice.get("value").and_then(Value::as_str) == Some(current))?;
    choice
        .get("_meta")?
        .get("fx")?
        .get("permissionMode")?
        .as_str()
}

fn session_options(config_options: Option<&Value>) -> ExecutorResult<&Value> {
    let options =
        config_options.ok_or_else(|| session_refusal("did not report its session options"))?;
    let valid = options.as_array().is_some_and(|options| {
        options
            .iter()
            .all(|option| option.get("id").is_some_and(Value::is_string))
    });
    if !valid {
        return Err(session_refusal("reported invalid session options"));
    }
    Ok(options)
}

fn verify_ask_mode(options: &Value) -> ExecutorResult<()> {
    if fx_session_permission_mode(options) != Some(ASK_PERMISSION_MODE) {
        return Err(session_refusal("did not open the session in ask mode"));
    }
    Ok(())
}

fn session_refusal(detail: &str) -> Box<dyn Error> {
    integration_error(
        Code::OPERATION_UNSUPPORTED,
        format!("Vercel fx {detail}. Garcon prompts fx sessions in ask mode only."),
    )
}

fn session_model(options: &Value) -> &str {
    find_config_option(options, MODEL_OPTION)
        .and_then(config_option_value)
        .unwrap_or(UNNAMED_MODEL)
}

fn model_selection<'a>(options: &Value, model: Option<&'a str>) -> ExecutorResult<Option<&'a str>> {
    let Some(model) = model else {
        return Ok(None);
    };
    let offered = find_config_option(options, MODEL_OPTION)
        .ok_or_else(|| session_refusal("did not report a model option"))?;
    Ok((config_option_value(offered) != Some(model)).then_some(model))
}

fn confirm_model(updated: &Value, expected: &str) -> ExecutorResult<()> {
    let active = find_config_option(updated, MODEL_OPTION).and_then(config_option_value);
    if active == Some(expected) {
        return Ok(());
    }
    Err(integration_error(
        Code::PROVIDER_FAILURE,
        format!(
            "fx did not switch to the requested model {expected}{}.",
            active.map_or_else(String::new, |active| format!(" and kept {active}"))
        ),
    ))
}

fn effort_selection(options: &Value, thinking_mode: ThinkingMode) -> ExecutorResult<Option<&str>> {
    let level = if thinking_mode == ThinkingMode::None {
        "auto"
    } else {
        thinking_mode.as_str()
    };
    let Some(offered) = find_config_option(options, EFFORT_OPTION) else {
        if thinking_mode == ThinkingMode::None {
            return Ok(None);
        }
        return Err(unsupported_effort(level, session_model(options)));
    };
    if config_option_value(offered) == Some(level) {
        return Ok(None);
    }
    if !config_option_choices(offered).contains(&level) {
        return Err(unsupported_effort(level, session_model(options)));
    }
    Ok(Some(level))
}

fn confirm_effort(updated: &Value, expected: &str) -> ExecutorResult<()> {
    if find_config_option(updated, EFFORT_OPTION).and_then(config_option_value) == Some(expected) {
        return Ok(());
    }
    Err(integration_error(
        Code::PROVIDER_FAILURE,
        format!("fx did not apply the requested {expected} reasoning effort."),
    ))
}

fn unsupported_effort(level: &str, model: &str) -> Box<dyn Error> {
    integration_error(
        Code::OPERATION_UNSUPPORTED,
        format!("Vercel fx does not offer the {level} reasoning effort for {model}."),
    )
}

async fn set_option(
    context: &AcpSessionConfigurationContext<'_>,
    id: &str,
    value: &str,
) -> ExecutorResult<Value> {
    let result = context
        .client
        .set_session_config_option(&context.session_id, id, value)
        .await?;
    let options = session_options(result.get("configOptions"))?;
    verify_ask_mode(options)?;
    Ok(options.clone())
}

fn verify_fx_initialize(initialized: Option<&Value>) -> ExecutorResult<()> {
    let initialized = initialized.ok_or_else(|| {
        integration_error(
            Code::PROVIDER_FAILURE,
            "Vercel fx ACP initialization has no result.",
        )
    })?;
    let info = initialized.get("agentInfo");
    let name = info
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str);
    let version = info
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str);
    if name != Some(FX_AGENT_NAME) || version.and_then(parse_fx_version).is_none() {
        return Err(integration_error(
            Code::BINARY_NOT_FOUND,
            "The initialized ACP agent is not a supported Vercel fx binary.",
        ));
    }
    let steering = initialized
        .get("agentCapabilities")
        .and_then(|capabilities| capabilities.get("_meta"))
        .and_then(|meta| meta.get("fx"))
        .and_then(|meta| meta.get("steering"))
        .and_then(Value::as_bool);
    if steering != Some(true) {
        return Err(integration_error(
            Code::OPERATION_UNSUPPORTED,
            "Vercel fx ACP does not advertise required steering support. Use fx 0.0.20 or newer.",
        ));
    }
    Ok(())
}

fn require_default_permission_mode(mode: PermissionMode) -> ExecutorResult<()> {
    if mode != PermissionMode::Default {
        return Err(integration_error(
            Code::OPERATION_UNSUPPORTED,
            "Vercel fx supports only the default permission mode.",
        ));
    }
    Ok(())
}

pub(crate) struct FxSessionConfiguration;

#[async_trait(?Send)]
impl AgentConfigurationValidation for FxSessionConfiguration {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        require_default_permission_mode(configuration.permission_mode)
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for FxSessionConfiguration {
    async fn apply(
        &self,
        _id: &str,
        configuration: AgentSessionConfigurationUpdate,
        _previous: AgentSessionConfiguration,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        require_default_permission_mode(configuration.configuration.permission_mode)
    }
}

async fn configure_model(context: &AcpSessionConfigurationContext<'_>) -> ExecutorResult<Value> {
    verify_fx_initialize(context.client.initialize_result().as_ref())?;
    let options = session_options(context.config_options.as_ref())?;
    verify_ask_mode(options)?;
    let requested_model = explicit_acp_model(Some(&context.request.model))
        .or(context.agent_default_model_id.as_deref());
    let Some(model) = model_selection(options, requested_model)? else {
        return Ok(options.clone());
    };
    let updated = set_option(context, MODEL_OPTION, model).await?;
    confirm_model(&updated, model)?;
    Ok(updated)
}

async fn configure_effort(
    context: &AcpSessionConfigurationContext<'_>,
    effort: &str,
    expected_model: &str,
) -> ExecutorResult<Value> {
    let updated = set_option(context, EFFORT_OPTION, effort).await?;
    confirm_effort(&updated, effort)?;
    if session_model(&updated) != expected_model {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            format!("fx changed the effective model while applying {effort} reasoning effort."),
        ));
    }
    Ok(updated)
}

async fn configure_session(context: AcpSessionConfigurationContext<'_>) -> ExecutorResult<()> {
    require_default_permission_mode(context.request.permission_mode)?;
    let options = configure_model(&context)
        .await
        .inspect_err(|_| context.client.close())?;
    (context.apply_state)(AcpSessionStatePatch {
        config_options: Some(options.clone()),
        ..Default::default()
    });
    if let Some(effort) = effort_selection(&options, context.request.thinking_mode)? {
        let updated = configure_effort(&context, effort, session_model(&options))
            .await
            .inspect_err(|_| context.client.close())?;
        (context.apply_state)(AcpSessionStatePatch {
            config_options: Some(updated),
            ..Default::default()
        });
    }
    Ok(())
}

fn fx_prompt(command: &str, images: &[AgentAttachment]) -> ExecutorResult<AcpPrompt> {
    if !images.is_empty() {
        return Err(integration_error(
            Code::OPERATION_UNSUPPORTED,
            "Vercel fx does not accept image attachments.",
        ));
    }
    let text = trim(command);
    if text.is_empty() {
        return Err(integration_error(
            Code::PROVIDER_FAILURE,
            "Vercel fx needs a message to send.",
        ));
    }
    Ok(vec![json!({"type": "text", "text": text})])
}

pub(crate) fn create_fx_native_path(id: &str) -> Option<String> {
    create_artificial_native_path(Some(FX_AGENT_ID), Some(id))
}

pub(crate) fn create_fx_acp_policy(probes: Rc<FxProbes>) -> AcpAgentPolicy {
    let mut policy = AcpAgentPolicy::new(FX_AGENT_ID, FX_AGENT_NAME);
    policy.proxy = Rc::clone(&probes.config.proxy);
    policy.command = Rc::new(move || {
        let probes = Rc::clone(&probes);
        Box::pin(async move { probes.status(None).await.map(|(binary, _)| binary) })
    });
    policy.args = Some(acp_args());
    policy.resume_strategy = AcpResumeStrategy::AfterChildExit;
    policy.steering_delivery = Some(crate::steering::fx_steering());
    policy.terminal_status = Some(Rc::new(FxTerminalStatus));
    policy.client_capabilities = Some(json!({}));
    policy.configure_session = Some(Rc::new(|context| Box::pin(configure_session(context))));
    policy.build_prompt = Some(Rc::new(|request: &AcpExecutionRequest| {
        fx_prompt(
            &request.command,
            request.images.as_deref().unwrap_or_default(),
        )
    }));
    policy.build_env = Some(Rc::new(|request| {
        Ok(child_environment(&request.env_overrides))
    }));
    policy
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap};

    use garcon_agents_acp::{
        agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
        client::{AcpClient, AcpClientOptions},
        policy::{
            AcpAbortStrategy, ApplySessionState, child_environment_for, native_path_for, prompt_for,
        },
        protocol::garcon_initialize_params,
        runtime_types::AcpResumeRequest,
        testing::{FakeAcpControl, FakeAcpProcess},
        transport::{AcpSpawnSpec, AcpTransport, AcpTransportOptions},
    };
    use garcon_agents_common::execution::runtime_events::runtime_operation;
    use garcon_contract::agent_execution::AgentAttachmentKind;
    use garcon_interface::errors::AgentIntegrationError;

    use super::*;
    use crate::config::FxConfig;

    use garcon_test_doubles::TestEnvironment;

    fn policy() -> AcpAgentPolicy {
        let config = FxConfig::new(Rc::new(TestEnvironment::default()));
        create_fx_acp_policy(Rc::new(FxProbes::new(config)))
    }

    fn request(command: &str, images: Vec<AgentAttachment>) -> AcpExecutionRequest {
        AcpExecutionRequest {
            chat_id: "synthetic-chat".into(),
            project_path: "/synthetic/project".into(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            operation: runtime_operation("synthetic-run".into(), Rc::new(|_| {})),
            execution_admission: None,
            command: command.to_owned(),
            images: Some(images),
            env_overrides: BTreeMap::new(),
        }
    }

    fn image(name: &str, data: &str) -> AgentAttachment {
        AgentAttachment {
            kind: AgentAttachmentKind::Image,
            data: data.to_owned(),
            name: Some(name.to_owned()),
            mime_type: "image/png".into(),
        }
    }

    fn options(permission_mode: &str) -> Value {
        json!([
            {"id": "provider", "currentValue": "garcon", "options": [{"value": "garcon"}]},
            {"id": "model", "currentValue": "synthetic/model", "options": [
                {"value": "synthetic/model"}, {"value": "synthetic/other"}
            ]},
            {"id": "mode", "currentValue": permission_mode, "options": [
                {"value": "ask", "_meta": {"fx": {"permissionMode": "ask"}}},
                {"value": "auto", "_meta": {"fx": {"permissionMode": "auto"}}},
                {"value": "full-access", "_meta": {"fx": {"permissionMode": "yolo"}}}
            ]},
            {"id": "effort", "currentValue": "auto", "options": [
                {"value": "auto"}, {"value": "low"}, {"value": "high"}
            ]}
        ])
    }

    fn options_for(model: &str, effort: &str) -> Value {
        let mut options = options("ask");
        options[1]["currentValue"] = json!(model);
        options[3]["currentValue"] = json!(effort);
        options
    }

    fn fake_client() -> (Rc<AcpClient>, FakeAcpControl) {
        let (process, control) = FakeAcpProcess::create();
        let process = Rc::new(RefCell::new(Some(process)));
        let transport = AcpTransport::new(AcpTransportOptions {
            spawn: Some(Rc::new(move |_| {
                process
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| "unexpected second spawn".into())
            })),
            request_timeout_ms: Some(1000.0),
        });
        (
            Rc::new(AcpClient::new(
                transport,
                AcpClientOptions {
                    initialize: garcon_initialize_params(None).unwrap(),
                    authenticate_method_id: None,
                },
            )),
            control,
        )
    }

    async fn next_request(peer: &FakeAcpControl, index: usize) -> Value {
        loop {
            if let Some(line) = peer.written().get(index) {
                return garcon_js::json::from_str(line).unwrap();
            }
            tokio::task::yield_now().await;
        }
    }

    fn respond(peer: &FakeAcpControl, request: &Value, result: Value) {
        peer.write_stdout_line(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
    }

    async fn connect(client: &AcpClient, peer: &FakeAcpControl) {
        let spec = AcpSpawnSpec::default();
        let (connected, ()) = tokio::join!(client.connect(&spec), async {
            let initialize = next_request(peer, 0).await;
            respond(
                peer,
                &initialize,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {"_meta": {"fx": {"steering": true}}},
                    "agentInfo": {"name": "fx", "version": "0.0.20"},
                    "authMethods": []
                }),
            );
            assert_eq!(
                next_request(peer, 1).await["method"],
                "notifications/initialized"
            );
        });
        connected.unwrap();
    }

    fn state_slot() -> (Rc<RefCell<Option<Value>>>, ApplySessionState) {
        let slot = Rc::new(RefCell::new(None));
        let apply = Rc::new({
            let slot = slot.clone();
            move |patch: AcpSessionStatePatch| {
                if let Some(options) = patch.config_options {
                    *slot.borrow_mut() = Some(options);
                }
            }
        });
        (slot, apply)
    }

    fn configuration_request(model: &str, thinking_mode: ThinkingMode) -> AcpExecutionRequest {
        let mut request = request("Synthetic input", vec![]);
        request.model = model.to_owned();
        request.thinking_mode = thinking_mode;
        request
    }

    fn runtime_options() -> AcpAgentRuntimeOptions {
        AcpAgentRuntimeOptions {
            converter: Rc::new(crate::converter::FxAcpEventConverter::default()),
            create_transport: None,
            logger: None,
            cancel_settle_timeout_ms: None,
            steer_decision_timeout_ms: None,
            clock: None,
            new_permission_id: None,
        }
    }

    fn resume(execution: AcpExecutionRequest) -> AcpResumeRequest {
        AcpResumeRequest {
            agent_session_id: "native-1".into(),
            native_path: None,
            execution,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_and_resume_reject_a_foreign_versioned_program_before_acp() {
        use garcon_agents_acp::runtime_types::AcpStartRequest;
        use std::{fs, os::unix::fs::PermissionsExt};

        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let binary = directory.path().join("fx");
                fs::write(
                    &binary,
                    r#"#!/bin/sh
echo "$1" >> "$0.calls"
echo 20.0.2
"#,
                )
                .unwrap();
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
                let environment = TestEnvironment::new([(
                    crate::config::FX_BINARY_VARIABLE,
                    binary.to_string_lossy().into_owned(),
                )]);
                let probes = Rc::new(FxProbes::new(FxConfig::new(Rc::new(environment))));
                let runtime =
                    AcpAgentRuntime::new(create_fx_acp_policy(probes.clone()), runtime_options());
                probes.attach(runtime.shutdown_scope());
                let execution = || {
                    let mut request = configuration_request("default", ThinkingMode::None);
                    request.project_path = directory.path().to_string_lossy().into_owned();
                    request
                };
                assert!(
                    runtime
                        .start_session(AcpStartRequest {
                            execution: execution(),
                            on_session_activated: None,
                        })
                        .await
                        .is_err()
                );
                assert!(runtime.run_turn(resume(execution())).await.is_err());
                runtime.shutdown().await.unwrap();
                let calls = fs::read_to_string(directory.path().join("fx.calls")).unwrap();
                assert_eq!(
                    calls.lines().filter(|line| *line == "acp").count(),
                    0,
                    "{calls}"
                );
                assert_eq!(calls.lines().filter(|line| *line == "status").count(), 2);
            })
            .await;
    }

    #[tokio::test]
    async fn rejected_resume_retires_the_child_and_retries_with_a_fresh_owner() {
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(
                std::time::Duration::from_secs(10),
                async {
                    let (first, rejected) = FakeAcpProcess::create();
                    let (second, accepted) = FakeAcpProcess::create();
                    let processes = Rc::new(RefCell::new([first, second].into_iter()));
                    let mut policy = policy();
                    policy.command = Rc::new(|| Box::pin(async { Ok("synthetic-fx".into()) }));
                    let runtime = AcpAgentRuntime::new(
                        policy,
                        AcpAgentRuntimeOptions {
                            create_transport: Some(Rc::new(move || {
                                let processes = processes.clone();
                                AcpTransport::new(AcpTransportOptions {
                                    spawn: Some(Rc::new(move |_| {
                                        processes
                                            .borrow_mut()
                                            .next()
                                            .ok_or_else(|| "unexpected spawn".into())
                                    })),
                                    ..Default::default()
                                })
                            })),
                            ..runtime_options()
                        },
                    );
                    for (peer, mode) in [(&rejected, "auto"), (&accepted, "ask")] {
                        let request = resume(configuration_request("default", ThinkingMode::None));
                        let (result, ()) = tokio::join!(runtime.run_turn(request), async {
                            let init = next_request(peer, 0).await;
                            respond(
                                peer,
                                &init,
                                json!({
                                    "protocolVersion": 1,
                                    "agentInfo": {"name": "fx", "version": "0.0.20"},
                                    "agentCapabilities": {
                                        "_meta": {"fx": {"steering": true}},
                                        "sessionCapabilities": {"resume": {}}
                                    }
                                }),
                            );
                            let resumed = next_request(peer, 2).await;
                            assert_eq!(resumed["method"], "session/resume");
                            assert_eq!(resumed["params"]["sessionId"], "native-1");
                            respond(peer, &resumed, json!({"configOptions": options(mode)}));
                            if mode == "ask" {
                                let prompt = next_request(peer, 3).await;
                                assert_eq!(prompt["method"], "session/prompt");
                                respond(peer, &prompt, json!({"stopReason": "end_turn"}));
                            }
                        });
                        if mode == "ask" {
                            result.unwrap();
                        } else {
                            assert!(result.unwrap_err().to_string().contains("ask mode"));
                            assert_eq!(peer.written().len(), 3);
                            assert_eq!(peer.kills().len(), 1);
                        }
                    }
                    runtime.shutdown().await.unwrap();
                },
            ))
            .await
            .unwrap();
    }

    fn code(error: &(dyn Error + 'static)) -> Option<Code> {
        error
            .downcast_ref::<AgentIntegrationError>()
            .map(|error| error.code)
    }

    #[test]
    fn reads_the_permission_mode_of_the_effective_session_mode() {
        assert_eq!(fx_session_permission_mode(&options("ask")), Some("ask"));
        assert_eq!(fx_session_permission_mode(&options("auto")), Some("auto"));
        assert_eq!(
            fx_session_permission_mode(&options("full-access")),
            Some("yolo")
        );
        assert_eq!(fx_session_permission_mode(&options("review")), None);
        let unmarked = json!([
            {"id": "mode", "currentValue": "ask", "options": [{"value": "ask"}]}
        ]);
        assert_eq!(fx_session_permission_mode(&unmarked), None);
        assert_eq!(fx_session_permission_mode(&json!(null)), None);
        assert_eq!(fx_session_permission_mode(&json!([])), None);
    }

    #[test]
    fn prompts_only_a_session_whose_effective_mode_asks() {
        assert!(verify_ask_mode(&options("ask")).is_ok());
        for permission_mode in ["auto", "full-access", "review"] {
            let error = verify_ask_mode(&options(permission_mode)).unwrap_err();
            assert_eq!(code(error.as_ref()), Some(Code::OPERATION_UNSUPPORTED));
            assert_eq!(
                error.to_string(),
                "Vercel fx did not open the session in ask mode. Garcon prompts fx sessions in ask mode only."
            );
        }
        let missing = session_options(None).unwrap_err();
        assert_eq!(
            missing.to_string(),
            "Vercel fx did not report its session options. Garcon prompts fx sessions in ask mode only."
        );
        for invalid in [
            json!(null),
            json!({}),
            json!([{"currentValue": "a"}]),
            json!("x"),
        ] {
            let error = session_options(Some(&invalid)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Vercel fx reported invalid session options. Garcon prompts fx sessions in ask mode only.",
                "{invalid}"
            );
        }
        assert_eq!(session_options(Some(&json!([]))).unwrap(), &json!([]));
    }

    #[test]
    fn switches_only_to_a_different_explicit_model_and_requires_the_switch_to_land() {
        let options = options("ask");
        assert_eq!(model_selection(&options, None).unwrap(), None);
        assert_eq!(
            model_selection(&options, Some("synthetic/model")).unwrap(),
            None
        );
        assert_eq!(
            model_selection(&options, Some("synthetic/other")).unwrap(),
            Some("synthetic/other")
        );
        let error = model_selection(&json!([]), Some("synthetic/other")).unwrap_err();
        assert_eq!(code(error.as_ref()), Some(Code::OPERATION_UNSUPPORTED));
        let switched = json!([{"id": "model", "currentValue": "synthetic/other"}]);
        assert!(confirm_model(&switched, "synthetic/other").is_ok());
        let error = confirm_model(&switched, "synthetic/model").unwrap_err();
        assert_eq!(code(error.as_ref()), Some(Code::PROVIDER_FAILURE));
        assert_eq!(
            error.to_string(),
            "fx did not switch to the requested model synthetic/model and kept synthetic/other."
        );
        assert_eq!(
            confirm_model(&json!([]), "synthetic/missing")
                .unwrap_err()
                .to_string(),
            "fx did not switch to the requested model synthetic/missing."
        );
    }

    #[test]
    fn offers_only_the_efforts_the_effective_model_lists_and_requires_them_to_land() {
        let options = options("ask");
        assert_eq!(
            effort_selection(&options, ThinkingMode::None).unwrap(),
            None
        );
        assert_eq!(
            effort_selection(&options, ThinkingMode::Low).unwrap(),
            Some("low")
        );
        let current = json!([
            {"id": "model", "currentValue": "synthetic/other"},
            {"id": "effort", "currentValue": "high", "options": [{"value": "auto"}, {"value": "high"}]}
        ]);
        assert_eq!(
            effort_selection(&current, ThinkingMode::High).unwrap(),
            None
        );
        assert_eq!(
            effort_selection(&current, ThinkingMode::None).unwrap(),
            Some("auto")
        );
        let automatic = json!([
            {"id": "effort", "currentValue": "auto", "options": [{"value": "auto"}, {"value": "high"}]}
        ]);
        assert_eq!(
            effort_selection(&automatic, ThinkingMode::None).unwrap(),
            None
        );
        assert_eq!(
            effort_selection(&json!([]), ThinkingMode::None).unwrap(),
            None
        );
        let error = effort_selection(&options, ThinkingMode::Xhigh).unwrap_err();
        assert_eq!(code(error.as_ref()), Some(Code::OPERATION_UNSUPPORTED));
        assert_eq!(
            error.to_string(),
            "Vercel fx does not offer the xhigh reasoning effort for synthetic/model."
        );
        let error = effort_selection(&json!([]), ThinkingMode::Max).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Vercel fx does not offer the max reasoning effort for the current model."
        );
        assert!(confirm_effort(&current, "high").is_ok());
        assert_eq!(
            confirm_effort(&current, "low").unwrap_err().to_string(),
            "fx did not apply the requested low reasoning effort."
        );
    }

    #[test]
    fn requires_initialized_fx_identity_version_and_steering() {
        let valid = json!({
            "protocolVersion": 1,
            "agentCapabilities": {"_meta": {"fx": {"steering": true, "historyPages": true}}},
            "agentInfo": {"name": "fx", "version": "0.0.20"},
            "authMethods": []
        });
        assert!(verify_fx_initialize(Some(&valid)).is_ok());
        assert_eq!(
            code(verify_fx_initialize(None).unwrap_err().as_ref()),
            Some(Code::PROVIDER_FAILURE)
        );
        for (name, initialized) in [
            (
                "wrong agent",
                json!({"agentCapabilities": valid["agentCapabilities"], "agentInfo": {"name": "other", "version": "0.0.20"}}),
            ),
            (
                "missing version",
                json!({"agentCapabilities": valid["agentCapabilities"], "agentInfo": {"name": "fx"}}),
            ),
            (
                "malformed version",
                json!({"agentCapabilities": valid["agentCapabilities"], "agentInfo": {"name": "fx", "version": "fx"}}),
            ),
        ] {
            assert_eq!(
                code(
                    verify_fx_initialize(Some(&initialized))
                        .unwrap_err()
                        .as_ref()
                ),
                Some(Code::BINARY_NOT_FOUND),
                "{name}"
            );
        }
        for (name, capabilities) in [
            ("missing steering", json!({})),
            (
                "disabled steering",
                json!({"_meta": {"fx": {"steering": false}}}),
            ),
            (
                "malformed steering",
                json!({"_meta": {"fx": {"steering": "true"}}}),
            ),
        ] {
            let initialized =
                json!({"agentCapabilities": capabilities, "agentInfo": valid["agentInfo"]});
            assert_eq!(
                code(
                    verify_fx_initialize(Some(&initialized))
                        .unwrap_err()
                        .as_ref()
                ),
                Some(Code::OPERATION_UNSUPPORTED),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn a_partial_model_update_is_cached_and_an_uncertain_effort_update_retires() {
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(
                std::time::Duration::from_secs(10),
                async {
                    let (client, peer) = fake_client();
                    connect(&client, &peer).await;
                    let (slot, apply_state) = state_slot();
                    let request = configuration_request("synthetic/other", ThinkingMode::High);
                    let (result, ()) = tokio::join!(
                        configure_session(AcpSessionConfigurationContext {
                            client: client.clone(),
                            session_id: "native-1".into(),
                            request: &request,
                            config_options: Some(options_for("synthetic/model", "auto")),
                            models: None,
                            agent_default_model_id: Some("synthetic/model".into()),
                            apply_state,
                        }),
                        async {
                            let model = next_request(&peer, 2).await;
                            assert_eq!(model["params"]["configId"], "model");
                            assert_eq!(model["params"]["value"], "synthetic/other");
                            respond(
                                &peer,
                                &model,
                                json!({"configOptions": options_for("synthetic/other", "auto")}),
                            );
                            let effort = next_request(&peer, 3).await;
                            assert_eq!(effort["params"]["configId"], "effort");
                            peer.write_stdout_line(&json!({
                                "jsonrpc": "2.0", "id": effort["id"],
                                "error": {"code": -32603, "message": "Synthetic setter failure"}
                            }));
                        }
                    );
                    assert!(result.is_err());
                    assert_eq!(
                        session_model(slot.borrow().as_ref().unwrap()),
                        "synthetic/other"
                    );
                    assert!(!client.is_connected());

                    let (resumed, peer) = fake_client();
                    connect(&resumed, &peer).await;
                    let (_, apply_state) = state_slot();
                    let request = configuration_request("synthetic/model", ThinkingMode::None);
                    let cached = slot.borrow().clone();
                    let (result, ()) = tokio::join!(
                        configure_session(AcpSessionConfigurationContext {
                            client: resumed,
                            session_id: "native-1".into(),
                            request: &request,
                            config_options: cached,
                            models: None,
                            agent_default_model_id: Some("synthetic/model".into()),
                            apply_state,
                        }),
                        async {
                            let model = next_request(&peer, 2).await;
                            assert_eq!(model["params"]["configId"], "model");
                            assert_eq!(model["params"]["value"], "synthetic/model");
                            respond(
                                &peer,
                                &model,
                                json!({"configOptions": options_for("synthetic/model", "auto")}),
                            );
                        }
                    );
                    result.unwrap();
                },
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn default_restores_only_the_known_native_default_model() {
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(
                std::time::Duration::from_secs(10),
                async {
                    let (client, peer) = fake_client();
                    connect(&client, &peer).await;
                    let (slot, apply_state) = state_slot();
                    let request = configuration_request("default", ThinkingMode::None);
                    let (result, ()) = tokio::join!(
                        configure_session(AcpSessionConfigurationContext {
                            client: client.clone(),
                            session_id: "native-1".into(),
                            request: &request,
                            config_options: Some(options_for("synthetic/other", "auto")),
                            models: None,
                            agent_default_model_id: Some("synthetic/model".into()),
                            apply_state,
                        }),
                        async {
                            let model = next_request(&peer, 2).await;
                            assert_eq!(model["params"]["configId"], "model");
                            assert_eq!(model["params"]["value"], "synthetic/model");
                            respond(
                                &peer,
                                &model,
                                json!({"configOptions": options_for("synthetic/model", "auto")}),
                            );
                        }
                    );
                    result.unwrap();
                    assert_eq!(
                        session_model(slot.borrow().as_ref().unwrap()),
                        "synthetic/model"
                    );

                    let (slot, apply_state) = state_slot();
                    configure_session(AcpSessionConfigurationContext {
                        client,
                        session_id: "native-1".into(),
                        request: &request,
                        config_options: Some(options_for("synthetic/other", "auto")),
                        models: None,
                        agent_default_model_id: None,
                        apply_state,
                    })
                    .await
                    .unwrap();
                    assert_eq!(
                        session_model(slot.borrow().as_ref().unwrap()),
                        "synthetic/other"
                    );
                },
            ))
            .await
            .unwrap();
    }

    #[test]
    fn classifies_only_completed_or_cancelled_prompts_as_successful() {
        let terminal = FxTerminalStatus;
        for reason in ["end_turn", "cancelled"] {
            assert_eq!(
                terminal.failure_reason(&json!({"stopReason": reason})),
                None
            );
        }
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
            (
                "yielded",
                "Vercel fx yielded without completing the prompt.",
            ),
            (
                "unknown",
                "Vercel fx returned an invalid terminal stop reason.",
            ),
        ] {
            assert_eq!(
                terminal
                    .failure_reason(&json!({"stopReason": reason}))
                    .as_deref(),
                Some(message)
            );
        }
        assert!(terminal.failure_reason(&json!({})).is_some());
        assert!(
            terminal
                .failure_reason(&json!({"stopReason": null}))
                .is_some()
        );
    }

    #[test]
    fn launches_ask_sessions_and_claims_no_client_tools_or_in_band_authentication() {
        let policy = policy();
        assert_eq!(policy.agent_id, FX_AGENT_ID);
        assert_eq!(
            policy.args.as_deref(),
            Some(&["acp".to_owned(), "--ask".to_owned()][..])
        );
        assert_eq!(policy.client_capabilities, Some(json!({})));
        assert_eq!(policy.abort_strategy, AcpAbortStrategy::Cancel);
        assert_eq!(policy.resume_strategy, AcpResumeStrategy::AfterChildExit);
        assert!(policy.steering.is_none());
        assert!(policy.steering_delivery.is_some());
        assert!(policy.authenticate_method_id.is_none());
        assert!(policy.mcp_servers.is_none());
        assert!(!policy.accepts_edits_on_client);
        assert!(policy.configure_session.is_some());
        assert_eq!(
            native_path_for(&policy, "synthetic-session").as_deref(),
            Some("!fx:synthetic-session")
        );
        assert_eq!(create_fx_native_path("").as_deref(), None);
    }

    #[test]
    fn sends_trimmed_text_only_and_refuses_images_and_blank_prompts() {
        let policy = policy();
        assert_eq!(
            prompt_for(&policy, &request("  Synthetic input \n", vec![])).unwrap(),
            [json!({"type": "text", "text": "Synthetic input"})]
        );
        let blank = prompt_for(&policy, &request(" \n", vec![])).unwrap_err();
        assert_eq!(blank.to_string(), "Vercel fx needs a message to send.");
        let attached = prompt_for(
            &policy,
            &request(
                "Synthetic input",
                vec![image("synthetic.png", "data:image/png;base64,c3ludGhldGlj")],
            ),
        )
        .unwrap_err();
        assert_eq!(code(attached.as_ref()), Some(Code::OPERATION_UNSUPPORTED));
    }

    #[test]
    fn builds_the_child_environment_through_the_policy() {
        let policy = policy();
        let mut request = request("Synthetic input", vec![]);
        request
            .env_overrides
            .insert("GARCON_SYNTHETIC".into(), "kept".into());
        request
            .env_overrides
            .insert("FX_AUTO_UPGRADE".into(), "1".into());
        let env = child_environment_for(&policy, &request).unwrap();
        assert_eq!(env.get("FX_AUTO_UPGRADE"), Some(&Some("0".into())));
        assert_eq!(env.get("GARCON_SYNTHETIC"), Some(&Some("kept".into())));
    }
}
