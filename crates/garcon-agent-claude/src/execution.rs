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
use garcon_base::event_loop::spawn_started;
use garcon_contract::{
    chat_modes::ClaudeThinkingMode, provider_proxy::ProviderProxyPolicy,
    transcript_seed::receipt_for_carried_context,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::{
        AgentExecutionAdmission, AgentProjectPathUpdatePreparation, AgentProjectPathUpdateRequest,
        AgentRunningSession, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    host::{AgentHost, AgentLogger, AgentProxyReader},
    producer::AgentEstablishedSession,
    resources::{ExecutorCallOptions, ExecutorResult},
    transcript::AgentNativeSessionRef,
};
use garcon_js::{OptionalNullable, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    claude_cli::ClaudeCli,
    config::ClaudeConfig,
    endpoint_runtime::{build_claude_endpoint_runtime, build_claude_host_environment},
    model_context::resolve_claude_model,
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
    pub async fn resolve(
        &self,
        signal: &tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        launch_proxy(self.profile.as_ref(), self.native.as_ref(), signal).await
    }

    pub async fn resolve_for_admission(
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
        } = request;
        assert_execution_open(context.admission.as_ref())?;
        resolve_claude_model(&context.model)?;
        let env_overrides = self.endpoint_environment(&context).await?;
        let agent_session_id = (self.new_session_id)();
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
            native_seed_receipt: receipt_for_carried_context(
                carried_context.as_ref(),
                &agent_session_id,
                None,
            )?,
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
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let AgentSessionConfiguration {
            permission_mode,
            thinking_mode,
            settings,
            ..
        } = update.configuration;
        self.runtime
            .set_internal_permission_mode(agent_session_id, permission_mode);
        self.runtime
            .set_internal_thinking_mode(agent_session_id, thinking_mode);
        self.runtime.set_internal_claude_thinking_mode(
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

fn execution_fields(
    native: Rc<dyn AgentProxyReader>,
    context: AgentRuntimeExecutionContext,
    command: String,
    images: Vec<garcon_contract::agent_execution::AgentAttachment>,
    env_overrides: Option<IndexMap<String, String>>,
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
mod tests {
    use garcon_agents_common::execution::runtime_events::ProviderRunOutcome;
    use garcon_contract::{
        agent_execution::AgentEndpointSelection,
        agent_integration::AgentSettingsEnvelope,
        api_providers::ApiProtocol,
        chat_modes::{PermissionMode, ThinkingMode},
        transcript_seed::CarriedContext,
    };
    use garcon_interface::{
        execution::AgentExecutionAdmission, host::AgentEnvironmentReader,
        transcript::AgentChatReference,
    };
    use garcon_test_doubles::conformance_host;
    use tokio::{sync::mpsc, task::LocalSet};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::config::create_claude_config;

    struct Environment(String);

    impl AgentEnvironmentReader for Environment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok((name == "CLAUDE_CONFIG_DIR").then(|| self.0.clone()))
        }
    }

    struct Admission(CancellationToken);

    #[async_trait(?Send)]
    impl AgentExecutionAdmission for Admission {
        fn signal(&self) -> &CancellationToken {
            &self.0
        }

        async fn mark_started(&self) -> ExecutorResult<()> {
            panic!("provider must not run a prompt")
        }
    }

    fn fixture(root: &std::path::Path) -> (ClaudeExecution, AgentRuntimeStartRequest) {
        let mut host = conformance_host("claude", root).unwrap();
        let config_home = root.join("config").to_string_lossy().into_owned();
        host.environment = Rc::new(Environment(config_home));
        let config = create_claude_config(host.environment.clone());
        let logger = host.logger.clone();
        let runtime = ClaudeCli::with_executable_reader(
            Rc::new(|| Err("synthetic executable read failure".into())),
            logger.clone(),
        );
        let provider = ClaudeExecution {
            host: Rc::new(host),
            runtime,
            native_sessions: Rc::new(PathNativeSessionCodec::new("claude")),
            logger,
            config,
            new_session_id: Rc::new(|| "synthetic-native-id".into()),
        };
        let request = AgentRuntimeStartRequest {
            context: AgentRuntimeExecutionContext {
                chat_id: "synthetic-chat".into(),
                project_path: root.to_string_lossy().into_owned(),
                model: "sonnet".into(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                settings: AgentSettingsEnvelope {
                    owner_id: "claude".into(),
                    schema_version: 1,
                    values: json!({"claudeThinkingMode":"auto"}).into(),
                },
                endpoint: None,
                run_id: "synthetic-run".into(),
                submission: None,
                admission: Rc::new(Admission(CancellationToken::new())),
            },
            prompt: "synthetic prompt".into(),
            attachments: Vec::new(),
            carried_context: Some(CarriedContext {
                prefix: "synthetic carried context\n".into(),
                summary_truncated: None,
            }),
        };
        (provider, request)
    }

    #[tokio::test]
    async fn publishes_the_native_binding_and_receipt_before_a_late_start_failure() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (provider, request) = fixture(root.path());
                let expected_receipt = receipt_for_carried_context(
                    request.carried_context.as_ref(),
                    "synthetic-native-id",
                    None,
                )
                .unwrap();
                let (publish, mut events) = mpsc::unbounded_channel();
                let established = provider
                    .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                    .await
                    .unwrap();
                let AgentRuntimeEvent::Session { session } = events.recv().await.unwrap() else {
                    panic!("expected binding before failure");
                };
                assert_eq!(session, established);
                assert_eq!(established.native_seed_receipt, expected_receipt);
                let native = provider
                    .native_sessions
                    .decode(session.native_session.as_ref())
                    .unwrap();
                assert_eq!(
                    native.agent_session_id.as_deref(),
                    Some("synthetic-native-id")
                );
                assert!(
                    std::path::Path::new(native.path.as_deref().unwrap())
                        .starts_with(root.path().join("config").join("projects"))
                );
                let AgentRuntimeEvent::RunEnded {
                    run_id,
                    outcome: ProviderRunOutcome::Failed { error: Some(error) },
                    ..
                } = events.recv().await.unwrap()
                else {
                    panic!("expected failed run after publication");
                };
                assert_eq!(run_id, "synthetic-run");
                assert_eq!(error.code, "PROVIDER_FAILURE");
                assert_eq!(
                    error.message.as_deref(),
                    Some("synthetic executable read failure")
                );
                assert!(provider.running_sessions().is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn refuses_non_anthropic_endpoints_before_creating_the_native_binding() {
        let root = tempfile::tempdir().unwrap();
        let (provider, mut request) = fixture(root.path());
        request.context.endpoint = Some(AgentEndpointSelection {
            proxy: Default::default(),
            api_provider_id: "synthetic-provider".into(),
            endpoint_id: "synthetic-endpoint".into(),
            provider_label: "Synthetic".into(),
            protocol: ApiProtocol::OpenAiCompatible,
            base_url: "https://synthetic.invalid".into(),
            model: "synthetic-model".into(),
            is_local: false,
            capabilities: None,
            headers: IndexMap::new(),
            credential: None,
        });
        let error = provider
            .start(request, Rc::new(|_| panic!("unexpected publication")))
            .await
            .unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::INVALID_ENDPOINT);
        assert_eq!(
            error.message,
            "Claude requires an Anthropic Messages endpoint"
        );
        assert!(!error.retryable);
        assert!(provider.running_sessions().is_empty());
    }

    #[tokio::test]
    async fn rejects_invalid_models_before_native_path_creation_runtime_admission_or_activation() {
        let root = tempfile::tempdir().unwrap();
        let (mut provider, mut request) = fixture(root.path());
        provider.new_session_id =
            Rc::new(|| panic!("invalid selection must not allocate a native session"));
        provider.runtime = ClaudeCli::with_executable_reader(
            Rc::new(|| panic!("invalid selection must not consult the executable")),
            provider.logger.clone(),
        );
        let (_, mut resume) = fixture(root.path());
        request.context.model = "custom[99k]".into();
        resume.context.model = request.context.model.clone();
        let publish: AgentRuntimePublisher =
            Rc::new(|_| panic!("invalid selection must not publish"));
        let start = provider.start(request, publish.clone()).await.unwrap_err();
        let resume = provider
            .resume(
                AgentRuntimeResumeRequest {
                    context: resume.context,
                    agent_session_id: "synthetic-native-id".into(),
                    native_session: None,
                    prompt: resume.prompt,
                    attachments: resume.attachments,
                },
                publish,
            )
            .await
            .unwrap_err();
        for failure in [start, resume] {
            assert_eq!(
                failure
                    .downcast_ref::<AgentIntegrationError>()
                    .unwrap()
                    .code,
                AgentIntegrationErrorCode::INVALID_SETTINGS,
            );
        }
        assert!(provider.running_sessions().is_empty());
        assert!(
            tokio::fs::read_dir(root.path())
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
    }

    fn path_update_request(
        context: AgentRuntimeExecutionContext,
        target: &std::path::Path,
        agent_session_id: Option<String>,
        native_session: Option<AgentNativeSessionRef>,
    ) -> AgentProjectPathUpdateRequest {
        AgentProjectPathUpdateRequest {
            chat: AgentChatReference {
                chat_id: context.chat_id,
                agent_id: "claude".into(),
                agent_session_id,
                project_path: context.project_path,
                model: context.model,
                native_session,
                carry_over_revision: "synthetic-carry".into(),
                native_seed_receipt: None,
                settings: context.settings,
            },
            next_project_path: target.to_str().unwrap().into(),
            signal: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn returns_a_relocated_native_session_while_preserving_the_endpoint_binding() {
        let root = tempfile::tempdir().unwrap();
        let previous = root.path().join("project-a");
        let next = root.path().join("project-b");
        for path in [&previous, &next] {
            tokio::fs::create_dir(path).await.unwrap();
        }
        let (provider, mut request) = fixture(root.path());
        request.context.project_path = previous.to_str().unwrap().into();
        let config_dir = root.path().join("config");
        let id = "synthetic-native-id";
        let source = create_claude_native_path(
            &request.context.project_path,
            id,
            &ClaudeNativePathOptions {
                home_dir: root.path().to_str().unwrap(),
                config_home_dir: config_dir.to_str(),
                logger: None,
            },
        )
        .await
        .unwrap();
        tokio::fs::create_dir_all(std::path::Path::new(&source).parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&source, "synthetic transcript\n")
            .await
            .unwrap();
        let encoded = provider.native_sessions.encode(PathNativeSessionValue {
            path: Some(source.clone()),
            agent_session_id: Some(id.into()),
            model_endpoint_id: Some("synthetic-endpoint".into()),
        });
        let prep = provider
            .prepare_project_path_update(path_update_request(
                request.context,
                &next,
                Some(id.into()),
                encoded,
            ))
            .await
            .unwrap()
            .unwrap();
        let envelope = prep.native_session();
        let native = provider
            .native_sessions
            .decode(envelope.as_option().copied())
            .unwrap();
        assert_eq!(native.agent_session_id.as_deref(), Some(id));
        assert_eq!(
            native.model_endpoint_id.as_deref(),
            Some("synthetic-endpoint")
        );
        let destination = native.path.unwrap();
        assert_ne!(destination, source);
        assert_eq!(
            tokio::fs::read_to_string(&destination).await.unwrap(),
            "synthetic transcript\n"
        );
        prep.rollback().await.unwrap();
        assert!(!tokio::fs::try_exists(&destination).await.unwrap());
        assert_eq!(
            tokio::fs::read_to_string(source).await.unwrap(),
            "synthetic transcript\n"
        );
    }

    #[tokio::test]
    async fn does_not_require_a_native_transcript_for_an_unstarted_chat() {
        let root = tempfile::tempdir().unwrap();
        let (provider, request) = fixture(root.path());
        let result = provider
            .prepare_project_path_update(path_update_request(
                request.context,
                &root.path().join("next"),
                None,
                None,
            ))
            .await
            .unwrap();
        assert!(result.is_none());
        assert!(!root.path().join("config").exists());
    }

    #[cfg(unix)]
    fn version_process(
        exit: oneshot::Receiver<i32>,
    ) -> crate::cli_process_transport::ClaudeSubprocess {
        crate::cli_process_transport::ClaudeSubprocess {
            stdin: None,
            stdout: Some(Box::pin(&b"2.1.238 (Claude Code)\n"[..])),
            stderr: None,
            exited: Box::pin(async move { Ok(exit.await.unwrap()) }),
            pid: None,
            kill: Rc::new(|_| panic!("fixture version probe should settle on its own")),
        }
    }

    #[cfg(unix)]
    async fn assert_failed_start(
        events: &mut mpsc::UnboundedReceiver<AgentRuntimeEvent>,
        expected_run: &str,
        expected_message: &str,
    ) {
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        let AgentRuntimeEvent::RunEnded {
            run_id,
            outcome: ProviderRunOutcome::Failed { error: Some(error) },
            ..
        } = event
        else {
            panic!("expected exactly one failed run");
        };
        assert_eq!(run_id, expected_run);
        assert_eq!(error.code, "PROVIDER_FAILURE");
        assert_eq!(error.message.as_deref(), Some(expected_message));
        assert!(events.try_recv().is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_registers_activates_and_publishes_before_it_returns() {
        use std::cell::Cell;

        use crate::cli_process_transport::override_subprocess_spawn;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut provider, mut request) = fixture(root.path());
                request.context.project_path.clear();
                provider.runtime =
                    ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
                let (exit, exited) = oneshot::channel();
                let process = RefCell::new(Some(version_process(exited)));
                let probed = Rc::new(Cell::new(false));
                let _spawn = override_subprocess_spawn(Rc::new({
                    let probed = probed.clone();
                    move |options| {
                        assert_eq!(options.arguments, ["--version"]);
                        probed.set(true);
                        Ok(process.take().unwrap())
                    }
                }));
                let (publish, mut events) = mpsc::unbounded_channel();
                let established = provider
                    .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                    .await
                    .unwrap();
                let running = provider.running_sessions();
                assert_eq!(running.len(), 1, "start has not registered the active turn");
                assert_eq!(running[0].agent_session_id, "synthetic-native-id");
                let AgentRuntimeEvent::Session { session } = events.try_recv().unwrap() else {
                    panic!("start must publish its binding before yielding");
                };
                assert!(probed.get(), "compatibility probing has not started");
                assert_eq!(session, established);

                exit.send(5).unwrap();
                assert_failed_start(
                    &mut events,
                    "synthetic-run",
                    "Claude CLI version probe exited with code 5",
                )
                .await;
                assert!(provider.running_sessions().is_empty());
                provider.runtime.shutdown().await.unwrap();
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_after_a_cached_version_check_activates_before_it_launches() {
        use std::cell::Cell;

        use crate::cli_process_transport::override_subprocess_spawn;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut provider, request) = fixture(root.path());
                provider.runtime =
                    ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
                let (exit, exited) = oneshot::channel();
                let version = RefCell::new(Some(version_process(exited)));
                let activated = Rc::new(Cell::new(false));
                let launched_after_activation = Rc::new(Cell::new(None));
                let _spawn = override_subprocess_spawn(Rc::new({
                    let activated = activated.clone();
                    let launched_after_activation = launched_after_activation.clone();
                    move |options| {
                        if options.arguments == ["--version"] {
                            return Ok(version.take().unwrap());
                        }
                        launched_after_activation.set(Some(activated.get()));
                        Err(std::io::Error::other("synthetic session launch refusal"))
                    }
                }));
                exit.send(0).unwrap();
                provider
                    .runtime
                    .version_probe
                    .assert_compatible(std::ffi::OsStr::new("synthetic-cli"))
                    .await
                    .unwrap();

                let started = provider
                    .runtime
                    .start_claude_cli_session(ClaudeStartRequest {
                        agent_session_id: "synthetic-native-id".into(),
                        on_session_activated: Some(Rc::new({
                            let activated = activated.clone();
                            move || activated.set(true)
                        })),
                        execution: execution_fields(
                            Rc::new(garcon_interface::host::InheritProxy),
                            request.context,
                            request.prompt,
                            request.attachments,
                            None,
                            Rc::new(|_| {}),
                        ),
                    })
                    .await;
                assert_eq!(
                    started.unwrap_err().to_string(),
                    "synthetic session launch refusal"
                );
                assert_eq!(launched_after_activation.get(), Some(true));
                provider.runtime.shutdown().await.unwrap();
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn emits_an_exact_terminal_when_startup_admission_is_aborted_after_detachment() {
        use crate::cli_process_transport::override_subprocess_spawn;
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut provider, mut request) = fixture(root.path());
                provider.runtime =
                    ClaudeCli::new(Rc::new(|| "synthetic-cli".into()), provider.logger.clone());
                let cancelled = CancellationToken::new();
                request.context.admission = Rc::new(Admission(cancelled.clone()));
                let (exit, exited) = oneshot::channel();
                let process = RefCell::new(Some(version_process(exited)));
                let _spawn = override_subprocess_spawn(Rc::new(move |options| {
                    assert_eq!(options.arguments, ["--version"]);
                    Ok(process.take().unwrap())
                }));
                let (publish, mut events) = mpsc::unbounded_channel();
                let established = provider
                    .start(request, Rc::new(move |event| publish.send(event).unwrap()))
                    .await
                    .unwrap();
                let Some(AgentRuntimeEvent::Session { session }) = events.recv().await else {
                    panic!("expected native binding before abort");
                };
                assert_eq!(session, established);
                cancelled.cancel();
                exit.send(0).unwrap();
                assert_failed_start(&mut events, "synthetic-run", "The operation was aborted.")
                    .await;
                assert!(provider.running_sessions().is_empty());
                provider.runtime.shutdown().await.unwrap();
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tlv5_l07_07_claude_unit_01_keeps_a_delayed_failed_start_on_the_publisher_that_created_it()
     {
        use crate::cli_process_transport::override_subprocess_spawn;
        use std::cell::Cell;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut provider, first) = fixture(root.path());
                let (_, mut replacement) = fixture(root.path());
                let binaries = Cell::new(0);
                provider.runtime = ClaudeCli::new(
                    Rc::new(move || {
                        binaries.set(binaries.get() + 1);
                        format!("synthetic-cli-{}", binaries.get()).into()
                    }),
                    provider.logger.clone(),
                );
                let sessions = Cell::new(0);
                provider.new_session_id = Rc::new(move || {
                    sessions.set(sessions.get() + 1);
                    format!("synthetic-native-{}", sessions.get())
                });
                replacement.context.run_id = "run-replacement".into();
                let (first_exit, first_exited) = oneshot::channel();
                let (replacement_exit, replacement_exited) = oneshot::channel();
                let processes = RefCell::new([
                    Some(version_process(first_exited)),
                    Some(version_process(replacement_exited)),
                ]);
                let _spawn = override_subprocess_spawn(Rc::new(move |options| {
                    assert_eq!(options.arguments, ["--version"]);
                    let index = if options.executable == "synthetic-cli-1" {
                        0
                    } else {
                        1
                    };
                    Ok(processes.borrow_mut()[index].take().unwrap())
                }));
                let (publish_first, mut first_events) = mpsc::unbounded_channel();
                let (publish_replacement, mut replacement_events) = mpsc::unbounded_channel();
                provider
                    .start(
                        first,
                        Rc::new(move |event| publish_first.send(event).unwrap()),
                    )
                    .await
                    .unwrap();
                provider
                    .start(
                        replacement,
                        Rc::new(move |event| publish_replacement.send(event).unwrap()),
                    )
                    .await
                    .unwrap();
                assert!(matches!(
                    first_events.recv().await,
                    Some(AgentRuntimeEvent::Session { .. })
                ));
                assert!(matches!(
                    replacement_events.recv().await,
                    Some(AgentRuntimeEvent::Session { .. })
                ));

                first_exit.send(5).unwrap();
                assert_failed_start(
                    &mut first_events,
                    "synthetic-run",
                    "Claude CLI version probe exited with code 5",
                )
                .await;
                assert!(replacement_events.try_recv().is_err());
                replacement_exit.send(6).unwrap();
                assert_failed_start(
                    &mut replacement_events,
                    "run-replacement",
                    "Claude CLI version probe exited with code 6",
                )
                .await;
                assert!(first_events.try_recv().is_err());
                assert!(provider.running_sessions().is_empty());
                provider.runtime.shutdown().await.unwrap();
            })
            .await;
    }
}
