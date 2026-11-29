use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use garcon_base::listener_set::ListenerSet;
use garcon_contract::{
    agent_integration::{
        AgentDescriptor, AgentSettingDescriptor, AgentSettingKind, AgentSettingsEnvelope,
    },
    agents::AgentModelOption,
    api_providers::ApiProviderModelDiscoveryResponse,
    chat_modes::{PermissionMode, ThinkingMode},
    project_resolution::ProjectResolution,
    tickets::TicketProjectDefault,
};
use garcon_interface::{
    execution::AgentRunningSession,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest,
        ExecutionProjectInspectResponse, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    execution_v5::{
        AgentExecutionContextV5, AgentExecutionHandle, AgentExecutionKind, AgentExecutionV5,
        AgentResumeRequestV5, AgentStartRequestV5,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow, AgentNativeActivity, AgentNativeActivityProbe,
        AgentNativeActivityResult,
    },
    producer::{
        AgentEstablishedSession, AgentPermissionRespondRequest, AgentPermissions,
        AgentProducerBindRequest, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotification, AgentProducerNotificationEvent, AgentProducers, AgentRunOutcome,
    },
    resources::{
        AgentInstanceCallOptions, AgentProducerBinding, AgentResourceScope, ExecutorCallOptions,
        ExecutorResult, create_agent_resource_ref,
    },
    services::{
        AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot, AgentLifecycle, AgentMigration,
        AgentTranslateLegacyModelRequest, AgentTranslateLegacyNativeSessionRequest,
        AgentTranslateLegacySettingsRequest,
    },
    terminals::ExecutionTerminalService,
    transcript::AgentNativeSessionRef,
    versioned_settings::VersionedSettings,
};
use serde_json::json;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

pub(super) const AGENT: &str = "test";
pub(super) const MODEL: &str = "synthetic-model";
const INSTANCE: &str = "command-fixture";

pub(super) struct Local {
    integration: Rc<AgentIntegration>,
    base: String,
}

impl Local {
    pub(super) fn new(base: String, provider: &Rc<Provider>) -> Self {
        Self::for_agent(base, provider, AGENT)
    }

    pub(super) fn for_agent(base: String, provider: &Rc<Provider>, agent: &str) -> Self {
        let mut defaults = settings();
        defaults.owner_id = agent.into();
        let integration = AgentIntegration {
            descriptor: AgentDescriptor {
                id: agent.into(),
                label: "Synthetic agent".into(),
                icon: None,
                supported_permission_modes: vec![PermissionMode::Default],
                supported_thinking_modes: vec![ThinkingMode::None],
                supports_images: false,
                supports_project_path_update: false,
                requires_native_path_for_project_path_update: false,
                supported_endpoint_protocols: vec![],
                configuration: vec![],
            },
            literal_execution: None,
            attachments: None,
            execution: provider.clone(),
            producers: provider.clone(),
            permissions: provider.clone(),
            catalog: provider.clone(),
            settings: Rc::new(VersionedSettings::new(
                defaults,
                vec![AgentSettingDescriptor {
                    key: "vendorOption".into(),
                    label: "Synthetic vendor option".into(),
                    label_key: None,
                    kind: AgentSettingKind::String,
                }],
                None,
            )),
            lifecycle: provider.clone(),
            migration: provider.clone(),
            readiness: None,
            auth: None,
            commands: None,
            compaction: None,
            forking: None,
            steering: None,
            endpoints: None,
            single_query: None,
            legacy_history_import: None,
            native_history_import: Some(provider.clone()),
            native_activity: Some(provider.clone()),
            native_sessions: None,
            configuration_validation: None,
            session_configuration: None,
            project_path_updates: None,
            usage_history: None,
            cli_updates: None,
        };
        Self {
            integration: Rc::new(integration),
            base,
        }
    }
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for Local {
    fn id(&self) -> &str {
        "local"
    }

    fn availability(&self) -> ExecutorAvailability {
        ExecutorAvailability::Ready
    }

    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Ok(ExecutorInfo {
            executor_id: self.id().into(),
            instance_id: INSTANCE.into(),
            project_base_path: self.base.clone(),
            integration_ids: vec![self.integration.descriptor.id.clone()],
            services: ExecutorServices {
                files: false,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
            },
        })
    }

    async fn get_agent_integration(
        &self,
        agent: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        assert_eq!(agent, self.integration.descriptor.id);
        Ok(self.integration.clone())
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Ok(Rc::new(Project))
    }

    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        Err("Fixture does not discover API providers".into())
    }

    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Err("No fixture Files service".into())
    }
    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        Err("No fixture Git service".into())
    }
    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        Err("No fixture GH service".into())
    }
    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        Err("No fixture terminal service".into())
    }
    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Box<dyn Fn()> {
        Box::new(|| {})
    }
    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

struct Project;

#[async_trait(?Send)]
impl ExecutionProjectService for Project {
    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TicketProjectDefault> {
        Err("Fixture does not infer ticket projects".into())
    }

    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        Ok(ExecutionProjectInspectResponse {
            resolution: ProjectResolution::Available {
                effective_project_key: request.project_path,
            },
            is_git_repository: Some(false),
        })
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        Ok(request.command)
    }
}

#[derive(Default)]
pub(super) struct Provider {
    pub(super) catalog_model: Cell<Option<(&'static str, bool)>>,
    listeners: Rc<ListenerSet<Listener>>,
    pub(super) start: Cell<Option<oneshot::Sender<Launch>>>,
    pub(super) start_release: Cell<Option<oneshot::Receiver<()>>>,
    pub(super) start_count: Cell<usize>,
    pub(super) resumed: RefCell<Vec<String>>,
    pub(super) history: RefCell<Vec<AgentImportedTranscriptRow>>,
    pub(super) import_barrier: Cell<Option<Barrier>>,
    pub(super) before_resume: Cell<Option<ResumeObserver>>,
    pub(super) before_start: Cell<Option<StartObserver>>,
    pub(super) resume_barrier: Cell<Option<Barrier>>,
    pub(super) native_at: Cell<Option<&'static str>>,
    pub(super) probed: Notify,
}

type Barrier = (oneshot::Sender<()>, oneshot::Receiver<()>);
type ResumeObserver = Box<dyn FnOnce(&AgentResumeRequestV5)>;
type StartObserver = Box<dyn FnOnce(&AgentStartRequestV5) -> ExecutorResult<()>>;
type Listener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;

pub(super) struct Launch {
    pub(super) chat: String,
    pub(super) run: String,
    pub(super) signal: CancellationToken,
}

pub(super) fn settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: AGENT.into(),
        schema_version: 1,
        values: json!({}).into(),
    }
}

pub(super) fn session() -> AgentEstablishedSession {
    AgentEstablishedSession {
        agent_session_id: "synthetic-session".into(),
        native_session: Some(AgentNativeSessionRef {
            owner_id: AGENT.into(),
            schema_version: 1,
            value: json!({"id":"synthetic-native"}).into(),
        }),
        native_seed_receipt: None,
    }
}

fn scope() -> AgentResourceScope {
    AgentResourceScope {
        executor_id: "local".into(),
        instance_id: INSTANCE.into(),
        integration_id: AGENT.into(),
    }
}

fn handle(context: &AgentExecutionContextV5) -> AgentExecutionHandle {
    create_agent_resource_ref(scope(), AgentExecutionKind::Execution, || {
        context.run_id.clone()
    })
}

fn publish(
    listeners: &ListenerSet<Listener>,
    context: &AgentExecutionContextV5,
    event: AgentProducerNotificationEvent,
) -> ExecutorResult<()> {
    let notification = AgentProducerNotification {
        binding: context.producer_binding.clone(),
        event,
    };
    for listener in listeners.iter_live() {
        listener(notification.clone())?;
    }
    Ok(())
}

impl Provider {
    fn started(&self, context: &AgentExecutionContextV5) -> ExecutorResult<()> {
        publish(
            &self.listeners,
            context,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Started {
                run_id: context.run_id.clone(),
            }),
        )
    }
}

#[async_trait(?Send)]
impl AgentExecutionV5 for Provider {
    async fn start(
        &self,
        request: AgentStartRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.start_count.set(self.start_count.get() + 1);
        if let Some(check) = self.before_start.take() {
            check(&request)?;
        }
        let context = request.context;
        let signal = options
            .and_then(|options| options.signal)
            .map_or_else(CancellationToken::new, |signal| signal.child_token());
        if let Some(entered) = self.start.take() {
            entered
                .send(Launch {
                    chat: context.chat_id.clone(),
                    run: context.run_id.clone(),
                    signal: signal.clone(),
                })
                .ok()
                .unwrap();
        }
        if let Some(release) = self.start_release.take() {
            release.await?;
        }
        self.started(&context)?;
        publish(
            &self.listeners,
            &context,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::Session {
                session: session(),
            }),
        )?;
        Ok(handle(&context))
    }

    async fn resume(
        &self,
        request: AgentResumeRequestV5,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        if let Some(check) = self.before_resume.take() {
            check(&request);
        }
        self.resumed.borrow_mut().push(request.prompt);
        let context = request.context;
        self.started(&context)?;
        let result = handle(&context);
        let listeners = self.listeners.clone();
        let finish = move || {
            publish(
                &listeners,
                &context,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id: context.run_id.clone(),
                    outcome: AgentRunOutcome::Finished {
                        final_response: None,
                    },
                    working_directory: None,
                }),
            )
        };
        if let Some((entered, release)) = self.resume_barrier.take() {
            entered.send(()).unwrap();
            tokio::task::spawn_local(async move {
                if release.await.is_ok() {
                    finish().unwrap();
                }
            });
        } else {
            finish()?;
        }
        Ok(result)
    }

    async fn abort(
        &self,
        _: AgentExecutionHandle,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        Ok(true)
    }

    async fn running_sessions(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        Ok(vec![])
    }
}

#[async_trait(?Send)]
impl AgentProducers for Provider {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(scope())
    }

    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(request.binding.scope, scope());
        Ok(())
    }

    async fn close(
        &self,
        _: AgentProducerBinding,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Ok(())
    }

    fn detach(&self, _: AgentProducerBinding) {}

    fn subscribe(&self, listener: Rc<Listener>) -> Box<dyn Fn()> {
        self.listeners.subscribe(listener).into_unsubscribe()
    }
}

#[async_trait(?Send)]
impl AgentPermissions for Provider {
    async fn respond(
        &self,
        _: AgentPermissionRespondRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Err("Unexpected fixture permission response".into())
    }
}

#[async_trait(?Send)]
impl AgentCatalog for Provider {
    async fn snapshot(&self, _: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        let (model, supports_images) = self
            .catalog_model
            .get()
            .map_or((MODEL, None), |(model, enabled)| (model, Some(enabled)));
        Ok(AgentCatalogSnapshot {
            models: vec![AgentModelOption {
                value: model.into(),
                label: "Synthetic model".into(),
                supports_images,
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            }],
            default_model: model.into(),
            requires_strict_model_discovery: false,
            generation: None,
        })
    }
}

#[async_trait(?Send)]
impl AgentLifecycle for Provider {
    async fn start(&self) -> ExecutorResult<()> {
        Ok(())
    }
    async fn stop(&self) -> ExecutorResult<()> {
        Ok(())
    }
    async fn migrate_owned_storage(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentMigration for Provider {
    async fn translate_legacy_model(
        &self,
        request: AgentTranslateLegacyModelRequest,
    ) -> ExecutorResult<String> {
        Ok(request.model)
    }
    async fn translate_legacy_native_session(
        &self,
        _: AgentTranslateLegacyNativeSessionRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        Ok(None)
    }
    async fn translate_legacy_settings(
        &self,
        _: AgentTranslateLegacySettingsRequest,
    ) -> ExecutorResult<Option<AgentSettingsEnvelope>> {
        Ok(None)
    }
}

impl AgentHistoryImport for Provider {
    fn load(
        &self,
        _: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        let barrier = self.import_barrier.take();
        let rows = self.history.borrow().clone();
        stream::once(async move {
            if let Some((entered, release)) = barrier {
                entered.send(()).unwrap();
                release.await?;
            }
            Ok(rows)
        })
        .boxed_local()
    }
}

#[async_trait(?Send)]
impl AgentNativeActivityProbe for Provider {
    async fn last_activity(
        &self,
        _: AgentNativeSessionRef,
        _: CancellationToken,
    ) -> ExecutorResult<AgentNativeActivityResult> {
        self.probed.notify_one();
        Ok(AgentNativeActivityResult::Ready {
            value: AgentNativeActivity {
                last_entry_at: self.native_at.get().map(str::to_owned),
            },
        })
    }
}
