//! Ports `server-agents/shell/src/index.ts`.

pub mod catalog;
pub mod execution;
pub mod native_store;
pub mod output;
pub mod process;
pub mod source;

use std::rc::Rc;

use async_trait::async_trait;
use futures::FutureExt;
use garcon_agents_common::{
    execution::project_path_adapter::create_agent_project_path_updates,
    lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
    migration::version_1_record_migration::Version1RecordMigration,
    settings::versioned_settings::VersionedSettings,
};
use garcon_base::errors::NamedError;
use garcon_contract::{
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    slash_commands::{SlashCommand, SlashCommandSource},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::{AgentConfigurationValidation, AgentSessionConfiguration},
    host::{AgentEnvironmentReader, AgentHost},
    integration::{AGENT_INTEGRATION_API_VERSION, AgentIntegration, AgentIntegrationClass},
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentNativeSessionAccess, AgentNativeSessionReleaseRequest,
    },
    resources::{AgentInstanceCallOptions, ExecutorCallOptions, ExecutorResult},
    services::{AgentCommands, AgentLiteralExecution, AgentReadiness, AgentReadinessStatus},
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use garcon_js::{Clock, SystemClock};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::{ShellCatalog, is_notes_mode, require_shell},
    execution::ShellExecution,
    native_store::ShellNativeStore,
};

const ID: &str = "shell";

pub struct ShellIntegration;

impl AgentIntegrationClass for ShellIntegration {
    fn integration_id(&self) -> &str {
        ID
    }

    fn api_version(&self) -> u64 {
        AGENT_INTEGRATION_API_VERSION
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let store = Rc::new(ShellNativeStore::new(
            host.agent_id,
            host.storage,
            clock.clone(),
        ));
        let runtime = Rc::new(ShellExecution::new(
            host.scope.clone(),
            host.logger,
            host.environment.clone(),
            store.clone(),
            clock,
            new_id.clone(),
        ));
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: ID.to_owned(),
                schema_version: 1,
                values: json!({}).into(),
            },
            Vec::new(),
            None,
        ));
        let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
            start: Some(Box::new({
                let store = store.clone();
                move || {
                    let store = store.clone();
                    async move { store.initialize().await }.boxed_local()
                }
            })),
            stop: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    let runtime = runtime.clone();
                    async move { runtime.stop().await }.boxed_local()
                }
            })),
            migrate_owned_storage: None,
        });
        let project_path_updates = create_agent_project_path_updates(
            host.scope,
            Rc::new(|_| async { Ok(None) }.boxed_local()),
            new_id,
        );
        let migration = Version1RecordMigration {
            settings: settings.clone(),
            native_sessions: None,
            translate_model: None,
        };
        let native = Rc::new(ShellNativeAccess {
            runtime: runtime.clone(),
            store,
        });
        AgentIntegration {
            descriptor: AgentDescriptor {
                id: ID.to_owned(),
                label: "Shell".to_owned(),
                icon: None,
                supported_permission_modes: Vec::new(),
                supported_thinking_modes: Vec::new(),
                supports_images: false,
                supports_project_path_update: true,
                requires_native_path_for_project_path_update: false,
                supported_endpoint_protocols: Vec::new(),
                configuration: [
                    ("PATH", "Executor executable search path."),
                    ("SHELL", "Executor account default shell."),
                    (
                        "GARCON_TERMINAL_SHELL",
                        "Executor preferred shell override.",
                    ),
                ]
                .into_iter()
                .map(|(key, description)| AgentConfigurationDescriptor {
                    key: key.to_owned(),
                    source: AgentConfigurationSource::Environment,
                    description: description.to_owned(),
                })
                .collect(),
            },
            literal_execution: Some(AgentLiteralExecution {
                selection_label: "Mode".to_owned(),
                input_format_by_model: json!({ "notes-markdown": "markdown" }).into(),
            }),
            attachments: None,
            execution: runtime.clone(),
            producers: runtime.clone(),
            permissions: runtime,
            catalog: Rc::new(ShellCatalog {
                environment: host.environment.clone(),
            }),
            settings,
            lifecycle: Rc::new(lifecycle),
            migration: Rc::new(migration),
            readiness: Some(Rc::new(ShellReadiness)),
            auth: None,
            commands: Some(Rc::new(ShellCommands)),
            compaction: None,
            forking: None,
            steering: None,
            endpoints: None,
            single_query: None,
            legacy_history_import: None,
            native_history_import: Some(native.clone()),
            native_activity: None,
            native_sessions: Some(native),
            configuration_validation: Some(Rc::new(ShellConfigurationValidation(host.environment))),
            session_configuration: None,
            project_path_updates: Some(project_path_updates),
            usage_history: None,
            cli_updates: None,
        }
    }
}

struct ShellReadiness;

#[async_trait(?Send)]
impl AgentReadiness for ShellReadiness {
    async fn status(&self, signal: CancellationToken) -> ExecutorResult<AgentReadinessStatus> {
        check_signal(&signal)?;
        Ok(AgentReadinessStatus {
            ready: true,
            reason:
                "Notes is available; executable modes depend on this executor's installed shells."
                    .to_owned(),
        })
    }
}

struct ShellCommands;

#[async_trait(?Send)]
impl AgentCommands for ShellCommands {
    async fn discover(
        &self,
        _project_path: &str,
        signal: CancellationToken,
    ) -> ExecutorResult<Vec<SlashCommand>> {
        check_signal(&signal)?;
        Ok(["markdown", "md"]
            .into_iter()
            .map(|name| SlashCommand {
                name: name.to_owned(),
                source: SlashCommandSource::Command,
                description: Some("Render command stdout as Markdown".to_owned()),
            })
            .collect())
    }
}

struct ShellConfigurationValidation(Rc<dyn AgentEnvironmentReader>);

#[async_trait(?Send)]
impl AgentConfigurationValidation for ShellConfigurationValidation {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        if let Some(signal) = options.as_ref().and_then(|options| options.signal.as_ref()) {
            check_signal(signal)?;
        }
        if !is_notes_mode(&configuration.model) {
            require_shell(self.0.as_ref(), &configuration.model)?;
        }
        if configuration.endpoint.is_some() {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::INVALID_ENDPOINT,
                "Shell does not accept API endpoints.",
                false,
                None,
            )
            .into());
        }
        Ok(())
    }
}

struct ShellNativeAccess {
    runtime: Rc<ShellExecution>,
    store: Rc<ShellNativeStore>,
}

impl AgentHistoryImport for ShellNativeAccess {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        let session_id = self
            .store
            .session_id(
                request.chat.native_session.as_ref(),
                request.chat.agent_session_id.as_deref(),
            )
            .map(str::to_owned)
            .map_err(Into::into);
        self.runtime
            .history(request.chat.chat_id, session_id, request.signal)
    }
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for ShellNativeAccess {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        check_signal(&request.signal)?;
        let session_id = self.store.session_id(
            request.chat.native_session.as_ref(),
            request.chat.agent_session_id.as_deref(),
        )?;
        drop(self.store.load(session_id, &request.chat.chat_id).await?);
        Ok(Some(self.store.reference(session_id)?))
    }

    async fn describe_source(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        check_signal(&request.signal)?;
        let session_id = self.store.session_id(
            request.chat.native_session.as_ref(),
            request.chat.agent_session_id.as_deref(),
        )?;
        Ok(Some(AgentTranscriptSourceLocation::FilesystemPath {
            value: self.store.path(session_id).await?,
        }))
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        let request = request.request;
        check_signal(&request.signal)?;
        if request.chat.native_session.is_some() {
            let session_id = self.store.session_id(
                request.chat.native_session.as_ref(),
                request.chat.agent_session_id.as_deref(),
            )?;
            self.runtime
                .release(&request.chat.chat_id, session_id)
                .await?;
        }
        Ok(())
    }
}

fn check_signal(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(NamedError {
            name: "AbortError".to_owned(),
            message: "The operation was aborted.".to_owned(),
            code: None,
        }
        .into());
    }
    Ok(())
}
