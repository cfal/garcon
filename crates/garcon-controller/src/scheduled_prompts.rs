use garcon_base::reference_retention::RetainReferences;
use std::{
    cell::{OnceCell, RefCell},
    path::Path,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::subscription::Subscription;
use garcon_chats::{
    agent_schedule_controller::{AgentCommandScheduler, AgentScheduleError},
    chat_id_allocator::ChatIdAllocator,
    store::ChatRegistry,
};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    error_codes::ErrorCode,
    execution_defaults::{is_permission_mode_supported, is_thinking_mode_supported},
    preambles::PreambleId,
    scheduled_prompts::{
        NewChatScheduledPromptTarget, ScheduleForChatRequest, ScheduledPrompt,
        ScheduledPromptExecutionSelection,
    },
    script::{ScriptSchedule, ScriptScheduledPrompt},
    template_tokens::TEMPLATE_VALIDATION_VALUES,
    ws_events::ScheduledPromptsInvalidatedMessage,
};
use garcon_execution::{
    registered_execution_commands::chat_execution_policy,
    scheduled_prompts::{
        dispatcher::{ScheduledPromptCommands, ScheduledPromptDispatcher},
        registered_commands::RegisteredScheduledPromptCommands,
        run_log::ScheduledPromptRunLog,
        scheduler::{
            ScheduledProjectInspector, ScheduledPromptChat,
            ScheduledPromptCreationOutcomeUnknownError, ScheduledPromptScheduler,
            ScheduledPromptSchedulerDependencies, ScheduledPromptValidation,
            ScheduledWorkflowDispatch, TokioCronRuntime,
        },
    },
    workflow_control::{WorkflowControlFence, WorkflowControlIdentity, WorkflowControlTarget},
};
use garcon_http::{
    compose_routes::RouteMap,
    http_route_types::Route,
    routes::{
        scheduled_prompts::create_scheduled_prompt_routes, workflow_approval::TriggerAuthority,
    },
    ws::{BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_js::Clock;
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::{
    api_providers::endpoint_resolver::{ApiProviderEndpointResolver, ModelSelectionInput},
    preambles::{
        matching::NewChatPreambleContext, selection::resolve_chat_preamble_selection,
        store::PreambleStore,
    },
    scheduled_prompts::store::{ScheduledPromptStore, ScheduledPromptStoreOptions},
};

mod workflow;

#[cfg(test)]
mod tests;

pub(crate) struct ScheduledPromptDeps<'a> {
    pub workspace: &'a Path,
    pub chats: Rc<ChatRegistry>,
    pub directory: Rc<AgentDirectory>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub inspect_project: Rc<dyn ScheduledProjectInspector>,
    pub preambles: Rc<PreambleStore>,
    pub commands: Rc<dyn ScheduledPromptCommands>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub retain_executor_references: RetainReferences,
    pub retain_provider_references: Option<RetainReferences>,
    pub clock: Rc<dyn Clock>,
}

pub(crate) struct ScheduledPrompts {
    store: Rc<ScheduledPromptStore>,
    scheduler: Rc<ScheduledPromptScheduler>,
    clock: Rc<dyn Clock>,
    subscriptions: RefCell<Vec<Subscription>>,
    trusted_commands: OnceCell<Rc<RegisteredScheduledPromptCommands>>,
    trigger_authority: OnceCell<TriggerAuthority>,
}

impl ScheduledPrompts {
    pub(crate) fn initialize(deps: ScheduledPromptDeps<'_>) -> Self {
        let store = Rc::new(ScheduledPromptStore::new(
            deps.workspace,
            ScheduledPromptStoreOptions {
                retain_executor_references: Some(deps.retain_executor_references),
                retain_provider_references: deps.retain_provider_references,
            },
            deps.clock.clone(),
        ));
        let allocate_chat_id = {
            let (chat_ids, chats) = (deps.chat_ids.clone(), deps.chats.clone());
            Rc::new(move || Ok(chat_ids.allocate(|id| chats.has_chat(id))?))
        };
        let scheduler = ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
            store: store.clone(),
            run_log: ScheduledPromptRunLog::default(),
            dispatcher: Rc::new(ScheduledPromptDispatcher::new(
                deps.commands,
                allocate_chat_id,
                deps.clock.clone(),
            )),
            validation: Rc::new(Validation {
                chats: deps.chats,
                directory: deps.directory,
                endpoints: deps.endpoints,
                preambles: deps.preambles,
            }),
            inspect_project: deps.inspect_project,
            cron: Rc::new(TokioCronRuntime(deps.clock.clone())),
            clock: deps.clock.clone(),
        });
        Self {
            store,
            scheduler,
            clock: deps.clock,
            subscriptions: RefCell::default(),
            trusted_commands: OnceCell::new(),
            trigger_authority: OnceCell::new(),
        }
    }

    pub(crate) async fn start(self: &Rc<Self>) -> ExecutorResult<()> {
        self.scheduler.start(self.clock.now_ms()).await
    }

    pub(crate) fn stop(&self) {
        self.subscriptions.borrow_mut().clear();
        self.scheduler.stop();
    }

    pub(crate) async fn drain(&self) {
        self.scheduler.drain().await;
    }

    pub(crate) fn persistence(&self) -> garcon_stores::persistence::Persistence {
        self.store.persistence()
    }

    #[cfg(test)]
    pub(crate) fn spawn_tracked<T: 'static>(
        &self,
        work: impl std::future::Future<Output = T> + 'static,
    ) -> tokio::task::JoinHandle<T> {
        self.scheduler.spawn_tracked(work)
    }

    pub(crate) fn routes(&self) -> RouteMap<Route> {
        create_scheduled_prompt_routes(&self.scheduler, self.trigger_authority.get().cloned())
    }

    pub(crate) fn references_api_provider(&self, id: &str) -> bool {
        self.store.references_api_provider(id)
    }

    pub(crate) async fn paused_workflow_schedules(
        &self,
        definition_id: &str,
    ) -> ExecutorResult<Option<usize>> {
        self.scheduler
            .paused_workflow_schedules(definition_id)
            .await
    }

    pub(crate) fn references_workflow_executor(&self, id: &str) -> bool {
        self.store.references_workflow_executor(id)
    }

    pub(crate) fn bind_workflows(
        &self,
        workflows: &crate::workflows::WorkflowFeatures,
        authority: TriggerAuthority,
    ) {
        let scheduler = Rc::downgrade(&self.scheduler);
        if let Some(subscription) = authority.on_revocation(move || {
            if let Some(scheduler) = scheduler.upgrade() {
                scheduler.revoke_workflow_admissions();
            }
        }) {
            self.subscriptions.borrow_mut().push(subscription);
        }
        let dispatch: Rc<dyn ScheduledWorkflowDispatch> = Rc::new(workflow::WorkflowDispatch::new(
            workflows,
            authority.clone(),
        ));
        assert!(self.scheduler.bind_workflow_dispatch(dispatch));
        assert!(self.trigger_authority.set(authority).is_ok());
    }

    pub(crate) fn bind_trusted_commands(&self, commands: Rc<RegisteredScheduledPromptCommands>) {
        assert!(self.trusted_commands.set(commands).is_ok());
    }

    pub(crate) async fn schedule_from_workflow(
        self: &Rc<Self>,
        caller: WorkflowControlIdentity,
        target: WorkflowControlTarget,
        request: ScriptSchedule,
        fence: WorkflowControlFence,
    ) -> Result<ScriptScheduledPrompt, AgentScheduleError> {
        let commands = self
            .trusted_commands
            .get()
            .ok_or_else(|| {
                AgentScheduleError::Failed(
                    "Workflow scheduled prompt admission is unavailable".into(),
                )
            })?
            .clone();
        let grant = commands
            .workflow_prompt_grant(caller, &target, &fence)
            .map_err(AgentScheduleError::Failed)?;
        let owner = self.clone();
        self.scheduler
            .spawn_tracked(async move {
                let stored_grant = grant.clone();
                garcon_chats::script_operations::schedule::schedule(
                    &target.chat_id,
                    request,
                    || commands.check_workflow_prompt(&grant, &target, &fence),
                    async move |request, admit| {
                        schedule_result(
                            owner
                                .scheduler
                                .schedule_workflow_prompt(&request, stored_grant, admit)
                                .await,
                        )
                    },
                )
                .await
            })
            .await
            .map_err(|error| AgentScheduleError::Failed(error.into()))?
    }

    pub(crate) fn on_invalidated(&self, sockets: &Rc<BrowserSockets>) {
        let sockets = Rc::downgrade(sockets);
        let subscription = self.scheduler.on_invalidated(Rc::new(move |reason| {
            let payload = serde_json::to_vec(&ScheduledPromptsInvalidatedMessage::new(reason));
            if let (Some(sockets), Ok(payload)) = (sockets.upgrade(), payload) {
                sockets.publish(CHAT_TOPIC, &payload.into());
            }
        }));
        self.subscriptions.borrow_mut().push(subscription);
    }

    pub(crate) fn agent_scheduler(self: &Rc<Self>) -> Rc<dyn AgentCommandScheduler> {
        Rc::new(ScheduledAgentCommands(self.scheduler.clone()))
    }

    pub(crate) fn script_scheduler(&self) -> &Rc<ScheduledPromptScheduler> {
        &self.scheduler
    }

    pub(crate) fn script_now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub(crate) fn script_revision(&self) -> u64 {
        self.store.revision()
    }

    pub(crate) fn has_schedule_grant(&self, id: &str) -> bool {
        self.store.has_workflow_prompt(id) || self.store.has_workflow_grant(id)
    }

    pub(crate) fn count_schedules(&self, matches: impl Fn(&ScheduledPrompt) -> bool) -> usize {
        self.store.count_matching(matches)
    }

    pub(crate) fn script_schedule(&self, id: &str) -> Option<ScheduledPrompt> {
        self.store.get(id).filter(|_| !self.has_schedule_grant(id))
    }

    pub(crate) fn project_script_schedule<T>(
        &self,
        revision: u64,
        position: usize,
        project: impl FnOnce(&ScheduledPrompt) -> Option<T>,
    ) -> Option<T> {
        self.store
            .project_at(revision, position, |prompt| {
                if self.has_schedule_grant(&prompt.id) {
                    return None;
                }
                project(prompt)
            })
            .flatten()
    }

    pub(crate) async fn schedule_script_prompt(
        &self,
        request: ScheduleForChatRequest,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> Result<ScheduledPrompt, AgentScheduleError> {
        schedule_result(
            self.scheduler
                .schedule_for_chat_checked(&request, None, admit)
                .await,
        )
    }
}

struct ScheduledAgentCommands(Rc<ScheduledPromptScheduler>);

#[async_trait(?Send)]
impl AgentCommandScheduler for ScheduledAgentCommands {
    async fn schedule_for_chat(
        &self,
        request: ScheduleForChatRequest,
    ) -> Result<ScheduledPrompt, AgentScheduleError> {
        schedule_result(self.0.schedule_for_chat(&request, None).await)
    }
}

fn schedule_result(
    result: ExecutorResult<
        garcon_execution::scheduled_prompts::scheduler::ScheduledPromptCreationResult,
    >,
) -> Result<ScheduledPrompt, AgentScheduleError> {
    result
        .map(|created| created.scheduled_prompt)
        .map_err(
            |error| match error.downcast::<ScheduledPromptCreationOutcomeUnknownError>() {
                Ok(error) => AgentScheduleError::OutcomeUnknown {
                    schedule_id: error.schedule_id.clone(),
                    cause: error.into(),
                },
                Err(error) => AgentScheduleError::Failed(error),
            },
        )
}

struct Validation {
    chats: Rc<ChatRegistry>,
    directory: Rc<AgentDirectory>,
    endpoints: Rc<ApiProviderEndpointResolver>,
    preambles: Rc<PreambleStore>,
}

impl ScheduledPromptValidation for Validation {
    fn get_chat(&self, chat_id: &str) -> Option<ScheduledPromptChat> {
        let chat = self.chats.get_chat(chat_id)?;
        Some(ScheduledPromptChat {
            executor_id: chat.executor_id.as_option().cloned(),
            selection: ScheduledPromptExecutionSelection {
                agent_id: chat.agent_id,
                agent_ownership_epoch: Some(chat.agent_ownership_epoch),
                model: Some(chat.model),
            },
        })
    }

    fn has_agent(&self, agent_id: &str, executor_id: Option<&str>) -> bool {
        self.directory.get(agent_id, executor_id).is_some()
    }

    fn assert_executor_ready(&self, executor_id: Option<&str>) -> ExecutorResult<()> {
        Ok(self.directory.require_ready(executor_id)?)
    }

    fn assert_execution_mode_selection_supported(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        let id = &target.agent_id;
        let agent = self
            .directory
            .get(id, target.executor_id.as_deref())
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::UNSUPPORTED_AGENT,
                    format!("Unsupported agent: {id}"),
                    422,
                    false,
                )
            })?;
        let problem = if !is_permission_mode_supported(
            target.permission_mode,
            &agent.descriptor.supported_permission_modes,
        ) {
            Some(format!(
                "Permission mode {} is not supported by {id}",
                target.permission_mode.as_str()
            ))
        } else if !is_thinking_mode_supported(
            target.thinking_mode,
            &agent.descriptor.supported_thinking_modes,
        ) {
            Some(format!(
                "Thinking mode {} is not supported by {id}",
                target.thinking_mode.as_str()
            ))
        } else {
            None
        };
        match problem {
            Some(message) => {
                Err(DomainError::new(ErrorCode::VALIDATION_FAILED, message, 422, false).into())
            }
            None => garcon_execution::session_settings_service::validate_selection_effort(
                &self.endpoints,
                ModelSelectionInput {
                    executor_id: target.executor_id.as_deref(),
                    agent_id: Some(&target.agent_id),
                    model: &target.model,
                    api_provider_id: target.api_provider_id.as_deref(),
                    model_endpoint_id: target.model_endpoint_id.as_deref(),
                },
                target.thinking_mode,
            ),
        }
    }

    fn chat_execution_policy(&self, chat_id: &str) -> ExecutorResult<AgentExecutionPolicy> {
        chat_execution_policy(&self.chats, &self.directory, chat_id)
    }

    fn execution_policy(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutorResult<AgentExecutionPolicy> {
        let agent = match self.directory.get(agent_id, executor_id) {
            Some(agent) => agent,
            None => self.directory.require(agent_id, executor_id)?,
        };
        Ok(if agent.literal_execution.is_some() {
            AgentExecutionPolicy::Literal
        } else {
            AgentExecutionPolicy::Conversation
        })
    }

    fn validate_explicit_preamble_selection(
        &self,
        canonical_project_path: &str,
        target: &NewChatScheduledPromptTarget,
        ordered_ids: &[PreambleId],
        retained: &[PreambleId],
    ) -> ExecutorResult<()> {
        resolve_chat_preamble_selection(
            &self.preambles.snapshot(),
            &NewChatPreambleContext {
                executor_id: target.executor_id.as_deref(),
                canonical_project_path,
                agent_id: &target.agent_id,
                tags: &target.tags,
            },
            TEMPLATE_VALIDATION_VALUES.chat_id,
            Some(ordered_ids),
            retained,
        )?;
        Ok(())
    }
}
