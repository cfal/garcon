use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_agents_common::{
    execution::{
        admission::assert_execution_open,
        provider_proxy::{launch_proxy, launch_proxy_for_admission},
        resolve_endpoint::resolve_agent_endpoint_with_admission,
        runtime_events::{
            AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimeExecutionContext,
            AgentRuntimePublisher, AgentRuntimeResumeRequest, AgentRuntimeStartRequest,
            runtime_operation,
        },
    },
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_base::{event_loop::spawn_started, log::AgentLogger};
use garcon_contract::{
    chat_modes::ClaudeThinkingMode,
    provider_proxy::ProviderProxyPolicy,
    transcript_seed::{MissingNativeSeedSessionId, NativeSeedReceipt, receipt_for_carried_context},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::{
        AgentExecutionAdmission, AgentProjectPathUpdatePreparation, AgentProjectPathUpdateRequest,
        AgentRunningSession, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    host::{AgentHost, AgentProxyReader},
    producer::AgentEstablishedSession,
    resources::{ExecutorCallOptions, ExecutorResult},
    transcript::AgentNativeSessionRef,
};
use garcon_js::{OptionalNullable, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    cli::ClaudeCli,
    config::ClaudeConfig,
    endpoint_runtime::{build_claude_endpoint_runtime, build_claude_host_environment},
    model_context::resolve_claude_model,
    native_fork::{ClaudeNativeForkPlan, decode_native_fork_plan},
    native_path::{
        ClaudeNativePathOptions, ClaudeNativeSessionRelocation, create_claude_native_path,
        prepare_claude_native_session_relocation,
    },
    runtime_types::{
        ClaudeExecutionRequest, ClaudeProjectPathUpdate, ClaudeResumeRequest, ClaudeStartRequest,
        assert_claude_execution_open,
    },
};

pub(crate) struct ClaudeLaunchProxy {
    pub profile: Option<ProviderProxyPolicy>,
    pub native: Rc<dyn AgentProxyReader>,
}

impl ClaudeLaunchProxy {
    pub(crate) async fn resolve(
        &self,
        signal: &tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        launch_proxy(self.profile.as_ref(), self.native.as_ref(), signal).await
    }

    pub(crate) async fn resolve_for_admission(
        &self,
        admission: Option<&dyn AgentExecutionAdmission>,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        assert_claude_execution_open(admission)?;
        launch_proxy_for_admission(self.profile.as_ref(), self.native.as_ref(), admission).await
    }
}

impl Default for ClaudeLaunchProxy {
    fn default() -> Self {
        Self {
            profile: None,
            native: Rc::new(garcon_interface::host::InheritProxy),
        }
    }
}

pub(crate) struct ClaudeExecution {
    pub host: Rc<AgentHost>,
    pub runtime: Rc<ClaudeCli>,
    pub native_sessions: Rc<PathNativeSessionCodec>,
    pub logger: Rc<dyn AgentLogger>,
    pub config: ClaudeConfig,
    pub new_session_id: Rc<dyn Fn() -> String>,
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for ClaudeExecution {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let AgentRuntimeStartRequest {
            context,
            prompt,
            attachments,
            carried_context,
            native_fork,
        } = request;
        assert_execution_open(context.admission.as_ref())?;
        resolve_claude_model(&context.model)?;
        let native_fork = native_fork
            .as_ref()
            .map(|plan| {
                decode_native_fork_plan(
                    plan,
                    &context.chat_id,
                    context
                        .endpoint
                        .as_ref()
                        .map(|endpoint| endpoint.endpoint_id.as_str()),
                    carried_context.is_some(),
                )
            })
            .transpose()?;
        let env_overrides = self.endpoint_environment(&context).await?;
        let agent_session_id = native_fork
            .as_ref()
            .map(|plan| plan.target_session_id.clone())
            .unwrap_or_else(|| (self.new_session_id)());
        let home_dir = system_home_dir();
        let native_path = create_claude_native_path(
            &context.project_path,
            &agent_session_id,
            &ClaudeNativePathOptions {
                home_dir: &home_dir,
                config_home_dir: env_overrides
                    .as_ref()
                    .and_then(|env| env.get("CLAUDE_CONFIG_DIR").map(String::as_str)),
                logger: Some(self.logger.clone()),
            },
        )
        .await;
        assert_execution_open(context.admission.as_ref())?;
        let native_seed_receipt = start_native_seed_receipt(
            native_fork.as_ref(),
            carried_context.as_ref(),
            &agent_session_id,
        )?;
        let established = AgentEstablishedSession {
            agent_session_id: agent_session_id.clone(),
            native_session: self.native_sessions.encode(PathNativeSessionValue {
                path: native_path,
                agent_session_id: Some(agent_session_id.clone()),
                model_endpoint_id: context
                    .endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.endpoint_id.clone()),
            }),
            native_seed_receipt,
        };
        let command = match carried_context {
            Some(carried) => carried.prefix + &prompt,
            None => prompt,
        };
        let (activated, activation) = oneshot::channel::<ExecutorResult<()>>();
        let activated = Rc::new(RefCell::new(Some(activated)));
        let execution = execution_fields(
            self.host.proxy.clone(),
            context,
            command,
            attachments,
            env_overrides,
            established.native_session.clone(),
            publish.clone(),
        );
        let operation = execution.operation.clone();
        let chat_id = execution.chat_id.clone();
        let on_session_activated = {
            let activated = activated.clone();
            let established = established.clone();
            Rc::new(move || {
                publish(AgentRuntimeEvent::Session {
                    session: established.clone(),
                });
                if let Some(activated) = activated.take() {
                    let _ = activated.send(Ok(()));
                }
            })
        };
        let request = ClaudeStartRequest {
            execution,
            agent_session_id: agent_session_id.clone(),
            on_session_activated: Some(on_session_activated),
            native_fork,
        };
        let runtime = self.runtime.clone();
        let logger = self.logger.clone();
        let start = spawn_started({
            let runtime = runtime.clone();
            async move { runtime.start_claude_cli_session(request).await }
        });
        tokio::task::spawn_local(async move {
            if let Ok(Err(error)) = start.await {
                let message = error.to_string();
                let fields: IndexMap<String, Opaque> = IndexMap::from([
                    ("chatId".into(), json!(chat_id).into()),
                    ("error".into(), json!(message).into()),
                ]);
                logger.error("Claude session start failed", Some(&fields));
                runtime.fail_claude_internal_session(&agent_session_id, message, operation);
                if let Some(activated) = activated.take() {
                    let _ = activated.send(Err(error));
                }
            }
        });
        activation.await??;
        Ok(established)
    }

    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        resolve_claude_model(&request.context.model)?;
        self.native_sessions
            .decode(request.native_session.as_ref())?;
        let env_overrides = self.endpoint_environment(&request.context).await?;
        self.runtime
            .run_claude_turn(ClaudeResumeRequest {
                execution: execution_fields(
                    self.host.proxy.clone(),
                    request.context,
                    request.prompt,
                    request.attachments,
                    env_overrides,
                    request.native_session,
                    publish,
                ),
                agent_session_id: request.agent_session_id,
            })
            .await
    }

    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool> {
        self.runtime.abort_session(agent_session_id).await
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.runtime.running_sessions()
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for ClaudeExecution {
    async fn apply(
        &self,
        agent_session_id: &str,
        update: AgentSessionConfigurationUpdate,
        _previous: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.runtime
            .apply_configuration(agent_session_id, update, options)
            .await
    }
}

impl ClaudeCli {
    pub(crate) async fn apply_configuration(
        self: &Rc<Self>,
        agent_session_id: &str,
        update: AgentSessionConfigurationUpdate,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let Some(session) = self.session(agent_session_id) else {
            return Ok(());
        };
        let AgentSessionConfiguration {
            permission_mode,
            thinking_mode,
            settings,
            ..
        } = update.configuration;
        if update.permission_mode_explicit {
            self.set_internal_permission_mode(&session, permission_mode, options)
                .await?;
        }
        self.set_internal_thinking_mode(agent_session_id, thinking_mode);
        self.set_internal_claude_thinking_mode(
            agent_session_id,
            claude_thinking_mode(&settings.values["claudeThinkingMode"]),
        );
        Ok(())
    }
}

impl ClaudeExecution {
    async fn endpoint_environment(
        &self,
        context: &AgentRuntimeExecutionContext,
    ) -> ExecutorResult<Option<IndexMap<String, String>>> {
        let endpoint = resolve_agent_endpoint_with_admission(
            self.host.api_providers.as_ref(),
            context.endpoint.clone(),
            context.admission.as_ref(),
        )
        .await?;
        let mut environment = build_claude_host_environment(&self.config)?;
        if let Some(endpoint) = endpoint {
            let runtime = build_claude_endpoint_runtime(&endpoint)?.ok_or_else(invalid_endpoint)?;
            environment
                .get_or_insert_with(IndexMap::new)
                .extend(runtime.env_overrides);
        }
        Ok(environment)
    }

    pub(crate) async fn prepare_project_path_update(
        &self,
        request: AgentProjectPathUpdateRequest,
    ) -> ExecutorResult<Option<Rc<dyn AgentProjectPathUpdatePreparation>>> {
        check_signal(&request.signal)?;
        let Some(agent_session_id) = request.chat.agent_session_id.filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let native = self
            .native_sessions
            .decode(request.chat.native_session.as_ref())?;
        self.runtime
            .prepare_claude_project_path_update(ClaudeProjectPathUpdate {
                chat_id: request.chat.chat_id,
                agent_session_id: Some(agent_session_id.clone()),
            })
            .await?;
        check_signal(&request.signal)?;
        let home_dir = system_home_dir();
        let config_home_dir = self.config.config_home_dir()?;
        let relocation = prepare_claude_native_session_relocation(
            &request.chat.project_path,
            &request.next_project_path,
            &agent_session_id,
            native.path.as_deref(),
            &ClaudeNativePathOptions {
                home_dir: &home_dir,
                config_home_dir: config_home_dir.as_deref(),
                logger: Some(self.logger.clone()),
            },
        )
        .await?;
        let native_session = self.native_sessions.encode(PathNativeSessionValue {
            path: Some(relocation.native_path.clone()),
            agent_session_id: Some(agent_session_id),
            model_endpoint_id: native.model_endpoint_id,
        });
        Ok(Some(Rc::new(Relocation {
            native_session,
            relocation,
        })))
    }
}

struct Relocation {
    native_session: Option<AgentNativeSessionRef>,
    relocation: ClaudeNativeSessionRelocation,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Relocation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        OptionalNullable::from(self.native_session.as_ref())
    }

    async fn commit(&self) -> ExecutorResult<()> {
        self.relocation.commit().await?;
        Ok(())
    }

    async fn rollback(&self) -> ExecutorResult<()> {
        self.relocation.rollback().await?;
        Ok(())
    }
}

fn start_native_seed_receipt(
    native_fork: Option<&ClaudeNativeForkPlan>,
    carried_context: Option<&garcon_contract::transcript_seed::CarriedContext>,
    agent_session_id: &str,
) -> Result<Option<NativeSeedReceipt>, MissingNativeSeedSessionId> {
    if let Some(plan) = native_fork {
        return Ok(plan.native_seed_receipt.clone());
    }
    receipt_for_carried_context(carried_context, agent_session_id, None)
}

fn execution_fields(
    native: Rc<dyn AgentProxyReader>,
    context: AgentRuntimeExecutionContext,
    command: String,
    images: Vec<garcon_contract::agent_execution::AgentAttachment>,
    env_overrides: Option<IndexMap<String, String>>,
    native_session: Option<AgentNativeSessionRef>,
    publish: AgentRuntimePublisher,
) -> ClaudeExecutionRequest {
    ClaudeExecutionRequest {
        proxy: ClaudeLaunchProxy {
            native,
            profile: context.endpoint.map(|endpoint| endpoint.proxy),
        },
        chat_id: context.chat_id,
        project_path: context.project_path,
        model: context.model,
        permission_mode: context.permission_mode,
        thinking_mode: context.thinking_mode,
        claude_thinking_mode: Some(claude_thinking_mode(
            &context.settings.values["claudeThinkingMode"],
        )),
        execution_admission: Some(context.admission),
        command,
        images,
        env_overrides,
        native_session,
        operation: runtime_operation(context.run_id, publish),
    }
}

fn claude_thinking_mode(value: &Value) -> ClaudeThinkingMode {
    match value.as_str() {
        Some("on") => ClaudeThinkingMode::On,
        Some("off") => ClaudeThinkingMode::Off,
        _ => ClaudeThinkingMode::Auto,
    }
}

pub(crate) fn invalid_endpoint() -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::INVALID_ENDPOINT,
        "Claude requires an Anthropic Messages endpoint",
        false,
        None,
    )
}

pub(crate) fn check_signal(signal: &tokio_util::sync::CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(garcon_base::errors::abort_error());
    }
    Ok(())
}

pub(crate) fn system_home_dir() -> String {
    std::env::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
