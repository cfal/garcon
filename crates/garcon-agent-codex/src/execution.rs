use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_agents_common::{
    execution::{
        control_adapters::RuntimeSteering,
        resolve_endpoint::resolve_agent_endpoint,
        runtime_events::{
            AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimeExecutionContext,
            AgentRuntimePublisher, AgentRuntimeResumeRequest, AgentRuntimeStartRequest,
            RuntimeSteerRequest, RuntimeSteerTarget,
        },
    },
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    api_providers::ApiProtocol,
    chat_modes::ThinkingMode,
    models::GPT_6_3_ASTRA_MODEL,
    transcript_seed::{CarriedContext, receipt_for_carried_context},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    execution::{
        AgentConfigurationValidation, AgentRunningSession, AgentSessionConfiguration,
        AgentSessionConfigurationUpdate, AgentSessionConfigurationUpdates,
    },
    host::AgentHost,
    producer::AgentEstablishedSession,
    resources::{ExecutorCallOptions, ExecutorResult},
    services::AgentSteerResult,
};
use indexmap::IndexMap;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use tokio_util::sync::CancellationToken;

use crate::{
    app_server::{
        endpoint_runtime::{
            assert_codex_session_endpoint, build_codex_app_server_endpoint_runtime,
            build_codex_host_environment, build_codex_host_provider_config,
        },
        operation_routes::codex_operation,
        request_builders::{
            CodexThreadConfiguration, ThreadActivationSettings, map_thinking_mode_to_codex_effort,
        },
        runtime::managed::CodexAppServerRuntime,
    },
    async_questions::codex_question_reply_input,
    build::prepare_compiled_runtime::CompiledCodexModelCatalog,
    codex_auth::CodexAuthStatusResolver,
    config::CodexConfig,
    runtime_types::{
        CodexExecutionRequest, CodexProviderConfig, CodexResumeRequest, CodexStartRequest,
        CodexStartedSession, restore_admission_abort,
    },
    service_tier::{CodexSpeed, codex_speed},
};

pub(crate) fn validate_effort(model: &str, mode: ThinkingMode) -> ExecutorResult<()> {
    if mode == ThinkingMode::Persistent && model.rsplit(':').next() != Some(GPT_6_3_ASTRA_MODEL) {
        return Err(AgentIntegrationError::new(
            Code::INVALID_SETTINGS,
            "Persistent reasoning requires GPT-6.3-Astra. Select another effort before switching models.",
            false,
            None,
        )
        .into());
    }
    Ok(())
}

pub(crate) struct CodexExecution {
    pub(crate) host: Rc<AgentHost>,
    pub(crate) runtime: CodexAppServerRuntime,
    pub(crate) native_sessions: Rc<PathNativeSessionCodec>,
    pub(crate) config: CodexConfig,
    pub(crate) auth: Rc<CodexAuthStatusResolver>,
    pub(crate) model_catalog: Mutex<Option<CompiledCodexModelCatalog>>,
    pub(crate) model_catalog_closed: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentConfigurationValidation for CodexExecution {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        validate_effort(&configuration.model, configuration.thinking_mode)
    }
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for CodexExecution {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let configuration = self.runtime_configuration(&request.context).await?;
        let speed = codex_speed(&request.context.settings)?;
        let command = format!(
            "{}{}",
            request
                .carried_context
                .as_ref()
                .map_or("", |context| context.prefix.as_str()),
            reply_input(&request.context, &request.prompt)?
        );
        let execution = execution_request(
            request.context,
            command,
            request.attachments,
            configuration,
            speed,
            publish.clone(),
        );
        let endpoint_id = execution.model_endpoint_id.clone();
        let established = Rc::new(RefCell::new(None::<AgentEstablishedSession>));
        let publish_started = {
            let established = established.clone();
            let native_sessions = self.native_sessions.clone();
            let endpoint_id = endpoint_id.clone();
            let carried_context = request.carried_context.clone();
            Rc::new(move |started: CodexStartedSession| -> ExecutorResult<()> {
                if established.borrow().is_none() {
                    let session = established_session(
                        &native_sessions,
                        started,
                        endpoint_id.clone(),
                        carried_context.as_ref(),
                    )?;
                    established.replace(Some(session.clone()));
                    publish(AgentRuntimeEvent::Session { session });
                }
                Ok(())
            })
        };
        let started = self
            .runtime
            .start_session(CodexStartRequest {
                execution,
                on_session_activated: Some(publish_started.clone()),
            })
            .await?;
        let early = established.borrow().clone();
        if let Some(mut early) = early
            && early.agent_session_id == started.agent_session_id
        {
            early.native_session = self.native_sessions.encode(PathNativeSessionValue {
                path: started.native_path,
                agent_session_id: Some(started.agent_session_id),
                model_endpoint_id: endpoint_id,
            });
            return Ok(early);
        }
        publish_started(started)?;
        established
            .take()
            .ok_or_else(|| "Codex session activation was not published".into())
    }

    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        self.runtime
            .run_turn(self.prepare_resume(request, publish).await?)
            .await
    }

    async fn abort(&self, thread_id: &str) -> ExecutorResult<bool> {
        Ok(self.runtime.abort(thread_id).await)
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.runtime.running_sessions()
    }
}

impl CodexExecution {
    pub(crate) async fn compact(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        self.runtime
            .compact(self.prepare_resume(request, publish).await?)
            .await
    }

    async fn prepare_resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<CodexResumeRequest> {
        let native = self
            .native_sessions
            .decode(request.native_session.as_ref())?;
        assert_codex_session_endpoint(
            native.model_endpoint_id.as_deref(),
            endpoint_id(request.context.endpoint.as_ref()),
        )?;
        let configuration = self.runtime_configuration(&request.context).await?;
        let speed = codex_speed(&request.context.settings)?;
        let command = reply_input(&request.context, &request.prompt)?;
        Ok(CodexResumeRequest {
            execution: execution_request(
                request.context,
                command,
                request.attachments,
                configuration,
                speed,
                publish,
            ),
            agent_session_id: request.agent_session_id,
            native_path: native.path,
        })
    }

    async fn runtime_configuration(
        &self,
        context: &AgentRuntimeExecutionContext,
    ) -> ExecutorResult<CodexRuntimeConfiguration> {
        validate_effort(&context.model, context.thinking_mode)?;
        let admission = context.admission.as_ref();
        let signal = admission.signal();
        let endpoint = self
            .endpoint_configuration(context.endpoint.as_ref(), signal)
            .await
            .map_err(|error| restore_admission_abort(Some(admission), error))?;
        let env = build_codex_host_environment(&self.config)?;
        let codex_config = match endpoint {
            Some(config) => Some(config),
            None => {
                let auth = self
                    .auth
                    .current(signal)
                    .await
                    .map_err(|error| restore_admission_abort(Some(admission), error))?;
                self.host_provider_configuration(auth.kind.as_str()).await?
            }
        };
        Ok(CodexRuntimeConfiguration { env, codex_config })
    }

    pub(crate) async fn endpoint_configuration(
        &self,
        endpoint: Option<&AgentEndpointSelection>,
        signal: &CancellationToken,
    ) -> ExecutorResult<Option<CodexProviderConfig>> {
        let Some(endpoint) =
            resolve_agent_endpoint(self.host.api_providers.as_ref(), endpoint.cloned(), signal)
                .await?
        else {
            return Ok(None);
        };
        let invalid_endpoint = || {
            AgentIntegrationError::new(
                Code::INVALID_ENDPOINT,
                "Codex requires an OpenAI-compatible endpoint",
                false,
                None,
            )
        };
        if endpoint.selection.protocol != ApiProtocol::OpenAiCompatible
            || !endpoint
                .selection
                .capabilities
                .is_some_and(|capabilities| capabilities.responses)
        {
            return Err(invalid_endpoint().into());
        }
        let catalog = self.model_catalog().await?;
        let runtime = build_codex_app_server_endpoint_runtime(&endpoint, &catalog)
            .await?
            .ok_or_else(invalid_endpoint)?;
        Ok(Some(runtime.codex_config))
    }

    pub(crate) async fn host_provider_configuration(
        &self,
        auth_kind: &str,
    ) -> ExecutorResult<Option<CodexProviderConfig>> {
        if !matches!(auth_kind, "api-key" | "external") {
            return Ok(None);
        }
        let catalog = self.model_catalog().await?;
        build_codex_host_provider_config(auth_kind, &catalog).await
    }

    async fn model_catalog(
        &self,
    ) -> ExecutorResult<MappedMutexGuard<'_, CompiledCodexModelCatalog>> {
        let mut catalog = self.model_catalog.lock().await;
        if self.model_catalog_closed.get() {
            return Err("Codex model catalog has shut down".into());
        }
        if catalog.is_none() {
            *catalog = Some(CompiledCodexModelCatalog::prepare().await?);
        }
        MutexGuard::try_map(catalog, Option::as_mut)
            .map_err(|_| "Codex model catalog is unavailable".into())
    }

    pub(crate) async fn close_model_catalog(&self) -> ExecutorResult<()> {
        self.model_catalog_closed.set(true);
        let catalog = self.model_catalog.lock().await.take();
        if let Some(catalog) = catalog {
            catalog.close().await?;
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for CodexExecution {
    async fn apply(
        &self,
        thread_id: &str,
        update: AgentSessionConfigurationUpdate,
        previous: AgentSessionConfiguration,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let Some(source_endpoint_id) = self.runtime.source_endpoint_id(thread_id) else {
            return Ok(());
        };
        let next = update.configuration;
        assert_codex_session_endpoint(
            source_endpoint_id.as_deref(),
            endpoint_id(next.endpoint.as_ref()),
        )?;
        if next.model == previous.model
            && next.permission_mode == previous.permission_mode
            && next.thinking_mode == previous.thinking_mode
            && endpoint_id(next.endpoint.as_ref()) == endpoint_id(previous.endpoint.as_ref())
        {
            return Ok(());
        }
        let effort = |configuration: &AgentSessionConfiguration| {
            map_thinking_mode_to_codex_effort(
                Some(configuration.thinking_mode),
                Some(&configuration.model),
            )
        };
        if effort(&previous).is_some() && effort(&next).is_none() {
            if !self.runtime.is_running(thread_id) {
                return Ok(());
            }
            return Err(AgentIntegrationError::new(
                Code::INVALID_SETTINGS,
                "Codex cannot clear a concrete reasoning effort during an active turn",
                false,
                None,
            )
            .into());
        }
        self.runtime
            .update_session_settings(
                thread_id,
                &CodexThreadConfiguration {
                    model: next.model,
                    permission_mode: next.permission_mode,
                    thinking_mode: Some(next.thinking_mode),
                },
            )
            .await
    }
}

#[async_trait(?Send)]
impl RuntimeSteering for CodexAppServerRuntime {
    fn capture_target(&self, thread_id: &str) -> Option<RuntimeSteerTarget> {
        self.capture_steer_target(thread_id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        CodexAppServerRuntime::steer(self, request).await
    }
}

fn established_session(
    codec: &PathNativeSessionCodec,
    started: CodexStartedSession,
    endpoint_id: Option<String>,
    carried: Option<&CarriedContext>,
) -> ExecutorResult<AgentEstablishedSession> {
    let agent_session_id = started.agent_session_id;
    let native_seed_receipt = receipt_for_carried_context(carried, &agent_session_id, None)?;
    let native_session = codec.encode(PathNativeSessionValue {
        path: started.native_path,
        agent_session_id: Some(agent_session_id.clone()),
        model_endpoint_id: endpoint_id,
    });
    Ok(AgentEstablishedSession {
        agent_session_id,
        native_session,
        native_seed_receipt,
    })
}

struct CodexRuntimeConfiguration {
    env: IndexMap<String, String>,
    codex_config: Option<CodexProviderConfig>,
}

fn execution_request(
    context: AgentRuntimeExecutionContext,
    command: String,
    attachments: Vec<AgentAttachment>,
    configuration: CodexRuntimeConfiguration,
    speed: CodexSpeed,
    publish: AgentRuntimePublisher,
) -> CodexExecutionRequest {
    CodexExecutionRequest {
        activation: ThreadActivationSettings {
            model: context.model,
            project_path: context.project_path,
            permission_mode: context.permission_mode,
            speed: Some(speed),
            codex_config: configuration.codex_config,
        },
        thinking_mode: Some(context.thinking_mode),
        model_endpoint_id: context.endpoint.map(|endpoint| endpoint.endpoint_id),
        client_message_id: None,
        admission: Some(context.admission),
        command,
        images: attachments,
        env_overrides: Some(configuration.env),
        operation: codex_operation(&context.chat_id, &context.run_id, publish),
    }
}

fn reply_input(context: &AgentRuntimeExecutionContext, prompt: &str) -> ExecutorResult<String> {
    Ok(codex_question_reply_input(
        prompt,
        context
            .submission
            .as_ref()
            .and_then(|submission| submission.question_reply.as_ref()),
    )?)
}

pub(crate) fn endpoint_id(selection: Option<&AgentEndpointSelection>) -> Option<&str> {
    selection.map(|endpoint| endpoint.endpoint_id.as_str())
}
