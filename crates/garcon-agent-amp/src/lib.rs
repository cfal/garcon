//! Ports `server-agents/amp/src/index.ts` (TypeScript reference).

pub mod amp_auth;
pub mod amp_cli;
mod amp_message;
pub mod amp_stream_input;
pub mod config;
mod execution;
pub mod history_loader;
pub mod runtime_types;
pub mod tool_use_converter;

use std::rc::Rc;

use async_trait::async_trait;
use futures::FutureExt;
use garcon_agents_common::{
    catalog::model_catalog::{ModelCatalog, static_model_options},
    chats::artificial_native_path::{
        create_artificial_native_path, get_artificial_agent_session_id,
    },
    execution::{
        admission::check_signal, control_adapters::create_agent_steering,
        producer_adapter::create_agent_producer_adapter,
    },
    lifecycle::{
        integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
        process_exit_fence::DEFAULT_TIMINGS,
    },
    logging::scoped_agent_logger::create_scoped_agent_logger,
    migration::version_1_record_migration::Version1RecordMigration,
    native_session::{
        evidence_source::{AgentNativeEvidenceSnapshot, AgentNativeEvidenceSource},
        native_history_import::{create_history_import, create_native_history_import},
        path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
    },
    shared::single_query_control::{
        CliSingleQueryDirectory, run_isolated_single_query, single_query_cli_options,
    },
};
use garcon_contract::{
    agent_execution::AgentAuthStatus,
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    attachments::FileAttachmentMimeTypes,
    chat_modes::PermissionMode,
    models::AMP_MODELS,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::{AgentHost, AgentLogger},
    integration::{AGENT_INTEGRATION_API_VERSION, AgentIntegration, AgentIntegrationClass},
    native_history::{
        AgentHistoryImportRequest, AgentNativeSessionAccess, AgentNativeSessionReleaseRequest,
    },
    resources::ExecutorResult,
    services::{
        AgentAttachments, AgentAuth, AgentAuthLoginCapabilities, AgentGenerationModel,
        AgentSingleQuery, AgentSingleQueryRequest,
    },
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
    versioned_settings::VersionedSettings,
};
use garcon_js::{Clock, Number, SystemClock};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    amp_auth::get_amp_auth_status,
    amp_cli::{AmpCliRuntime, run_single_query},
    config::{AmpConfig, create_amp_config},
    execution::AmpExecution,
    history_loader::load_amp_chat_messages,
};

const ID: &str = "amp";

pub struct AmpAgentIntegration;

impl AgentIntegrationClass for AmpAgentIntegration {
    fn integration_id(&self) -> &str {
        ID
    }

    fn api_version(&self) -> u64 {
        AGENT_INTEGRATION_API_VERSION
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let config = Rc::new(create_amp_config(host.environment));
        let logger = create_scoped_agent_logger(host.logger.clone(), ID);
        let sessions = Rc::new(PathNativeSessionCodec::new(ID));
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let runtime = Rc::new(AmpCliRuntime::new(
            config.clone(),
            logger.clone(),
            clock.clone(),
            DEFAULT_TIMINGS,
        ));
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: ID.to_owned(),
                schema_version: 2,
                values: json!({}).into(),
            },
            Vec::new(),
            Some(Box::new(|_, _| {
                async { Ok(json!({}).into()) }.boxed_local()
            })),
        ));
        let execution = Rc::new(AmpExecution {
            runtime: runtime.clone(),
            native_sessions: sessions.clone(),
        });
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let producer = create_agent_producer_adapter(
            execution.clone(),
            host.logger.clone(),
            host.scope,
            new_id.clone(),
        );
        let steering = create_agent_steering(producer.clone(), execution, new_id);
        let evidence = Rc::new(AmpNativeEvidence {
            sessions,
            runtime: runtime.clone(),
            clock,
        });
        let legacy_history = create_history_import({
            let evidence = evidence.clone();
            async move |request| evidence.load_history(request, false).await
        });
        let native_history = create_native_history_import({
            let evidence = evidence.clone();
            async move |request| evidence.load(request).await
        });
        let catalog = ModelCatalog {
            logger: host.logger,
            default_model: AMP_MODELS.default.to_owned(),
            fallback_models: static_model_options(AMP_MODELS.options),
            requires_strict_model_discovery: false,
            generation: Some(AgentGenerationModel {
                priority: Number(70.0),
                model: AMP_MODELS.default.to_owned(),
            }),
            discover: None,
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
            migrate_owned_storage: None,
        });
        let migration = Version1RecordMigration {
            settings: settings.clone(),
            native_sessions: Some(PathNativeSessionCodec::new(ID)),
            translate_model: Some(Box::new(|model| {
                match model {
                    "smart" | "deep" => AMP_MODELS.default,
                    _ => model,
                }
                .to_owned()
            })),
        };
        AgentIntegration {
            descriptor: AgentDescriptor {
                id: ID.to_owned(),
                label: "Amp".to_owned(),
                icon: None,
                supported_permission_modes: vec![PermissionMode::BypassPermissions],
                supported_thinking_modes: Vec::new(),
                supports_images: true,
                supports_project_path_update: false,
                requires_native_path_for_project_path_update: false,
                supported_endpoint_protocols: Vec::new(),
                configuration: vec![AgentConfigurationDescriptor {
                    key: "AMP_BINARY".to_owned(),
                    source: AgentConfigurationSource::Environment,
                    description: "Amp CLI binary.".to_owned(),
                }],
            },
            literal_execution: None,
            attachments: Some(AgentAttachments {
                file_mime_types: FileAttachmentMimeTypes::Listed(
                    ["image/jpeg", "image/png", "image/gif", "image/webp"]
                        .map(str::to_owned)
                        .to_vec(),
                ),
                inline_text_max_bytes: None,
            }),
            execution: producer.clone(),
            producers: producer.clone(),
            permissions: producer,
            catalog: Rc::new(catalog),
            settings,
            lifecycle: Rc::new(lifecycle),
            migration: Rc::new(migration),
            readiness: None,
            auth: Some(Rc::new(AmpAuth(config.clone()))),
            commands: None,
            compaction: None,
            forking: None,
            steering: Some(steering),
            endpoints: None,
            single_query: Some(Rc::new(AmpSingleQuery { config, logger })),
            legacy_history_import: Some(Rc::new(legacy_history)),
            native_history_import: Some(Rc::new(native_history)),
            native_activity: None,
            native_sessions: Some(evidence),
            configuration_validation: None,
            session_configuration: None,
            project_path_updates: None,
            usage_history: None,
            cli_updates: None,
        }
    }
}

struct AmpAuth(Rc<AmpConfig>);

#[async_trait(?Send)]
impl AgentAuth for AmpAuth {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentAuthStatus> {
        check_signal(Some(&signal))?;
        // A cancelled read drops the probe, which kills its `amp usage` child,
        // so a stopping executor does not wait for a stuck CLI.
        tokio::select! {
            status = get_amp_auth_status(&self.0) => Ok(status),
            () = signal.cancelled() => Err(garcon_base::errors::abort_error()),
        }
    }

    fn login_capabilities(&self) -> AgentAuthLoginCapabilities {
        Default::default()
    }
}

struct AmpSingleQuery {
    config: Rc<AmpConfig>,
    logger: Rc<dyn AgentLogger>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for AmpSingleQuery {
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
                self.logger.as_ref(),
            )
            .await
        })
        .await
    }

    fn runs_tools_without_permission(&self) -> bool {
        true
    }
}

struct AmpNativeEvidence {
    sessions: Rc<PathNativeSessionCodec>,
    runtime: Rc<AmpCliRuntime>,
    clock: Rc<dyn Clock>,
}

impl AmpNativeEvidence {
    fn thread_id(&self, chat: &AgentChatReference) -> ExecutorResult<Option<String>> {
        let native = self.sessions.decode(chat.native_session.as_ref())?;
        Ok(chat
            .agent_session_id
            .clone()
            .or(native.agent_session_id)
            .or_else(|| get_artificial_agent_session_id(&json!(native.path), [ID])))
    }

    async fn load_history(
        &self,
        request: AgentHistoryImportRequest,
        required: bool,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        check_signal(Some(&request.signal))?;
        let id = self.thread_id(&request.chat)?.filter(|id| !id.is_empty());
        let Some(id) = id else {
            return if required {
                Err(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
                    "Amp native transcript has no selected thread",
                    false,
                    None,
                )
                .into())
            } else {
                Ok(AgentNativeEvidenceSnapshot::default())
            };
        };
        let export = self
            .runtime
            .export_thread(&id, &request.chat.project_path, Some(&request.signal))
            .await?;
        Ok(AgentNativeEvidenceSnapshot {
            messages: load_amp_chat_messages(&export, self.clock.as_ref()).await?,
        })
    }
}

#[async_trait(?Send)]
impl AgentNativeEvidenceSource for AmpNativeEvidence {
    async fn load(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        self.load_history(request, true).await
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for AmpNativeEvidence {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        check_signal(Some(&request.signal))?;
        Ok(self
            .thread_id(&request.chat)?
            .filter(|id| !id.is_empty())
            .and_then(|id| {
                self.sessions.encode(PathNativeSessionValue {
                    path: create_artificial_native_path(Some(ID), Some(&id)),
                    agent_session_id: Some(id),
                    model_endpoint_id: None,
                })
            }))
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        check_signal(Some(&request.signal))?;
        Ok(self
            .thread_id(&request.chat)?
            .filter(|id| !id.is_empty())
            .map(|value| AgentTranscriptSourceLocation::ProviderReference { value }))
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let request = request.request;
        check_signal(Some(&request.signal))?;
        self.runtime.release_session(
            &request.chat.chat_id,
            self.thread_id(&request.chat)?.as_deref(),
        );
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod auth_tests {
    use std::time::Duration;

    use garcon_base::errors::is_abort_error;
    use garcon_interface::host::AgentEnvironmentReader;
    use tokio::{task::LocalSet, time::timeout};

    use super::*;
    use crate::config::create_amp_config;

    struct Binary(String);

    impl AgentEnvironmentReader for Binary {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok((name == "AMP_BINARY").then(|| self.0.clone()))
        }
    }

    #[tokio::test]
    async fn a_cancelled_status_read_ends_a_held_usage_probe() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let pending = root.path().join("pending");
                let started = root.path().join("started");
                let binary = root.path().join("amp");
                garcon_cases::fixtures::write_executable(
                    &binary,
                    format!(
                        "#!/bin/sh\necho $$ > '{}'\nmv '{}' '{}'\nexec sleep 30\n",
                        pending.display(),
                        pending.display(),
                        started.display()
                    ),
                    0o700,
                )
                .unwrap();
                let auth = AmpAuth(Rc::new(create_amp_config(Rc::new(Binary(
                    binary.to_str().unwrap().to_owned(),
                )))));
                let signal = CancellationToken::new();
                let status = tokio::task::spawn_local({
                    let signal = signal.clone();
                    async move { auth.status(signal).await }
                });
                timeout(Duration::from_secs(10), async {
                    while !started.exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("the usage probe started");
                signal.cancel();
                let error = timeout(Duration::from_secs(5), status)
                    .await
                    .expect("a cancelled status read does not wait for the probe")
                    .unwrap()
                    .unwrap_err();
                assert!(is_abort_error(error.as_ref()), "{error}");
                let pid = tokio::fs::read_to_string(&started).await.unwrap();
                timeout(Duration::from_secs(5), async {
                    loop {
                        let ps = tokio::process::Command::new("ps")
                            .args(["-o", "stat=", "-p", pid.trim()])
                            .output()
                            .await
                            .unwrap();
                        let state = String::from_utf8_lossy(&ps.stdout);
                        // A killed probe the runtime has not reaped yet is a zombie.
                        if state.trim().is_empty() || state.trim().starts_with('Z') {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("the cancelled usage probe was killed");
            })
            .await;
    }
}
