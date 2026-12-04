use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use garcon_agents_common::execution::resolve_endpoint::resolve_agent_endpoint;
use garcon_base::{executor_disconnect::as_agent_call_error, listener_set::ListenerSet};
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::{AgentDescriptor, AgentSettingsEnvelope},
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution::{
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdates, AgentRunningSession,
    },
    execution_v5::{
        AgentExecutionContextV5, AgentExecutionHandle, AgentExecutionKind, AgentExecutionV5,
        AgentResumeRequestV5, AgentStartRequestV5,
    },
    host::{AgentApiProviderReader, AgentHost},
    integration::AgentIntegration,
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream},
    producer::{
        AgentEstablishedSession, AgentPermissionRespondRequest, AgentPermissions,
        AgentProducerBindRequest, AgentProducerNotification, AgentProducers,
    },
    resources::{
        AgentInstanceCallOptions, AgentProducerBinding, AgentProducerBindingKind,
        AgentProjectPathPreparation, AgentProjectPathPreparationKind, AgentResourceRef,
        AgentResourceScope, ExecutorCallOptions, ExecutorResult,
    },
    services::{
        AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot, AgentCompaction, AgentLifecycle,
        AgentMigration, AgentTranslateLegacyModelRequest, AgentTranslateLegacyNativeSessionRequest,
        AgentTranslateLegacySettingsRequest,
    },
    transcript::{AgentChatReference, AgentNativeSessionRef},
    versioned_settings::VersionedSettings,
};
use garcon_js::{json::Opaque, optional_nullable::OptionalNullable};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub const AGENT: &str = "fixture";
pub const CHAT: &str = "1783725900000000";

type Listener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;
type Pause = (oneshot::Sender<CancellationToken>, oneshot::Receiver<()>);
type PathPause = (oneshot::Sender<()>, oneshot::Receiver<()>);

pub struct Provider {
    scope: AgentResourceScope,
    listeners: ListenerSet<Listener>,
    pub launches: Cell<usize>,
    pub aborts: Cell<usize>,
    pub imports: Cell<usize>,
    pub rollbacks: Cell<usize>,
    pub discards: Cell<usize>,
    pub reject_launch: Cell<bool>,
    pub launch_pause: Cell<Option<Pause>>,
    pub launch_error: Cell<Option<Box<dyn std::error::Error>>>,
    pub ignore_launch_cancellation: Cell<bool>,
    pub launch_endpoint: RefCell<Option<AgentEndpointSelection>>,
    credentials: Rc<dyn AgentApiProviderReader>,
    pub prepare_pause: Cell<Option<PathPause>>,
    active: RefCell<HashMap<String, CancellationToken>>,
    prepared: RefCell<Option<AgentProjectPathPreparation>>,
    forked: RefCell<Option<AgentEstablishedSession>>,
}

impl Provider {
    pub fn new(host: AgentHost) -> Self {
        Self {
            scope: host.scope,
            listeners: ListenerSet::default(),
            launches: Cell::new(0),
            aborts: Cell::new(0),
            imports: Cell::new(0),
            rollbacks: Cell::new(0),
            discards: Cell::new(0),
            reject_launch: Cell::new(false),
            launch_pause: Cell::default(),
            launch_error: Cell::default(),
            ignore_launch_cancellation: Cell::default(),
            launch_endpoint: RefCell::default(),
            credentials: host.api_providers,
            prepare_pause: Cell::default(),
            active: RefCell::default(),
            prepared: RefCell::default(),
            forked: RefCell::default(),
        }
    }

    pub fn integration(self: &Rc<Self>) -> AgentIntegration {
        AgentIntegration {
            descriptor: AgentDescriptor {
                id: AGENT.into(),
                label: "Synthetic provider".into(),
                icon: None,
                supported_permission_modes: vec![PermissionMode::Default],
                supported_thinking_modes: vec![ThinkingMode::None],
                supports_images: false,
                supports_project_path_update: true,
                requires_native_path_for_project_path_update: false,
                supported_endpoint_protocols: vec![],
                configuration: vec![],
            },
            literal_execution: None,
            attachments: None,
            execution: self.clone(),
            producers: self.clone(),
            permissions: self.clone(),
            catalog: self.clone(),
            settings: Rc::new(VersionedSettings::new(settings(), vec![], None)),
            lifecycle: self.clone(),
            migration: self.clone(),
            readiness: None,
            auth: None,
            commands: None,
            compaction: Some(self.clone()),
            forking: Some(self.clone()),
            steering: None,
            endpoints: None,
            single_query: None,
            legacy_history_import: None,
            native_history_import: Some(self.clone()),
            native_activity: None,
            native_sessions: None,
            configuration_validation: None,
            session_configuration: None,
            project_path_updates: Some(self.clone()),
            usage_history: None,
            cli_updates: None,
        }
    }

    async fn launch(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let count = self.launches.get() + 1;
        self.launches.set(count);
        let signal = options.and_then(|options| options.signal).unwrap();
        if let Some((entered, release)) = self.launch_pause.take() {
            entered.send(signal.clone()).unwrap();
            release.await.unwrap();
            if signal.is_cancelled() && !self.ignore_launch_cancellation.get() {
                return Err(garcon_base::errors::abort_error());
            }
        }
        if let Some(error) = self.launch_error.take() {
            return Err(error);
        }
        if self.reject_launch.get() {
            return Err("Synthetic native launch failed".into());
        }
        let endpoint = self.launch_endpoint.borrow().clone();
        if let Some(endpoint) = endpoint {
            assert!(
                resolve_agent_endpoint(self.credentials.as_ref(), Some(endpoint), &signal)
                    .await?
                    .is_some()
            );
        }
        let id = format!("execution-{count}");
        assert!(
            self.active
                .borrow_mut()
                .insert(id.clone(), CancellationToken::new())
                .is_none()
        );
        Ok(AgentResourceRef {
            scope: self.scope.clone(),
            kind: AgentExecutionKind::Execution,
            id,
        })
    }

    pub fn publish(&self, event: AgentProducerNotification) {
        for listener in self.listeners.iter_live() {
            listener(event.clone()).unwrap();
        }
    }
}

#[async_trait(?Send)]
impl AgentExecutionV5 for Provider {
    async fn start(
        &self,
        _: AgentStartRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.launch(options).await
    }
    async fn resume(
        &self,
        _: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.launch(options).await
    }
    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        self.aborts.set(self.aborts.get() + 1);
        assert_eq!(handle.scope, self.scope);
        Ok(self
            .active
            .borrow_mut()
            .remove(&handle.id)
            .is_some_and(|admission| {
                admission.cancel();
                true
            }))
    }
    async fn running_sessions(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        Ok(self
            .active
            .borrow()
            .keys()
            .map(|id| AgentRunningSession {
                agent_session_id: id.clone(),
                status: None,
                started_at: None,
            })
            .collect())
    }
}

#[async_trait(?Send)]
impl AgentCompaction for Provider {
    async fn compact(
        &self,
        _: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.launch(options).await
    }
}

#[async_trait(?Send)]
impl AgentProducers for Provider {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.scope.clone())
    }
    async fn bind(
        &self,
        _: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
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
        Err("Unexpected permission response".into())
    }
}

#[async_trait(?Send)]
impl AgentCatalog for Provider {
    async fn snapshot(&self, _: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        Ok(AgentCatalogSnapshot {
            models: vec![],
            default_model: "fixture".into(),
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
        stream::once(async {
            self.imports.set(self.imports.get() + 1);
            None
        })
        .filter_map(std::future::ready)
        .boxed_local()
    }
}

#[async_trait(?Send)]
impl AgentProjectPathUpdates for Provider {
    async fn prepare(
        &self,
        _: AgentPrepareProjectPathUpdateRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentPreparedProjectPathUpdate>> {
        assert!(
            self.prepared.borrow().is_none(),
            "previous path decision still owns the resource"
        );
        if let Some((entered, release)) = self.prepare_pause.take() {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        let preparation = AgentResourceRef {
            scope: self.scope.clone(),
            kind: AgentProjectPathPreparationKind::ProjectPathPreparation,
            id: format!("path-{}", self.rollbacks.get()),
        };
        self.prepared.replace(Some(preparation.clone()));
        Ok(Some(AgentPreparedProjectPathUpdate {
            preparation,
            native_session: OptionalNullable::ABSENT,
        }))
    }
    async fn commit(
        &self,
        _: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Err("Unexpected path commit".into())
    }
    async fn rollback(
        &self,
        preparation: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(self.prepared.take(), Some(preparation));
        self.rollbacks.set(self.rollbacks.get() + 1);
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for Provider {
    async fn fork(
        &self,
        _: AgentNativeForkRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        let mut session = session();
        session.agent_session_id = "synthetic-fork".into();
        assert!(self.forked.replace(Some(session.clone())).is_none());
        Ok(AgentNativeForkOutcome::Materialized { session })
    }
    async fn discard(
        &self,
        session: AgentEstablishedSession,
        _: CancellationToken,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(self.forked.take(), Some(session));
        self.discards.set(self.discards.get() + 1);
        Ok(())
    }
}

pub fn session() -> AgentEstablishedSession {
    AgentEstablishedSession {
        agent_session_id: "synthetic-session".into(),
        native_session: None,
        native_seed_receipt: None,
    }
}

fn settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: AGENT.into(),
        schema_version: 1,
        values: Opaque::from_value(json!({})),
    }
}

pub fn chat(project: &str) -> AgentChatReference {
    AgentChatReference {
        chat_id: CHAT.into(),
        project_path: project.into(),
        agent_id: AGENT.into(),
        model: "fixture".into(),
        agent_session_id: Some(session().agent_session_id),
        native_session: None,
        native_seed_receipt: None,
        carry_over_revision: "synthetic".into(),
        settings: settings(),
    }
}

pub async fn context(
    integration: &AgentIntegration,
    project: &str,
    run: &str,
) -> AgentExecutionContextV5 {
    context_for_chat(integration, project, CHAT, run).await
}

pub async fn context_for_chat(
    integration: &AgentIntegration,
    project: &str,
    chat_id: &str,
    run: &str,
) -> AgentExecutionContextV5 {
    // Direct transport cases stop at the consumer port. Transcript cases bind through Turns.
    integration.producers.install_fixture_consumer();
    let context = unbound_context(integration, project, chat_id, run);
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: context.producer_binding.clone(),
                chat_id: chat_id.into(),
            },
            None,
        )
        .await
        .unwrap();
    context
}

pub fn unbound_context(
    integration: &AgentIntegration,
    project: &str,
    chat_id: &str,
    run: &str,
) -> AgentExecutionContextV5 {
    let producer_binding = AgentResourceRef {
        scope: integration.producers.scope().unwrap(),
        kind: AgentProducerBindingKind::Producer,
        id: format!("binding-{run}"),
    };
    AgentExecutionContextV5 {
        chat_id: chat_id.into(),
        project_path: project.into(),
        model: "fixture".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings: settings(),
        endpoint: None,
        run_id: run.into(),
        producer_binding,
        submission: None,
    }
}

pub fn resume(context: AgentExecutionContextV5) -> AgentResumeRequestV5 {
    AgentResumeRequestV5 {
        context,
        agent_session_id: session().agent_session_id,
        native_session: None,
        prompt: "Synthetic input".into(),
        prompt_had_unpaired_surrogate: false,
        raw_prompt: None,
        attachments: vec![],
    }
}

pub fn start(context: AgentExecutionContextV5) -> AgentStartRequestV5 {
    AgentStartRequestV5 {
        context,
        prompt: "Synthetic input".into(),
        prompt_had_unpaired_surrogate: false,
        raw_prompt: None,
        attachments: vec![],
        carried_context: None,
    }
}

pub fn cancelled(signal: &CancellationToken) -> Option<ExecutorCallOptions> {
    Some(ExecutorCallOptions {
        signal: Some(signal.clone()),
        ..Default::default()
    })
}

pub fn assert_unknown(error: &(dyn std::error::Error + 'static)) {
    assert_eq!(
        as_agent_call_error(error).unwrap().outcome,
        AgentDeliveryOutcome::Unknown
    );
}
