pub mod auth;
pub mod cli;
pub mod config;
pub mod env;
pub mod history_loader;
mod model_id;
pub mod models;
pub mod native_activity;
pub mod paths;
pub mod text;
pub mod tool_use_converter;
pub mod transcript_source;

use std::rc::Rc;

use async_trait::async_trait;
use futures::FutureExt;
use garcon_agents_common::{
    catalog::model_catalog::{ModelCatalog, static_model_options},
    cli_turn::execution::CliTurnExecution,
    execution::admission::check_signal,
    execution::producer_adapter::create_agent_producer_adapter,
    lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
    logging::scoped_agent_logger::create_scoped_agent_logger,
    native_session::{
        evidence_source::{AgentNativeEvidenceSnapshot, AgentNativeEvidenceSource},
        native_history_import::create_native_history_import,
        path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
    },
    shared::single_query_control::{
        CliSingleQueryDirectory, run_isolated_single_query, single_query_cli_options,
    },
};
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    chat_modes::{PERMISSION_MODE_VALUES, PermissionMode, standard_thinking_modes},
    models::FACTORY_MODELS,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentHost,
    integration::{AgentIntegration, AgentIntegrationDefinition},
    native_history::{
        AgentHistoryImportRequest, AgentNativeSessionAccess, AgentNativeSessionReleaseRequest,
    },
    resources::ExecutorResult,
    services::{
        AgentAuth, AgentAuthLoginCapabilities, AgentGenerationModel, AgentSingleQuery,
        AgentSingleQueryRequest,
    },
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
    versioned_settings::VersionedSettings,
};
use garcon_js::{Clock, Number, SystemClock};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    auth::is_factory_authenticated,
    cli::{FactoryCliRuntime, factory_cli_runtime, run_single_query},
    config::{FactoryConfig, create_factory_config},
    models::FactoryModelCatalogService,
    native_activity::create_factory_native_activity_probe,
    transcript_source::{FactoryTranscriptReader, FactoryTranscriptReference},
};

const ID: &str = "factory";

pub struct FactoryAgentIntegration;

impl AgentIntegrationDefinition for FactoryAgentIntegration {
    fn integration_id(&self) -> &str {
        ID
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let scoped_logger = create_scoped_agent_logger(host.logger.clone(), ID);
        let config = Rc::new(create_factory_config(host.environment).with_proxy(host.proxy));
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let models = Rc::new(FactoryModelCatalogService::new(
            config.clone(),
            clock.clone(),
        ));
        let runtime = factory_cli_runtime(
            config.clone(),
            scoped_logger.clone(),
            models.clone(),
            clock,
            Default::default(),
        );
        let sessions = Rc::new(PathNativeSessionCodec::new(ID));
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: ID.to_owned(),
                schema_version: 1,
                values: json!({}).into(),
            },
            Vec::new(),
            None,
        ));
        let execution = Rc::new(CliTurnExecution::new(runtime.clone(), sessions.clone()));
        let producer = create_agent_producer_adapter(
            execution,
            host.logger.clone(),
            host.scope,
            Rc::new(|| uuid::Uuid::new_v4().to_string()),
        );
        let evidence = Rc::new(FactoryNativeEvidence {
            sessions: sessions.clone(),
            runtime: runtime.clone(),
            reader: FactoryTranscriptReader::new(config.clone(), scoped_logger),
        });
        let native_history = create_native_history_import({
            let evidence = evidence.clone();
            async move |request| evidence.load(request).await
        });
        let catalog = ModelCatalog {
            logger: host.logger,
            default_model: FACTORY_MODELS.default.to_owned(),
            fallback_models: static_model_options(FACTORY_MODELS.options),
            requires_strict_model_discovery: false,
            generation: Some(AgentGenerationModel {
                priority: Number(80.0),
                model: FACTORY_MODELS.default.to_owned(),
            }),
            discover: Some(Box::new({
                let models = models.clone();
                move |request| {
                    let models = models.clone();
                    async move {
                        models
                            .get_models_with_signal(
                                request.strict || request.require_native_discovery.is_some(),
                                Some(&request.signal),
                            )
                            .await
                    }
                    .boxed_local()
                }
            })),
        };
        let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
            start: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    runtime.start_purge_timer();
                    async { Ok(()) }.boxed_local()
                }
            })),
            stop: Some(Box::new(move || {
                let shutdown = runtime.shutdown();
                async move {
                    shutdown.await?;
                    Ok(())
                }
                .boxed_local()
            })),
        });
        let activity = create_factory_native_activity_probe(sessions)
            .expect("default Factory native activity probe");
        AgentIntegration {
            descriptor: descriptor(),
            literal_execution: None,
            attachments: None,
            execution: producer.clone(),
            producers: producer.clone(),
            permissions: producer,
            catalog: Rc::new(catalog),
            settings,
            lifecycle: Rc::new(lifecycle),
            readiness: None,
            auth: Some(Rc::new(FactoryAuth(config.clone()))),
            commands: None,
            compaction: None,
            forking: None,
            steering: None,
            endpoints: None,
            single_query: Some(Rc::new(FactorySingleQuery { config, models })),
            native_history_import: Some(Rc::new(native_history)),
            native_availability: None,
            native_activity: Some(Rc::new(activity)),
            native_sessions: Some(evidence),
            configuration_validation: None,
            session_configuration: None,
            project_path_updates: None,
            usage_history: None,
            cli_updates: None,
        }
    }
}

fn descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: ID.to_owned(),
        label: "Factory".to_owned(),
        icon: None,
        supported_permission_modes: PERMISSION_MODE_VALUES
            .iter()
            .copied()
            .filter(|mode| *mode != PermissionMode::Plan)
            .collect(),
        supported_thinking_modes: standard_thinking_modes(),
        supports_images: false,
        supports_project_path_update: false,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: Vec::new(),
        configuration: [
            ("FACTORY_BINARY", "Factory Droid CLI binary."),
            ("FACTORY_API_KEY", "Factory API key."),
            ("FACTORY_HOME_OVERRIDE", "Factory home override."),
        ]
        .into_iter()
        .map(|(key, description)| AgentConfigurationDescriptor {
            key: key.to_owned(),
            source: AgentConfigurationSource::Environment,
            description: description.to_owned(),
        })
        .collect(),
    }
}

struct FactoryAuth(Rc<FactoryConfig>);

#[async_trait(?Send)]
impl AgentAuth for FactoryAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        check_signal(Some(&signal))?;
        let authenticated = is_factory_authenticated(&self.0).await?;
        Ok(AgentAuthStatus {
            authenticated,
            can_reauth: false,
            label: "Factory".to_owned(),
            source: if authenticated {
                AgentAuthSource::Cli
            } else {
                AgentAuthSource::None
            },
            detail: None,
        })
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        AgentAuthLoginCapabilities::default()
    }
}

struct FactorySingleQuery {
    config: Rc<FactoryConfig>,
    models: Rc<FactoryModelCatalogService>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for FactorySingleQuery {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        let input = &request;
        run_isolated_single_query(input, |directory| async move {
            let (options, signal) =
                single_query_cli_options(input, CliSingleQueryDirectory::Cwd(directory));
            run_single_query(
                &input.prompt,
                &options,
                Some(signal),
                &self.config,
                &self.models,
            )
            .await
        })
        .await
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

struct FactoryNativeEvidence {
    sessions: Rc<PathNativeSessionCodec>,
    reader: FactoryTranscriptReader,
    runtime: FactoryCliRuntime,
}

impl FactoryNativeEvidence {
    fn reference(&self, chat: &AgentChatReference) -> ExecutorResult<FactoryTranscriptReference> {
        Ok(FactoryTranscriptReference {
            agent_session_id: chat.agent_session_id.clone(),
            native_path: self.sessions.decode(chat.native_session.as_ref())?.path,
        })
    }

    async fn load_history(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        check_signal(Some(&request.signal))?;
        let mut reference = self.reference(&request.chat)?;
        if reference.native_path.as_deref().is_none_or(str::is_empty)
            && reference
                .agent_session_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
        {
            reference.native_path = self.reader.resolve_native_path(&reference).await?;
        }
        check_signal(Some(&request.signal))?;
        if reference.native_path.as_deref().is_none_or(str::is_empty) {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
                "Factory native transcript source is unavailable",
                false,
                None,
            )
            .into());
        }
        Ok(AgentNativeEvidenceSnapshot {
            messages: self.reader.load_messages(&reference).await?,
        })
    }
}

#[async_trait(?Send)]
impl AgentNativeEvidenceSource for FactoryNativeEvidence {
    async fn load(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        self.load_history(request).await
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for FactoryNativeEvidence {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        check_signal(Some(&request.signal))?;
        let chat = request.chat;
        let current = self.sessions.decode(chat.native_session.as_ref())?;
        if current.path.as_deref().is_some_and(|path| !path.is_empty()) {
            return Ok(chat.native_session);
        }
        let path = self
            .reader
            .resolve_native_path(&self.reference(&chat)?)
            .await?;
        Ok(self.sessions.encode(PathNativeSessionValue {
            path,
            agent_session_id: chat.agent_session_id,
            model_endpoint_id: current.model_endpoint_id,
        }))
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        check_signal(Some(&request.signal))?;
        let reference = self.reference(&request.chat)?;
        let path = match &reference.native_path {
            Some(path) => Some(path.clone()),
            None => self.reader.resolve_native_path(&reference).await?,
        };
        Ok(path
            .filter(|path| !path.is_empty())
            .map(|value| AgentTranscriptSourceLocation::FilesystemPath { value }))
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let request = request.request;
        check_signal(Some(&request.signal))?;
        let chat = request.chat;
        let id = match chat.agent_session_id {
            Some(id) => Some(id),
            None => {
                self.sessions
                    .decode(chat.native_session.as_ref())?
                    .agent_session_id
            }
        };
        self.runtime.release_session(&chat.chat_id, id.as_deref());
        Ok(())
    }
}
