use std::{ffi::OsString, path::PathBuf, rc::Rc};

use async_trait::async_trait;
use futures::FutureExt;
use garcon_agents_common::{
    auth::cli_login_controller::{
        CliLoginCommand, CliLoginController, CliLoginControllerOptions, CliLoginMode,
    },
    catalog::model_catalog::ModelCatalog,
    execution::{
        control_adapters::create_agent_steering,
        producer_adapter::{AgentProducerAdapter, create_agent_producer_adapter},
    },
    forking::jsonl_forking::{JsonlNativeForkingOptions, create_jsonl_native_forking},
    lifecycle::{
        integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
        process_exit_fence::UnconfirmedProcessExit,
    },
    logging::scoped_agent_logger::create_scoped_agent_logger,
    native_session::{
        evidence_source::AgentNativeEvidenceSource,
        native_history_import::create_native_history_import,
        path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
    },
    shared::single_query_control::{
        SingleQueryControlOptions, single_query_runtime_options, with_single_query_control,
        with_single_query_directory,
    },
    usage::{
        transcript_usage_history::create_transcript_usage_history,
        transcript_usage_scanner::TranscriptUsageScannerOptions,
    },
    which::which_async,
};
use garcon_base::log::AgentLogger;
use garcon_contract::{
    agent_auth::{AgentAuthLoginLaunchResult, AgentAuthLoginStatus},
    agent_execution::{AgentAuthSource, AgentAuthStatus, AgentEndpointSelection},
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    agents::AgentModelOption,
    api_providers::ApiProtocol,
    attachments::FileAttachmentMimeTypes,
    chat_modes::{PERMISSION_MODE_VALUES, PermissionMode, THINKING_MODE_VALUES},
    models::CODEX_MODELS,
    slash_commands::SlashCommand,
    transcript_seed::retarget_native_seed_receipt,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    execution::{AgentExecutionHandle, AgentExecutionResumeRequest},
    host::AgentHost,
    integration::{AgentIntegration, AgentIntegrationDefinition},
    native_fork::AgentNativeForkRequest,
    producer::AgentEstablishedSession,
    resources::{ExecutorCallOptions, ExecutorResult},
    services::{
        AgentAttachments, AgentAuth, AgentAuthLaunchLogin, AgentAuthLoginCapabilities,
        AgentAuthLoginStatusReader, AgentCommands, AgentCompaction, AgentEndpoints,
        AgentGenerationModel, AgentSingleQuery, AgentSingleQueryRequest,
    },
    versioned_settings::VersionedSettings,
};
use garcon_js::{Number, path::native as path};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    app_server::{
        cli::{CODEX_CLI_NOT_FOUND, resolve_codex_cli},
        cli_process::process_environment,
        client::{CodexAppServerClient, CodexAppServerClientOptions},
        endpoint_runtime::build_codex_host_environment,
        request_builders::ThreadForkSource,
        run_single_query::{CodexSingleQueryOptions, run_single_query},
        runtime::managed::{CodexAppServerRuntime, CodexAppServerRuntimeOptions},
    },
    auth::CodexAuthStatusResolver,
    cli_updates::create_codex_cli_updates,
    config::{CodexConfig, home_directory},
    execution::{CodexExecution, endpoint_id, validate_effort},
    fork_target_path::create_codex_fork_target_path,
    fork_transcript::create_codex_fork_transcript_rewriter,
    forking::{CodexForking, ForkPaginated, codex_rollout_has_content, is_codex_thread_not_found},
    history_profile::{
        CodexSessionIdentityInput, check_aborted, inspect_codex_session_model_provider,
    },
    history_source::CodexHistoryService,
    login_pty::spawn_codex_login_pty,
    native_activity::create_codex_native_activity_probe,
    runtime_types::CodexProviderConfig,
    service_tier::{CodexSpeed, codex_speed, codex_speed_setting},
    transcript::CodexNativeEvidence,
    usage_format::CodexUsageFormat,
};

pub struct CodexAgentIntegration;

impl AgentIntegrationDefinition for CodexAgentIntegration {
    fn integration_id(&self) -> &str {
        "codex"
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        create_integration(host, codex_login)
    }
}

fn descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: "codex".into(),
        label: "Codex".into(),
        icon: None,
        supported_permission_modes: PERMISSION_MODE_VALUES
            .iter()
            .copied()
            .filter(|mode| *mode != PermissionMode::Plan)
            .collect(),
        supported_thinking_modes: THINKING_MODE_VALUES.to_vec(),
        supports_images: true,
        supports_project_path_update: true,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: vec![ApiProtocol::OpenAiCompatible],
        configuration: [
            ("GARCON_CODEX_CLI", "Codex CLI executable."),
            ("OPENAI_API_KEY", "OpenAI API key."),
            ("CODEX_API_KEY", "Codex exec API key."),
            ("OPENAI_BASE_URL", "OpenAI API base URL."),
            ("CODEX_HOME", "Codex state directory."),
            ("npm_package_version", "Garcon package version."),
        ]
        .into_iter()
        .map(|(key, description)| AgentConfigurationDescriptor {
            key: key.into(),
            source: AgentConfigurationSource::Environment,
            description: description.into(),
        })
        .collect(),
    }
}

fn create_integration(
    host: AgentHost,
    create_login: impl FnOnce(CodexConfig, Rc<dyn AgentLogger>) -> CliLoginController,
) -> AgentIntegration {
    let host = Rc::new(host);
    let config = CodexConfig::new(host.environment.clone());
    let auth_status = Rc::new(CodexAuthStatusResolver::new(config.clone(), None));
    let logger = create_scoped_agent_logger(host.logger.clone(), "codex");
    let native_sessions = Rc::new(PathNativeSessionCodec::new("codex"));
    let create_client = Rc::new({
        let config = config.clone();
        move |env: Option<IndexMap<String, String>>,
              provider: Option<&CodexProviderConfig>,
              proxy| {
            let mut options = CodexAppServerClientOptions::new(Rc::new(|env| {
                let resolved = resolve_codex_cli(env.get("GARCON_CODEX_CLI").map(String::as_str));
                async move { resolved }.boxed_local()
            }));
            options.proxy = proxy;
            options.env = build_codex_host_environment(&config)?;
            options.env.extend(env.into_iter().flatten());
            options.config = provider.map(|provider| Value::Object(provider.config.clone()));
            options.model_catalog_path =
                provider.and_then(|provider| provider.model_catalog_path.clone());
            options.client_version = Rc::new({
                let config = config.clone();
                move || config.package_version()
            });
            Ok(CodexAppServerClient::new(options))
        }
    });
    let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
    let mut runtime_options = CodexAppServerRuntimeOptions::new(create_client, new_id.clone());
    runtime_options.proxy = host.proxy.clone();
    runtime_options.logger = logger.clone();
    let runtime = CodexAppServerRuntime::new(runtime_options);
    let login = Rc::new(create_login(config.clone(), logger.clone()));
    let settings = Rc::new(VersionedSettings::new(
        AgentSettingsEnvelope {
            owner_id: "codex".into(),
            schema_version: 1,
            values: json!({"speed":"standard"}).into(),
        },
        vec![codex_speed_setting()],
        None,
    ));
    let execution = Rc::new(CodexExecution {
        host: host.clone(),
        runtime: runtime.clone(),
        native_sessions: native_sessions.clone(),
        config: config.clone(),
        auth: auth_status.clone(),
        model_catalog: Default::default(),
        model_catalog_closed: Default::default(),
    });
    let evidence = Rc::new(CodexNativeEvidence {
        runtime: runtime.clone(),
        history: Rc::new(CodexHistoryService {
            logger: logger.clone(),
        }),
        native_sessions: native_sessions.clone(),
        logger: logger.clone(),
    });
    let producer = create_agent_producer_adapter(
        execution.clone(),
        host.logger.clone(),
        host.scope.clone(),
        new_id.clone(),
    );
    let native_history_import = create_native_history_import({
        let evidence = evidence.clone();
        async move |request| evidence.load(request).await
    });
    let native_activity = create_codex_native_activity_probe(native_sessions.clone())
        .expect("Codex default activity tail");
    let usage_history = create_transcript_usage_history(TranscriptUsageScannerOptions {
        operation: "codex-usage-history".into(),
        format: CodexUsageFormat,
        clock: None,
        roots: Rc::new({
            let config = config.clone();
            move || {
                let home = config.home()?;
                Ok(vec![
                    path::join(&[&home, "sessions"]),
                    path::join(&[&home, "archived_sessions"]),
                ])
            }
        }),
    });
    let cli_updates = create_codex_cli_updates(host.installer_locks.clone(), config, logger);
    let catalog = ModelCatalog {
        logger: host.logger.clone(),
        default_model: CODEX_MODELS.default.into(),
        fallback_models: CODEX_MODELS
            .options
            .iter()
            .map(|model| AgentModelOption {
                value: model.value.into(),
                label: model.label.into(),
                supports_images: model.supports_images,
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            })
            .collect(),
        requires_strict_model_discovery: false,
        discover: None,
        generation: Some(AgentGenerationModel {
            priority: Number(30.0),
            model: CODEX_MODELS.default.into(),
        }),
    };
    let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
        start: Some(Box::new({
            let runtime = runtime.clone();
            let auth = auth_status.clone();
            move || {
                std::future::ready(auth.start().map(|()| runtime.start_purge_timer())).boxed_local()
            }
        })),
        stop: Some(Box::new({
            let runtime = runtime.clone();
            let login = login.clone();
            let execution = execution.clone();
            move || {
                let runtime = runtime.clone();
                let login = login.clone();
                let execution = execution.clone();
                async move {
                    let ((), app_servers) = tokio::join!(execution.auth.stop(), runtime.shutdown());
                    let login = login.stop().await;
                    let catalog = execution.close_model_catalog().await;
                    combine_unconfirmed_exits(app_servers, login)?;
                    catalog
                }
                .boxed_local()
            }
        })),
    });
    let fork_paginated: Rc<ForkPaginated> = Rc::new({
        let execution = execution.clone();
        move |request, last_turn_id| {
            let execution = execution.clone();
            async move { fork_codex_native_session(&execution, request, last_turn_id).await }
                .boxed_local()
        }
    });
    let journal = create_jsonl_native_forking(JsonlNativeForkingOptions {
        native_evidence: evidence.clone(),
        native_sessions: native_sessions.clone(),
        rewrite_entry: None,
        create_rewrite_entry: Some(Rc::new(|| Some(create_codex_fork_transcript_rewriter()))),
        fork_whole_session: Some(Rc::new({
            let fork = fork_paginated.clone();
            move |request| fork(request, None)
        })),
        transform_entries: None,
        create_target_path: Some(Rc::new(create_codex_fork_target_path)),
        allow_unmaterialized_whole_session: true,
        semantic_digest: None,
    });
    let forking = CodexForking {
        native_sessions,
        journal: Rc::new(journal),
        native_evidence: evidence.clone(),
        fork_paginated,
    };
    let runtime = Rc::new(runtime);
    AgentIntegration {
        descriptor: descriptor(),
        literal_execution: None,
        attachments: Some(AgentAttachments {
            file_mime_types: FileAttachmentMimeTypes::Any,
            inline_text_max_bytes: None,
        }),
        execution: producer.clone(),
        producers: producer.clone(),
        permissions: producer.clone(),
        catalog: Rc::new(catalog),
        settings,
        lifecycle: Rc::new(lifecycle),
        readiness: None,
        auth: Some(Rc::new(CodexAuth {
            status: auth_status,
            login,
        })),
        commands: Some(runtime.clone()),
        compaction: Some(Rc::new(CodexCompaction {
            producer: producer.clone(),
            execution: execution.clone(),
        })),
        forking: Some(Rc::new(forking)),
        steering: Some(create_agent_steering(producer, runtime.clone(), new_id)),
        endpoints: Some(Rc::new(CodexEndpoints)),
        single_query: Some(Rc::new(CodexSingleQuery(execution.clone()))),
        native_history_import: Some(Rc::new(native_history_import)),
        native_availability: Some(evidence.clone()),
        native_activity: Some(Rc::new(native_activity)),
        native_sessions: Some(evidence),
        configuration_validation: Some(execution),
        session_configuration: Some(runtime),
        project_path_updates: None,
        usage_history: Some(usage_history),
        cli_updates: Some(Rc::new(cli_updates)),
    }
}

struct CodexCompaction {
    producer: Rc<AgentProducerAdapter>,
    execution: Rc<CodexExecution>,
}

#[async_trait(?Send)]
impl AgentCompaction for CodexCompaction {
    async fn compact(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let (handle, ()) = self
            .producer
            .run_existing(
                request,
                |request, publish| self.execution.compact(request, publish),
                options,
            )
            .await?;
        Ok(handle)
    }
}

struct CodexEndpoints;

#[async_trait(?Send)]
impl AgentEndpoints for CodexEndpoints {
    async fn validate(
        &self,
        selection: AgentEndpointSelection,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        if selection.protocol != ApiProtocol::OpenAiCompatible {
            return Err(AgentIntegrationError::new(
                Code::INVALID_ENDPOINT,
                "Codex requires an OpenAI-compatible endpoint",
                false,
                None,
            )
            .into());
        }
        if !selection
            .capabilities
            .is_some_and(|capabilities| capabilities.responses)
        {
            return Err(AgentIntegrationError::new(
                Code::INVALID_ENDPOINT,
                "Codex requires an endpoint with the OpenAI Responses API",
                false,
                None,
            )
            .into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommands for CodexAppServerRuntime {
    async fn discover(
        &self,
        project_path: &str,
        signal: CancellationToken,
    ) -> ExecutorResult<Vec<SlashCommand>> {
        check_aborted(&signal)?;
        self.discover_commands(project_path).await
    }
}

#[derive(Clone)]
struct CodexAuth {
    status: Rc<CodexAuthStatusResolver>,
    login: Rc<CliLoginController>,
}

#[async_trait(?Send)]
impl AgentAuth for CodexAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        check_aborted(&signal)?;
        let command = resolve_process_cli()?.command;
        if which_async(command).await.is_none() {
            self.status.invalidate();
            return Ok(AgentAuthStatus {
                authenticated: false,
                can_reauth: false,
                label: "Codex".into(),
                source: AgentAuthSource::None,
                detail: Some(CODEX_CLI_NOT_FOUND.into()),
            });
        }
        let status = self.status.refresh(&signal).await?;
        Ok(AgentAuthStatus {
            authenticated: status.authenticated,
            can_reauth: true,
            label: if status.label.is_empty() {
                "Codex".into()
            } else {
                status.label
            },
            source: if status.authenticated {
                AgentAuthSource::Cli
            } else {
                AgentAuthSource::None
            },
            detail: None,
        })
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        let auth = Rc::new(self.clone());
        AgentAuthLoginCapabilities {
            launch_login: Some(auth.clone()),
            complete_login: None,
            login_status: Some(auth),
        }
    }
}

#[async_trait(?Send)]
impl AgentAuthLaunchLogin for CodexAuth {
    async fn launch_login(&self) -> ExecutorResult<AgentAuthLoginLaunchResult> {
        self.status.invalidate();
        self.login.launch().await
    }
}

#[async_trait(?Send)]
impl AgentAuthLoginStatusReader for CodexAuth {
    async fn login_status(
        &self,
        expected_session_id: Option<&str>,
    ) -> ExecutorResult<AgentAuthLoginStatus> {
        let status = self.login.status(expected_session_id);
        self.status.invalidate();
        Ok(status)
    }
}

fn resolve_process_cli() -> ExecutorResult<crate::app_server::cli::ResolvedCodexCli> {
    let override_path = std::env::var_os("GARCON_CODEX_CLI");
    resolve_codex_cli(
        override_path
            .as_deref()
            .map(std::ffi::OsStr::to_string_lossy)
            .as_deref(),
    )
}

fn combine_unconfirmed_exits(
    app_servers: Result<(), UnconfirmedProcessExit>,
    login: Result<(), UnconfirmedProcessExit>,
) -> Result<(), UnconfirmedProcessExit> {
    match (app_servers, login) {
        (Ok(()), result) | (result, Ok(())) => result,
        (Err(app_servers), Err(login)) => Err(UnconfirmedProcessExit::new(
            app_servers
                .keys()
                .iter()
                .chain(login.keys())
                .cloned()
                .collect(),
        )),
    }
}

fn codex_login(config: CodexConfig, logger: Rc<dyn AgentLogger>) -> CliLoginController {
    let mut options = CliLoginControllerOptions::new(
        || {
            Ok(CliLoginCommand {
                executable: resolve_process_cli()?.command.into(),
                args: vec!["login".into(), "--device-auth".into()],
            })
        },
        CliLoginMode::DeviceCode,
        logger,
    );
    options.cwd = std::env::home_dir();
    options.environment = Some(Rc::new(move || {
        let mut env = process_environment();
        env.extend(build_codex_host_environment(&config)?);
        env.extend([
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("FORCE_COLOR".into(), "3".into()),
        ]);
        Ok(env
            .into_iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect())
    }));
    options.spawn_pty = Some(Rc::new(|command, mut process| {
        async move {
            process.cwd = PathBuf::from(home_directory()?);
            spawn_codex_login_pty(command, process).await
        }
        .boxed_local()
    }));
    CliLoginController::new(options)
}

struct CodexSingleQuery(Rc<CodexExecution>);

#[async_trait(?Send)]
impl AgentSingleQuery for CodexSingleQuery {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        if codex_speed(&request.settings)? != CodexSpeed::Standard {
            return Err(AgentIntegrationError::new(
                Code::INVALID_SETTINGS,
                "Codex background generation supports Standard speed only.",
                false,
                None,
            )
            .into());
        }
        let runtime_options = single_query_runtime_options(&request);
        let timeout_ms = runtime_options.values.get("timeoutMs");
        let cwd = runtime_options
            .values
            .get("cwd")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        let model = runtime_options
            .values
            .get("model")
            .and_then(|value| value.as_str())
            .map_or_else(|| request.model.clone(), str::to_owned);
        validate_effort(&model, request.thinking_mode)?;
        let execution = self.0.clone();
        with_single_query_control(
            SingleQueryControlOptions {
                signal: Some(runtime_options.signal),
                timeout_ms: timeout_ms.map(|value| value.as_value()),
            },
            |signal| async move {
                let configuration = execution
                    .endpoint_configuration(request.endpoint.as_ref(), signal.token())
                    .await?;
                tokio::task::spawn_local(async move {
                    with_single_query_directory(&signal, |directory| async {
                        let env = build_codex_host_environment(&execution.config)?;
                        let codex_config = match configuration {
                            Some(config) => Some(config),
                            None => {
                                execution
                                    .host_provider_configuration(
                                        execution
                                            .auth
                                            .for_exec(signal.token())
                                            .await?
                                            .kind
                                            .as_str(),
                                    )
                                    .await?
                            }
                        };
                        let proxy = garcon_agents_common::execution::provider_proxy::launch_proxy(
                            request.endpoint.as_ref().map(|endpoint| &endpoint.proxy),
                            execution.host.proxy.as_ref(),
                            signal.token(),
                        )
                        .await?;
                        check_aborted(signal.token())?;
                        run_single_query(
                            request.prompt,
                            CodexSingleQueryOptions {
                                proxy,
                                cwd,
                                project_path: Some(directory),
                                model: Some(model),
                                permission_mode: Some(PermissionMode::Default),
                                thinking_mode: Some(request.thinking_mode),
                                env_overrides: Some(env),
                                codex_config,
                                signal: Some(signal.clone()),
                                ..Default::default()
                            },
                        )
                        .await
                    })
                    .await
                })
                .await?
            },
        )
        .await
        .map_err(classify_codex_error)
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

fn classify_codex_error(error: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    if error.is::<AgentIntegrationError>() {
        return error;
    }
    let message = error.to_string();
    let normalized = message.to_lowercase();
    let code = if normalized.contains("auth") || normalized.contains("login") {
        Code::AUTH_REQUIRED
    } else if normalized.contains("rate limit") || normalized.contains("429") {
        Code::RATE_LIMITED
    } else if normalized.contains("timeout") || normalized.contains("timed out") {
        Code::TIMEOUT
    } else {
        Code::PROVIDER_FAILURE
    };
    AgentIntegrationError::new(code, message, code != Code::AUTH_REQUIRED, None).into()
}

async fn fork_codex_native_session(
    execution: &CodexExecution,
    request: AgentNativeForkRequest,
    last_turn_id: Option<String>,
) -> ExecutorResult<Option<AgentEstablishedSession>> {
    let native = execution
        .native_sessions
        .decode(request.source.native_session.as_ref())?;
    let endpoint = execution
        .endpoint_configuration(request.endpoint.as_ref(), &request.signal)
        .await?;
    if let Some(path) = native.path.as_deref()
        && !codex_rollout_has_content(path).await?
    {
        return Ok(None);
    }
    let thread_id = request.source.agent_session_id.or(native.agent_session_id);
    let model_provider = match (endpoint.as_ref(), native.path.as_deref()) {
        (None, Some(path)) => {
            inspect_codex_session_model_provider(CodexSessionIdentityInput {
                native_path: path,
                expected_thread_id: thread_id.as_deref(),
                signal: &request.signal,
            })
            .await?
        }
        _ => None,
    };
    check_aborted(&request.signal)?;
    let speed = codex_speed(&request.settings)?;
    let env = build_codex_host_environment(&execution.config)?;
    let config = match endpoint {
        Some(config) => Some(config),
        None => {
            execution
                .host_provider_configuration(
                    execution.auth.current(&request.signal).await?.kind.as_str(),
                )
                .await?
        }
    };
    let Some(agent_session_id) = thread_id else {
        return Ok(None);
    };
    let started = match execution
        .runtime
        .fork_session(
            ThreadForkSource {
                permission_mode: request.permission_mode,
                agent_session_id,
                native_path: native.path,
                model: Some(request.model),
                speed: Some(speed),
                project_path: request.source.project_path,
                codex_config: config,
                last_turn_id,
                model_provider,
            },
            Some(env),
            request
                .endpoint
                .as_ref()
                .map(|endpoint| endpoint.proxy.clone()),
            request.signal,
        )
        .await
    {
        Ok(started) => started,
        Err(error) if is_codex_thread_not_found(error.as_ref()) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(started) = started else {
        return Ok(None);
    };
    let agent_session_id = started.agent_session_id;
    let native_session = execution.native_sessions.encode(PathNativeSessionValue {
        path: started.native_path,
        agent_session_id: Some(agent_session_id.clone()),
        model_endpoint_id: endpoint_id(request.endpoint.as_ref()).map(str::to_owned),
    });
    let native_seed_receipt = retarget_native_seed_receipt(
        request.source.native_seed_receipt.as_ref(),
        &agent_session_id,
    )?;
    Ok(Some(AgentEstablishedSession {
        agent_session_id,
        native_session,
        native_seed_receipt,
    }))
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        io,
        pin::pin,
    };

    use garcon_agents_common::auth::cli_login_controller::{CliLoginPty, CliLoginPtyEvent};
    use garcon_test_doubles::conformance_host;
    use tokio::{
        sync::{mpsc, oneshot},
        task::LocalSet,
    };

    use super::*;

    #[test]
    fn lifecycle_stop_reports_unconfirmed_app_server_and_login_exits_together() {
        let exits = |keys: &[&str]| -> Result<(), UnconfirmedProcessExit> {
            Err(UnconfirmedProcessExit::new(
                keys.iter().map(|key| (*key).to_owned()).collect(),
            ))
        };
        assert_eq!(combine_unconfirmed_exits(Ok(()), Ok(())), Ok(()));
        assert_eq!(
            combine_unconfirmed_exits(exits(&["thread"]), Ok(())),
            exits(&["thread"])
        );
        assert_eq!(
            combine_unconfirmed_exits(Ok(()), exits(&["PTY login"])),
            exits(&["PTY login"])
        );
        assert_eq!(
            combine_unconfirmed_exits(
                exits(&["thread", "app-server utility"]),
                exits(&["PTY login"])
            ),
            exits(&["PTY login", "app-server utility", "thread"])
        );
    }

    #[tokio::test]
    async fn lifecycle_stop_waits_for_the_device_login_writer_not_its_output() {
        drive_device_login_stop(true).await;
    }

    #[tokio::test]
    async fn lifecycle_stop_reports_an_unconfirmed_device_login_exit() {
        drive_device_login_stop(false).await;
    }

    async fn drive_device_login_stop(confirmed: bool) {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let host = conformance_host("codex", directory.path()).unwrap();
                let (output, events) = mpsc::unbounded_channel();
                let (exit, exited) = oneshot::channel();
                let term = Rc::new(Cell::new(false));
                let integration = create_integration(host, |_, logger| {
                    let mut options = CliLoginControllerOptions::new(
                        || {
                            Ok(CliLoginCommand {
                                executable: "synthetic-codex".into(),
                                args: Vec::new(),
                            })
                        },
                        CliLoginMode::DeviceCode,
                        logger,
                    );
                    let pty = RefCell::new(Some(CliLoginPty {
                        events,
                        exited: Box::pin(async move { exited.await.map_err(io::Error::other) }),
                        kill: Rc::new({
                            let term = term.clone();
                            move || {
                                term.set(true);
                                Ok(())
                            }
                        }),
                    }));
                    options.spawn_pty = Some(Rc::new(move |_, _| {
                        let pty = pty.take().unwrap();
                        Box::pin(async move { Ok(pty) })
                    }));
                    CliLoginController::new(options)
                });
                integration.lifecycle.start().await.unwrap();
                output
                    .send(CliLoginPtyEvent::Data(
                        "Visit https://auth.example/device\n WXYZ-1234\n".into(),
                    ))
                    .unwrap();
                let launched = integration
                    .auth
                    .as_ref()
                    .unwrap()
                    .login_capabilities()
                    .launch_login
                    .unwrap()
                    .launch_login()
                    .await
                    .unwrap();
                let mut stop = pin!(integration.lifecycle.stop());
                assert!(futures::poll!(&mut stop).is_pending());
                assert!(term.get());

                let account = directory.path().join("account-state");
                std::fs::write(&account, b"final state").unwrap();
                if confirmed {
                    exit.send(0).unwrap();
                    stop.await.unwrap();
                } else {
                    drop(exit);
                    let error = tokio::time::timeout(std::time::Duration::from_secs(2), stop)
                        .await
                        .expect("lost PTY observer blocked Codex shutdown")
                        .unwrap_err();
                    assert_eq!(
                        error
                            .downcast_ref::<UnconfirmedProcessExit>()
                            .unwrap()
                            .keys(),
                        [format!("PTY login {}", launched.session_id)],
                    );
                }
                assert_eq!(std::fs::read(account).unwrap(), b"final state");
                assert!(
                    !output.is_closed(),
                    "stop must not wait for the output drain"
                );
            })
            .await;
    }
}
