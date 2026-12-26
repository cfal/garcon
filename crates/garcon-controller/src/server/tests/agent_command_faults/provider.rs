use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use garcon_base::listener_set::ListenerSet;
use garcon_base::subscription::Subscription;
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::{
        AgentDescriptor, AgentSettingDescriptor, AgentSettingKind, AgentSettingsEnvelope,
    },
    agents::AgentModelOption,
    api_providers::{ApiProtocol, ApiProviderModelDiscoveryResponse},
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{AssistantMessage, ChatMessage, ToolUseChatMessage},
    project_resolution::ProjectResolution,
    tickets::TicketProjectDefault,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution::{
        AgentConfigurationValidation, AgentExecution, AgentExecutionContext, AgentExecutionHandle,
        AgentExecutionKind, AgentExecutionResumeRequest, AgentExecutionStartRequest,
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdates, AgentRunningSession, AgentSessionConfiguration,
        AgentSessionConfigurationUpdate, AgentSessionConfigurationUpdates,
    },
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest,
        ExecutionProjectInspectResponse, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow, AgentNativeActivity, AgentNativeActivityProbe,
        AgentNativeActivityResult, AgentNativeSessionAccess,
    },
    producer::{
        AgentEstablishedSession, AgentPermissionRespondRequest, AgentPermissionResponseCapability,
        AgentPermissions, AgentProducedRow, AgentProducerBindRequest, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProducerPermission, AgentProducers, AgentRequestedPermission, AgentRunOutcome,
    },
    resources::{
        AgentInstanceCallOptions, AgentPermissionResponseKind, AgentProducerBinding,
        AgentProjectPathPreparation, AgentResourceScope, ExecutorCallOptions, ExecutorResult,
        create_agent_resource_ref,
    },
    services::{
        AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot, AgentCompaction, AgentEndpoints,
        AgentLifecycle, AgentLiteralExecution, AgentSingleQuery, AgentSingleQueryRequest,
        AgentSteerFailureOutcome, AgentSteerRequest, AgentSteerResult, AgentSteerTarget,
        AgentSteerTargetKind, AgentSteerTargetRequest, AgentSteering,
    },
    terminals::ExecutionTerminalService,
    transcript::AgentNativeSessionRef,
    versioned_settings::VersionedSettings,
};
use serde_json::json;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

pub(super) mod event_wiring;

pub(super) const AGENT: &str = "test";
pub(super) const MODEL: &str = "synthetic-model";
const INSTANCE: &str = "command-fixture";

pub(in crate::server::tests) struct Local {
    integrations: Vec<Rc<AgentIntegration>>,
    base: Option<String>,
    completed_disposals: Option<Cell<usize>>,
    project_delay: Rc<Cell<std::time::Duration>>,
    project_barrier: Rc<Cell<Option<Barrier>>>,
    project_resolutions: Rc<RefCell<VecDeque<String>>>,
    file_mention_failure: Rc<Cell<Option<&'static str>>>,
    project_inspect: Option<Rc<dyn Fn()>>,
    files: Option<Rc<dyn ExecutionFilesService>>,
    ticket_default: Rc<RefCell<Option<Rc<TicketDefault>>>>,
}

impl Local {
    pub(in crate::server::tests) fn new(base: String, provider: &Rc<Provider>) -> Self {
        Self::for_agent(base, provider, AGENT)
    }

    pub(super) fn for_agent(base: String, provider: &Rc<Provider>, agent: &str) -> Self {
        Self {
            integrations: vec![Self::integration_for(provider, agent)],
            base: Some(base),
            completed_disposals: None,
            project_delay: provider.project_delay.clone(),
            project_barrier: provider.project_barrier.clone(),
            project_resolutions: provider.project_resolutions.clone(),
            file_mention_failure: provider.file_mention_failure.clone(),
            project_inspect: None,
            files: None,
            ticket_default: provider.ticket_default.clone(),
        }
    }

    pub(in crate::server::tests) fn without_agents(project_base_path: Option<&str>) -> Self {
        Self {
            integrations: vec![],
            base: project_base_path.map(str::to_owned),
            completed_disposals: Some(Cell::default()),
            project_delay: Rc::default(),
            project_barrier: Rc::default(),
            project_resolutions: Rc::default(),
            file_mention_failure: Rc::default(),
            project_inspect: None,
            files: None,
            ticket_default: Rc::default(),
        }
    }

    pub(in crate::server::tests) fn disposal_count(&self) -> usize {
        self.completed_disposals.as_ref().map_or(0, Cell::get)
    }

    pub(super) fn with_agent(mut self, provider: &Rc<Provider>, agent: &str) -> Self {
        self.integrations
            .push(Self::integration_for(provider, agent));
        self
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn with_native_sessions(mut self, access: Rc<dyn AgentNativeSessionAccess>) -> Self {
        Rc::get_mut(&mut self.integrations[0])
            .unwrap()
            .native_sessions = Some(access);
        self
    }

    pub(super) fn with_files(mut self, files: Rc<dyn ExecutionFilesService>) -> Self {
        self.files = Some(files);
        self
    }

    pub(in crate::server::tests) fn integration_for(
        provider: &Rc<Provider>,
        agent: &str,
    ) -> Rc<AgentIntegration> {
        assert_eq!(provider.agent_id.get_or_init(|| agent.into()), agent);
        let mut defaults = settings();
        defaults.owner_id = agent.into();
        let integration = AgentIntegration {
            descriptor: AgentDescriptor {
                id: agent.into(),
                label: "Synthetic agent".into(),
                icon: None,
                supported_permission_modes: vec![
                    PermissionMode::Default,
                    PermissionMode::ManualBypass,
                ],
                supported_thinking_modes: [
                    ThinkingMode::None,
                    ThinkingMode::Medium,
                    ThinkingMode::Ultra,
                ]
                .into_iter()
                .chain(
                    provider
                        .persistent_effort
                        .get()
                        .then_some(ThinkingMode::Persistent),
                )
                .collect(),
                supports_images: provider.supports_images.get(),
                supports_project_path_update: provider.project_path_updates.get(),
                requires_native_path_for_project_path_update: false,
                supported_endpoint_protocols: if provider.endpoint_fixture.get() {
                    vec![ApiProtocol::OpenAiCompatible]
                } else {
                    vec![]
                },
                configuration: vec![],
            },
            literal_execution: provider
                .command_model
                .get()
                .map(|model| AgentLiteralExecution {
                    selection_label: "Synthetic literal input".into(),
                    input_format_by_model: json!({}).into(),
                    command_models: vec![model.into()],
                }),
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
            readiness: None,
            auth: None,
            commands: None,
            compaction: provider
                .compaction_enabled
                .get()
                .then(|| provider.clone() as Rc<dyn AgentCompaction>),
            forking: provider
                .forking_enabled
                .get()
                .then(|| provider.clone() as Rc<dyn AgentNativeFork>),
            steering: provider
                .steering_enabled
                .get()
                .then(|| provider.clone() as Rc<dyn AgentSteering>),
            endpoints: provider
                .endpoint_fixture
                .get()
                .then(|| provider.clone() as Rc<dyn AgentEndpoints>),
            single_query: provider
                .single_query_enabled
                .get()
                .then(|| provider.clone() as Rc<dyn AgentSingleQuery>),
            native_history_import: (!provider.native_history_disabled.get())
                .then(|| provider.clone() as Rc<dyn AgentHistoryImport>),
            native_availability: None,
            native_activity: Some(provider.clone()),
            native_sessions: provider.native_sessions.borrow().clone(),
            configuration_validation: Some(provider.clone()),
            session_configuration: Some(provider.clone()),
            project_path_updates: provider
                .project_path_updates
                .get()
                .then(|| provider.clone() as Rc<dyn AgentProjectPathUpdates>),
            usage_history: None,
            cli_updates: None,
        };
        Rc::new(integration)
    }

    pub(in crate::server::tests) fn with_project_inspect(mut self, inspect: Rc<dyn Fn()>) -> Self {
        self.project_inspect = Some(inspect);
        self
    }
}

#[async_trait(?Send)]
impl ExecutionRuntimeApi for Local {
    fn id(&self) -> &str {
        "local"
    }

    fn availability(&self) -> ExecutorAvailability {
        if self.base.is_some() {
            ExecutorAvailability::Ready
        } else {
            ExecutorAvailability::Offline
        }
    }

    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        let project_base_path = self.base.clone().ok_or_else(|| {
            AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "Local executor is unavailable",
            )
        })?;
        Ok(ExecutorInfo {
            executor_id: self.id().into(),
            instance_id: INSTANCE.into(),
            project_base_path,
            integration_ids: self
                .integrations
                .iter()
                .map(|agent| agent.descriptor.id.clone())
                .collect(),
            services: ExecutorServices {
                files: self.files.is_some(),
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                browser: false,
                script_evaluation: false,
            },
        })
    }

    async fn get_agent_integration(
        &self,
        agent: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        Ok(self
            .integrations
            .iter()
            .find(|integration| integration.descriptor.id == agent)
            .unwrap()
            .clone())
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Ok(Rc::new(Project {
            delay: self.project_delay.take(),
            project_barrier: self.project_barrier.clone(),
            project_resolutions: self.project_resolutions.clone(),
            file_mention_failure: self.file_mention_failure.clone(),
            before_inspect: self.project_inspect.clone(),
            ticket_default: self.ticket_default.borrow().clone(),
        }))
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
        self.files
            .clone()
            .ok_or_else(|| "No fixture Files service".into())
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
    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }
    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }
    async fn dispose(&self) -> ExecutorResult<()> {
        if let Some(completed) = &self.completed_disposals {
            tokio::task::yield_now().await;
            completed.set(completed.get() + 1);
        }
        Ok(())
    }
}

type TicketDefault =
    dyn Fn(
        TicketProjectDefaultRequest,
        Option<ExecutorCallOptions<AbortSignal>>,
    ) -> futures::future::LocalBoxFuture<'static, ExecutorResult<TicketProjectDefault>>;

struct Project {
    delay: std::time::Duration,
    project_barrier: Rc<Cell<Option<Barrier>>>,
    project_resolutions: Rc<RefCell<VecDeque<String>>>,
    file_mention_failure: Rc<Cell<Option<&'static str>>>,
    before_inspect: Option<Rc<dyn Fn()>>,
    ticket_default: Option<Rc<TicketDefault>>,
}

#[async_trait(?Send)]
impl ExecutionProjectService for Project {
    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        match &self.ticket_default {
            Some(resolve) => resolve(request, options).await,
            None => Err("Fixture does not infer ticket projects".into()),
        }
    }

    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if let Some((entered, release)) = self.project_barrier.take() {
            entered.send(()).unwrap();
            release.await?;
        }
        if let Some(before_inspect) = &self.before_inspect {
            before_inspect();
        }
        Ok(ExecutionProjectInspectResponse {
            resolution: ProjectResolution::Available {
                effective_project_key: self
                    .project_resolutions
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or(request.project_path),
            },
            is_git_repository: Some(false),
        })
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        if let Some(message) = self.file_mention_failure.take() {
            return Err(message.into());
        }
        Ok(request.command)
    }
}

#[derive(Default)]
pub(in crate::server::tests) struct Provider {
    pub(super) supports_images: Cell<bool>,
    pub(super) command_model: Cell<Option<&'static str>>,
    pub(super) endpoint_fixture: Cell<bool>,
    pub(super) single_query_enabled: Cell<bool>,
    pub(super) persistent_effort: Cell<bool>,
    pub(super) unreported_local: Cell<bool>,
    pub(super) validated_endpoints: RefCell<Vec<(AgentEndpointSelection, Option<f64>)>>,
    agent_id: OnceCell<String>,
    pub(super) project_delay: Rc<Cell<std::time::Duration>>,
    pub(super) project_barrier: Rc<Cell<Option<Barrier>>>,
    pub(super) project_resolutions: Rc<RefCell<VecDeque<String>>>,
    pub(super) file_mention_failure: Rc<Cell<Option<&'static str>>>,
    pub(super) ticket_default: Rc<RefCell<Option<Rc<TicketDefault>>>>,
    pub(super) request_permission: Cell<bool>,
    pub(super) before_permission_response: Cell<Option<PermissionResponseObserver>>,
    pub(super) decisions: RefCell<Vec<AgentPermissionRespondRequest>>,
    pub(super) forking_enabled: Cell<bool>,
    pub(super) fork_history: RefCell<Option<std::path::PathBuf>>,
    pub(super) materialized_fork_barrier: Cell<Option<Barrier>>,
    pub(super) fork_delay: Cell<std::time::Duration>,
    pub(super) forks: RefCell<Vec<AgentNativeForkRequest>>,
    pub(super) steering_enabled: Cell<bool>,
    pub(super) steer_available: Cell<bool>,
    pub(super) steer_outcome_unknown: Cell<bool>,
    pub(super) shutdown_steer: Cell<bool>,
    pub(super) reject_steer: Cell<bool>,
    pub(super) resume_result: Cell<Option<ExecutorResult<()>>>,
    pub(super) steers: RefCell<Vec<AgentSteerRequest>>,
    pub(super) abort_count: Cell<usize>,
    pub(super) project_path_updates: Cell<bool>,
    pub(super) worker_instance: Cell<Option<&'static str>>,
    pub(super) relocated_session: RefCell<Option<AgentNativeSessionRef>>,
    pub(super) project_path_refusal: Cell<bool>,
    pub(super) prepared_project_paths: RefCell<Vec<AgentPrepareProjectPathUpdateRequest>>,
    pub(super) catalog_model: Cell<Option<(&'static str, bool)>>,
    listeners: Rc<ListenerSet<Listener>>,
    pub(super) start: Cell<Option<oneshot::Sender<Launch>>>,
    pub(super) start_release: Cell<Option<oneshot::Receiver<()>>>,
    pub(super) start_count: Cell<usize>,
    pub(super) resumed: RefCell<Vec<String>>,
    pub(super) compaction_enabled: Cell<bool>,
    pub(super) session_fact_barrier: Cell<Option<Barrier>>,
    pub(super) history: RefCell<Vec<AgentImportedTranscriptRow>>,
    pub(super) native_history_disabled: Cell<bool>,
    pub(super) import_failure: Cell<Option<&'static str>>,
    pub(super) import_barrier: Cell<Option<Barrier>>,
    pub(super) before_resume: Cell<Option<ResumeObserver>>,
    pub(super) before_configuration: Cell<Option<ConfigurationObserver>>,
    pub(super) configuration_applies: RefCell<Vec<AgentSessionConfigurationUpdate>>,
    pub(super) before_start: Cell<Option<StartObserver>>,
    pub(super) start_reply_after_terminal: Cell<Option<oneshot::Receiver<ExecutorResult<()>>>>,
    pub(super) start_terminal_outcome: Cell<Option<AgentRunOutcome>>,
    pub(super) resume_barrier: Cell<Option<Barrier>>,
    pub(super) held_terminal: Cell<Option<oneshot::Sender<HeldRun>>>,
    pub(super) resume_admission_barrier: Cell<Option<Barrier>>,
    pub(super) native_at: Cell<Option<&'static str>>,
    pub(super) native_probe_result: Cell<Option<ExecutorResult<AgentNativeActivityResult>>>,
    pub(super) probed: Notify,
    pub(super) native_sessions: RefCell<Option<Rc<dyn AgentNativeSessionAccess>>>,
}

type Barrier = (oneshot::Sender<()>, oneshot::Receiver<()>);
type ResumeObserver = Box<dyn FnOnce(&AgentExecutionResumeRequest)>;
type StartObserver = Box<dyn FnOnce(&AgentExecutionStartRequest) -> ExecutorResult<()>>;
type ConfigurationObserver = Box<dyn FnOnce(&AgentSessionConfiguration) -> ExecutorResult<()>>;
type PermissionResponseObserver =
    Box<dyn FnOnce() -> futures::future::LocalBoxFuture<'static, ExecutorResult<()>>>;
type Listener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;

pub(super) struct Launch {
    pub(super) chat: String,
    pub(super) run: String,
    pub(super) signal: CancellationToken,
}

pub(super) struct HeldRun {
    context: AgentExecutionContext,
    listeners: Rc<ListenerSet<Listener>>,
}

impl HeldRun {
    pub(super) fn steerable(&self) -> ExecutorResult<()> {
        publish(
            &self.listeners,
            &self.context,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Steerable {
                run_id: self.context.run_id.clone(),
            }),
        )
    }

    pub(super) fn rows(&self, content: &str) -> ExecutorResult<()> {
        publish(
            &self.listeners,
            &self.context,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message: ChatMessage::Assistant(AssistantMessage {
                        timestamp: super::AT.into(),
                        content: content.into(),
                        questions: None,
                    }),
                    provider_meta: None,
                }],
            }),
        )
    }

    pub(super) fn finish(&self) -> ExecutorResult<()> {
        self.finish_with(None)
    }

    pub(super) fn finish_with(
        &self,
        final_response: Option<garcon_interface::producer::AgentFinalResponse>,
    ) -> ExecutorResult<()> {
        publish(
            &self.listeners,
            &self.context,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                run_id: self.context.run_id.clone(),
                outcome: AgentRunOutcome::Finished { final_response },
                working_directory: None,
            }),
        )
    }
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

fn handle(context: &AgentExecutionContext) -> AgentExecutionHandle {
    create_agent_resource_ref(
        context.producer_binding.scope.clone(),
        AgentExecutionKind::Execution,
        || context.run_id.clone(),
    )
}

fn publish(
    listeners: &ListenerSet<Listener>,
    context: &AgentExecutionContext,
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
    fn own_scope(&self) -> AgentResourceScope {
        AgentResourceScope {
            executor_id: "local".into(),
            instance_id: self.worker_instance.get().unwrap_or(INSTANCE).into(),
            integration_id: self.agent_id.get().unwrap().clone(),
        }
    }

    fn started(&self, context: &AgentExecutionContext) -> ExecutorResult<()> {
        publish(
            &self.listeners,
            context,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Started {
                run_id: context.run_id.clone(),
            }),
        )
    }

    async fn publish_held_session_fact(
        &self,
        context: &AgentExecutionContext,
    ) -> ExecutorResult<bool> {
        let Some((entered, release)) = self.session_fact_barrier.take() else {
            return Ok(false);
        };
        entered.send(()).unwrap();
        release.await?;
        let id = "synthetic-reestablished-session";
        publish(
            &self.listeners,
            context,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::Session {
                session: AgentEstablishedSession {
                    agent_session_id: id.into(),
                    native_session: Some(AgentNativeSessionRef {
                        owner_id: AGENT.into(),
                        schema_version: 1,
                        value: json!({ "id": id }).into(),
                    }),
                    native_seed_receipt: None,
                },
            }),
        )?;
        Ok(true)
    }
}

#[async_trait(?Send)]
impl AgentExecution for Provider {
    async fn start(
        &self,
        request: AgentExecutionStartRequest,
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
        let mut established = session();
        if self.agent_id.get().unwrap() != AGENT {
            let id = self.agent_id.get().unwrap();
            established.agent_session_id = format!("synthetic-{id}-session");
            established.native_session = Some(AgentNativeSessionRef {
                owner_id: id.clone(),
                schema_version: 1,
                value: json!({"id":established.agent_session_id}).into(),
            });
        }
        publish(
            &self.listeners,
            &context,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::Session {
                session: established,
            }),
        )?;
        if let Some(reply) = self.start_reply_after_terminal.take() {
            publish(
                &self.listeners,
                &context,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id: context.run_id.clone(),
                    outcome: self.start_terminal_outcome.take().unwrap_or(
                        AgentRunOutcome::Finished {
                            final_response: None,
                        },
                    ),
                    working_directory: None,
                }),
            )?;
            reply.await??;
        }
        Ok(handle(&context))
    }

    async fn resume(
        &self,
        request: AgentExecutionResumeRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        if let Some(check) = self.before_resume.take() {
            check(&request);
        }
        self.resumed.borrow_mut().push(request.prompt);
        if let Some(result) = self.resume_result.take() {
            result?;
        }
        let context = request.context;
        if let Some((entered, release)) = self.resume_admission_barrier.take() {
            entered.send(()).unwrap();
            release.await?;
        }
        self.started(&context)?;
        if self.publish_held_session_fact(&context).await? {
            return Ok(handle(&context));
        }
        if self.request_permission.replace(false) {
            let occurrence = "synthetic-permission";
            let response = create_agent_resource_ref(
                self.own_scope(),
                AgentPermissionResponseKind::PermissionResponse,
                || "synthetic-permission-handle".into(),
            );
            publish(
                &self.listeners,
                &context,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Permission {
                    run_id: context.run_id.clone(),
                    permission: AgentProducerPermission::Requested {
                        lifecycle: AgentRequestedPermission::Requested {
                            permission_occurrence_id: occurrence.into(),
                            requested_tool: Box::new(ToolUseChatMessage::Bash {
                                timestamp: super::AT.into(),
                                tool_id: "synthetic-tool".into(),
                                command: "printf synthetic".into(),
                                description: None,
                            }),
                            options: vec![],
                            reason: None,
                        },
                        decision: AgentPermissionResponseCapability {
                            permission_occurrence_id: occurrence.into(),
                            response,
                        },
                    },
                }),
            )?;
        }
        let result = handle(&context);
        let run = HeldRun {
            context,
            listeners: self.listeners.clone(),
        };
        if let Some(held) = self.held_terminal.take() {
            held.send(run).ok().unwrap();
        } else if let Some((entered, release)) = self.resume_barrier.take() {
            entered.send(()).unwrap();
            tokio::task::spawn_local(async move {
                if release.await.is_ok() {
                    run.finish().unwrap();
                }
            });
        } else {
            run.finish()?;
        }
        Ok(result)
    }

    async fn abort(
        &self,
        _: AgentExecutionHandle,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        self.abort_count.set(self.abort_count.get() + 1);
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
impl AgentCompaction for Provider {
    async fn compact(
        &self,
        request: AgentExecutionResumeRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.started(&request.context)?;
        if !self.publish_held_session_fact(&request.context).await? {
            return Err("Synthetic compaction requires a held session publication".into());
        }
        Ok(handle(&request.context))
    }
}

#[async_trait(?Send)]
impl AgentProducers for Provider {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.own_scope())
    }

    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(request.binding.scope, self.own_scope());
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

    fn subscribe(&self, listener: Rc<Listener>) -> Subscription {
        self.listeners.subscribe(listener)
    }
}

#[async_trait(?Send)]
impl AgentPermissions for Provider {
    async fn respond(
        &self,
        request: AgentPermissionRespondRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(request.response.id, "synthetic-permission-handle");
        assert!(options.unwrap().dispatch_deadline.is_some());
        if let Some(before) = self.before_permission_response.take() {
            before().await?;
        }
        self.decisions.borrow_mut().push(request);
        Ok(())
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
impl AgentSingleQuery for Provider {
    async fn run(&self, _: AgentSingleQueryRequest) -> ExecutorResult<String> {
        panic!("saving generation settings must not run a query")
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl AgentEndpoints for Provider {
    async fn validate(
        &self,
        selection: AgentEndpointSelection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.validated_endpoints
            .borrow_mut()
            .push((selection, options.unwrap().dispatch_deadline));
        Ok(())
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
}

impl AgentHistoryImport for Provider {
    fn load(
        &self,
        _: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        let barrier = self.import_barrier.take();
        let failure = self.import_failure.take();
        let rows = self.history.borrow().clone();
        stream::once(async move {
            if let Some((entered, release)) = barrier {
                entered.send(()).unwrap();
                release.await?;
            }
            if let Some(message) = failure {
                return Err(message.into());
            }
            Ok(rows)
        })
        .boxed_local()
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for Provider {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        assert!(!request.signal.is_cancelled());
        let delay = self.fork_delay.get();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
            assert!(!request.signal.is_cancelled());
        }
        self.forks.borrow_mut().push(request);
        if let Some(path) = self.fork_history.borrow().as_ref() {
            std::fs::write(path, "synthetic child history")?;
            return Ok(AgentNativeForkOutcome::Materialized {
                session: AgentEstablishedSession {
                    agent_session_id: "synthetic-fork-session".into(),
                    native_session: None,
                    native_seed_receipt: None,
                },
            });
        }
        if let Some((entered, release)) = self.materialized_fork_barrier.take() {
            entered.send(()).unwrap();
            release.await?;
            return Ok(AgentNativeForkOutcome::Materialized {
                session: AgentEstablishedSession {
                    agent_session_id: "synthetic-fork-session".into(),
                    native_session: None,
                    native_seed_receipt: None,
                },
            });
        }
        Ok(AgentNativeForkOutcome::Unmaterialized)
    }

    async fn discard(
        &self,
        _: AgentEstablishedSession,
        _: CancellationToken,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        let path = self
            .fork_history
            .borrow()
            .clone()
            .ok_or("unexpected discard")?;
        std::fs::remove_file(path)?;
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentSteering for Provider {
    async fn capture_target(
        &self,
        _: AgentSteerTargetRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentSteerTarget>> {
        Ok(self.steer_available.get().then(|| {
            create_agent_resource_ref(self.own_scope(), AgentSteerTargetKind::SteerTarget, || {
                "synthetic-steer-target".into()
            })
        }))
    }

    async fn steer(
        &self,
        request: AgentSteerRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentSteerResult> {
        assert!(request.target.is_some());
        self.steers.borrow_mut().push(request);
        if self.shutdown_steer.get() {
            return Err(garcon_interface::domain_error::DomainError::new(
                garcon_contract::error_codes::ErrorCode::SERVER_SHUTTING_DOWN,
                "Shutdown",
                503,
                false,
            )
            .into());
        }
        if self.reject_steer.get() {
            return Ok(AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::NotSent,
                message: "Synthetic refused steer".into(),
            });
        }
        if self.steer_outcome_unknown.get() {
            return Ok(AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::Unknown,
                message: "Synthetic steer transport closed".into(),
            });
        }
        Ok(AgentSteerResult::Accepted)
    }
}

#[async_trait(?Send)]
impl AgentConfigurationValidation for Provider {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        _: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.before_configuration.take().map_or(Ok(()), |check| {
            assert!(!options.unwrap().signal.unwrap().is_cancelled());
            check(&configuration)
        })
    }
}

#[async_trait(?Send)]
impl AgentSessionConfigurationUpdates for Provider {
    async fn apply(
        &self,
        session_id: &str,
        update: AgentSessionConfigurationUpdate,
        _: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(session_id, session().agent_session_id);
        assert!(options.unwrap().dispatch_deadline.is_some());
        self.configuration_applies.borrow_mut().push(update);
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentProjectPathUpdates for Provider {
    async fn prepare(
        &self,
        request: AgentPrepareProjectPathUpdateRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentPreparedProjectPathUpdate>> {
        use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};

        self.prepared_project_paths.borrow_mut().push(request);
        if self.project_path_refusal.get() {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::PROJECT_PATH_DESTINATION_REJECTED,
                "Destination directory belongs to another project",
                false,
                None,
            )
            .into());
        }
        Ok(self.relocated_session.borrow().clone().map(|native| AgentPreparedProjectPathUpdate {
            preparation: create_agent_resource_ref(self.own_scope(), garcon_interface::resources::AgentProjectPathPreparationKind::ProjectPathPreparation, || "synthetic-preparation".into()),
            native_session: garcon_js::OptionalNullable::some(native),
        }))
    }

    async fn commit(
        &self,
        _: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        panic!("fixture does not return a provider preparation handle");
    }

    async fn rollback(
        &self,
        _: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        panic!("fixture does not return a provider preparation handle");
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
        if let Some(result) = self.native_probe_result.take() {
            return result;
        }
        Ok(AgentNativeActivityResult::Ready {
            value: AgentNativeActivity {
                last_entry_at: self.native_at.get().map(str::to_owned),
            },
        })
    }
}
