//! Ports `server-agents/cursor/src/index.ts` (TypeScript reference).

use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_common::{
    acp::{
        agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
        execution::AcpExecution,
        shutdown::AcpShutdown,
    },
    catalog::model_catalog::ModelCatalog,
    execution::{
        producer_adapter::create_agent_producer_adapter,
        project_path_adapter::create_agent_project_path_updates,
    },
    lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
    logging::scoped_agent_logger::create_scoped_agent_logger,
    migration::version_1_record_migration::Version1RecordMigration,
    native_session::{
        evidence_source::{
            AgentNativeEvidenceRequest, AgentNativeEvidenceSnapshot, AgentNativeEvidenceSource,
        },
        native_history_import::{create_history_import, create_native_history_import},
        path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
    },
    shared::single_query_control::{run_isolated_single_query, single_query_runtime_options},
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    agent_execution::AgentAuthStatus,
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    chat_modes::{PERMISSION_MODE_VALUES, PermissionMode, THINKING_MODE_VALUES},
};
use garcon_interface::{
    host::AgentHost,
    integration::{AGENT_INTEGRATION_API_VERSION, AgentIntegration, AgentIntegrationClass},
    native_history::{
        AgentHistoryImportRequest, AgentNativeSessionAccess, AgentNativeSessionReleaseRequest,
    },
    native_message_source::NativeSourced,
    resources::ExecutorResult,
    services::{AgentAuth, AgentAuthLoginCapabilities, AgentSingleQuery, AgentSingleQueryRequest},
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
    versioned_settings::VersionedSettings,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    config::CursorConfig,
    cursor_acp_event_converter::CursorAcpEventConverter,
    cursor_acp_policy::create_cursor_acp_policy,
    cursor_auth::get_cursor_auth_status,
    cursor_models::get_cursor_models,
    cursor_native_path::{
        CURSOR_AGENT_ID, create_cursor_acp_native_path,
        get_cursor_agent_session_id_from_native_path,
    },
    cursor_transcript_source::{CursorTranscriptReference, CursorTranscriptSource},
    history_loader::is_cursor_transcript_not_found,
    run_single_query::run_single_query,
};

pub struct CursorAgentIntegration;

impl AgentIntegrationClass for CursorAgentIntegration {
    fn integration_id(&self) -> &str {
        CURSOR_AGENT_ID
    }

    fn api_version(&self) -> u64 {
        AGENT_INTEGRATION_API_VERSION
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        Self::with_transcript_source(host, Rc::new(CursorTranscriptSource::default()))
    }
}

impl CursorAgentIntegration {
    pub fn with_transcript_source(
        host: AgentHost,
        reader: Rc<CursorTranscriptSource>,
    ) -> AgentIntegration {
        let config = CursorConfig::new(host.environment);
        let logger = create_scoped_agent_logger(host.logger.clone(), CURSOR_AGENT_ID);
        let codec = Rc::new(PathNativeSessionCodec::new(CURSOR_AGENT_ID));
        let runtime = AcpAgentRuntime::new(
            create_cursor_acp_policy(config.clone(), Some(logger.clone())),
            AcpAgentRuntimeOptions {
                converter: Rc::new(CursorAcpEventConverter::default()),
                logger: Some(logger.clone()),
                create_transport: None,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: None,
                new_permission_id: None,
            },
        );
        let config = config.with_shutdown(runtime.shutdown_scope());
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: CURSOR_AGENT_ID.into(),
                schema_version: 1,
                values: json!({}).into(),
            },
            vec![],
            None,
        ));
        let provider = Rc::new(AcpExecution {
            runtime: runtime.clone(),
            native_sessions: codec.clone(),
        });
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let project_path_updates = create_agent_project_path_updates(
            host.scope.clone(),
            Rc::new({
                let provider = provider.clone();
                move |request| {
                    let provider = provider.clone();
                    Box::pin(async move {
                        provider.prepare_project_path_update(request).await?;
                        Ok(None)
                    })
                }
            }),
            new_id.clone(),
        );
        let evidence = Rc::new(NativeEvidence {
            reader,
            codec,
            runtime: runtime.clone(),
        });
        let producer = create_agent_producer_adapter(
            provider.clone(),
            host.logger.clone(),
            host.scope,
            new_id,
        );
        let legacy = create_history_import({
            let evidence = evidence.clone();
            async move |request| match evidence.load(request).await {
                Err(error) if is_cursor_transcript_not_found(error.as_ref()) => {
                    Ok(AgentNativeEvidenceSnapshot::default())
                }
                result => result,
            }
        });
        let history = create_native_history_import({
            let evidence = evidence.clone();
            async move |request| evidence.load(request).await
        });
        let catalog = ModelCatalog {
            logger: host.logger,
            default_model: String::new(),
            fallback_models: vec![],
            requires_strict_model_discovery: false,
            generation: None,
            discover: Some(Box::new({
                let config = config.clone();
                move |_| {
                    let config = config.clone();
                    let logger = logger.clone();
                    Box::pin(async move {
                        if let Some(shutdown) = &config.shutdown {
                            shutdown.assert_open()?;
                        }
                        Ok(get_cursor_models(&config, &*logger).await)
                    })
                }
            })),
        };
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
            stop: Some(Box::new(move || {
                let runtime = runtime.clone();
                Box::pin(async move {
                    runtime.shutdown().await?;
                    Ok(())
                })
            })),
            migrate_owned_storage: None,
        });
        AgentIntegration {
            descriptor: cursor_descriptor(),
            literal_execution: None,
            attachments: None,
            execution: producer.clone(),
            producers: producer.clone(),
            permissions: producer,
            catalog: Rc::new(catalog),
            settings: settings.clone(),
            lifecycle: Rc::new(lifecycle),
            migration: Rc::new(Version1RecordMigration {
                settings,
                native_sessions: Some(PathNativeSessionCodec::new(CURSOR_AGENT_ID)),
                translate_model: None,
            }),
            readiness: None,
            auth: Some(Rc::new(Auth(config.clone()))),
            commands: None,
            compaction: None,
            forking: None,
            steering: None,
            endpoints: None,
            single_query: Some(Rc::new(SingleQuery(config))),
            legacy_history_import: Some(Rc::new(legacy)),
            native_history_import: Some(Rc::new(history)),
            native_activity: None,
            native_sessions: Some(evidence),
            configuration_validation: None,
            session_configuration: Some(provider),
            project_path_updates: Some(project_path_updates),
            usage_history: None,
            cli_updates: None,
        }
    }
}

pub fn cursor_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: CURSOR_AGENT_ID.into(),
        label: "Cursor".into(),
        icon: None,
        supported_permission_modes: PERMISSION_MODE_VALUES
            .iter()
            .copied()
            .filter(|mode| *mode != PermissionMode::Plan)
            .collect(),
        supported_thinking_modes: THINKING_MODE_VALUES.to_vec(),
        supports_images: false,
        supports_project_path_update: true,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: vec![],
        configuration: [
            ("GARCON_CURSOR_BINARY", "Garcon Cursor CLI binary."),
            ("CURSOR_BINARY", "Cursor CLI binary."),
            ("CURSOR_API_KEY", "Cursor API key."),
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

fn check_signal(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(garcon_base::errors::abort_error());
    }
    Ok(())
}

struct Auth(CursorConfig);

#[async_trait(?Send)]
impl AgentAuth for Auth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        check_signal(&signal)?;
        if let Some(shutdown) = &self.0.shutdown {
            shutdown.assert_open()?;
        }
        get_cursor_auth_status(&self.0).await
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        AgentAuthLoginCapabilities::default()
    }
}

struct SingleQuery(CursorConfig);

#[async_trait(?Send)]
impl AgentSingleQuery for SingleQuery {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        let config = self.0.clone();
        AcpShutdown::run_owned(self.0.shutdown.as_ref(), async move {
            run_isolated_single_query(&request, |directory| {
                let mut controls = single_query_runtime_options(&request);
                controls
                    .values
                    .entry("model".into())
                    .or_insert_with(|| Value::from(request.model.clone()).into());
                controls
                    .values
                    .insert("projectPath".into(), Value::from(directory).into());
                run_single_query(
                    request.prompt.clone(),
                    controls,
                    request.thinking_mode,
                    &config,
                    None,
                )
            })
            .await
        })
        .await
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

struct NativeEvidence {
    reader: Rc<CursorTranscriptSource>,
    codec: Rc<PathNativeSessionCodec>,
    runtime: AcpAgentRuntime,
}

impl NativeEvidence {
    fn reference(&self, chat: &AgentChatReference) -> ExecutorResult<CursorTranscriptReference> {
        let native_path = self.codec.decode(chat.native_session.as_ref())?.path;
        let agent_session_id = chat.agent_session_id.clone().or_else(|| {
            get_cursor_agent_session_id_from_native_path(
                &native_path.as_deref().map_or(Value::Null, Value::from),
            )
        });
        Ok(CursorTranscriptReference {
            agent_session_id,
            native_path,
            project_path: chat.project_path.clone(),
        })
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for NativeEvidence {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        check_signal(&request.signal)?;
        let id = self
            .reference(&request.chat)?
            .agent_session_id
            .filter(|id| !id.is_empty());
        Ok(id.and_then(|id| {
            self.codec.encode(PathNativeSessionValue {
                path: create_cursor_acp_native_path(Some(&id)),
                agent_session_id: Some(id),
                model_endpoint_id: None,
            })
        }))
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        check_signal(&request.signal)?;
        let reference = self.reference(&request.chat)?;
        if reference
            .agent_session_id
            .as_deref()
            .is_none_or(str::is_empty)
        {
            return Ok(None);
        }
        Ok(self
            .reader
            .source_path(&reference)
            .await?
            .map(|value| AgentTranscriptSourceLocation::FilesystemPath { value }))
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let request = request.request;
        check_signal(&request.signal)?;
        self.runtime.release_session(
            &request.chat.chat_id,
            self.reference(&request.chat)?.agent_session_id.as_deref(),
        );
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentNativeEvidenceSource for NativeEvidence {
    async fn load(
        &self,
        request: AgentNativeEvidenceRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        check_signal(&request.signal)?;
        let reference = self.reference(&request.chat)?;
        let messages = self
            .reader
            .load_messages(reference, request.signal.clone())
            .await?;
        let mut sourced = Vec::with_capacity(messages.len());
        EventLoopSteps::new("cursor-history-import")
            .try_for_each(messages, |message| {
                check_signal(&request.signal)?;
                sourced.push(NativeSourced::new(message));
                Ok::<_, Box<dyn std::error::Error>>(())
            })
            .await?;
        Ok(AgentNativeEvidenceSnapshot { messages: sourced })
    }
}
