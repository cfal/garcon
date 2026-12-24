mod compaction;
#[cfg(test)]
mod tests;

use std::{
    error::Error,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{
    event_loop::microtask_hop, keyed_lock::LockAborted, log::Logger,
    panic_containment::spawn_started_contained,
};
use garcon_chats::{
    carryover::{
        context::CreateCarriedContextInput,
        outcome::{CarryOverNotice, CarryOverOutcome, resolve_carry_over_outcome},
    },
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRegistryPatch},
};
use garcon_contract::{
    chat_parentage::ChatLineageKind, error_codes::ErrorCode, executors::effective_executor_id,
    transcript_notice_details::TranscriptNoticeDetail, trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::{
        AgentExecutionContext, AgentExecutionHandle, AgentExecutionResumeRequest,
        AgentExecutionStartRequest, AgentExecutionSubmission, WorkflowInputJson,
    },
    integration::AgentIntegration,
    producer::AgentRunFailureDetail,
    resources::{AgentProducerBinding, ExecutorCallOptions, assert_agent_resource_scope},
    services::{AgentSteerResult, AgentSteerTarget, AgentSteerTargetRequest},
};
use garcon_js::number_to_string;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    producer_lease::ProducerLease,
    service::TranscriptLedgerService,
    store::{LedgerKey, LedgerPin, TranscriptLedgerStore, in_ledger_callback},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ResolvedModelSelection,
};

use crate::{
    agent_registry::AgentRegistry,
    file_mentions_port::ResolveFileMentions,
    interactive_read::read_before,
    producer_bindings::{
        LaunchSettledEvent, ProducerBindingEvents, ProducerBindingOptions, ProducerBindingTarget,
        ProducerBindings, TranscriptProducerLease,
    },
    runtime_router_errors::{execution_setup_failure, is_lost_launch_reply},
    session_types::{
        AgentSteerOptions, ContextPreparationPhase, PreparedAgentPrompt, RunAgentTurnOptions,
        StartSessionOptions, assert_execution_admission_open,
    },
    steering_errors::{
        SteerDeliveryError, SteerDeliveryFailureOutcome, steering_unsupported_error,
    },
    transcript_notice_writer::TranscriptNoticeInput,
    turn_identity::TurnCommandType,
    turn_operation::{TurnOperationIds, operation_identity, operation_metadata},
    turn_terminal_settlement::TurnExecutionSnapshot,
    types::{
        AgentTurnRunnerPort, ExecutionOperationResult, PrepareSteerDelivery, PreparedTurnLedger,
    },
    workflow_control::assert_workflow_conversation,
};
use garcon_remote_client::directory::AgentDirectory;

use super::preparation::{
    LaunchTranscript, execution_configuration, require_chat_for_launch,
    resolve_execution_selection, validate_endpoint,
};
use super::session_lifecycle::NativePointBinding;

const EXECUTOR_OUTPUT_GAP_NOTICE: &str = "Some agent output could not be delivered from the executor. Reload from native history after this turn finishes to recover it.";

#[async_trait(?Send)]
pub trait LaunchContext {
    async fn create_carried_context(
        &self,
        input: CreateCarriedContextInput<'_>,
        excluded_ordinals: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome>;
    async fn append_carryover_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: CarryOverNotice,
    ) -> ExecutionOperationResult<()>;
}

pub struct RegisteredTurnRunnerOptions {
    pub chats: Rc<ChatRegistry>,
    pub directory: Rc<AgentDirectory>,
    pub file_mentions: Rc<dyn ResolveFileMentions>,
    pub registry: Rc<AgentRegistry>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub store: Rc<TranscriptLedgerStore>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub context: Rc<dyn LaunchContext>,
    pub max_sessions: f64,
    pub logger: Rc<dyn Logger>,
    pub new_id: Rc<dyn Fn() -> String>,
}

pub struct RegisteredTurnRunner {
    options: RegisteredTurnRunnerOptions,
    bindings: Rc<ProducerBindings>,
}

#[derive(Default)]
struct DispatchingRun {
    id: Option<String>,
    invoked: bool,
}

struct PendingLaunch<'a> {
    chat: &'a str,
    ledger: LaunchLedger,
}

enum LaunchLedger {
    Unpinned(LedgerKey),
    Prepared(PreparedTurnLedger),
}

impl PendingLaunch<'_> {
    fn require_prepared_view(&self, view_id: &str) -> ExecutionOperationResult<()> {
        if let LaunchLedger::Prepared(ledger) = &self.ledger
            && ledger.view.as_str() != view_id
        {
            return Err(LedgerError::StaleView {
                chat_id: self.chat.into(),
                requested_view_id: ledger.view.to_string(),
                current_view_id: view_id.into(),
            }
            .into());
        }
        Ok(())
    }
}

pub(crate) fn assert_deferred_fork_binding(
    options: &RunAgentTurnOptions,
    binding: &AgentProducerBinding,
) -> ExecutionOperationResult<()> {
    if let Some(plan) = &options.native_fork {
        assert_agent_resource_scope(&binding.scope, &plan.deferred().scope)
            .map_err(|error| *error)?;
    }
    Ok(())
}

impl RegisteredTurnRunner {
    pub fn session_limit(&self) -> usize {
        self.options.max_sessions as usize
    }

    pub fn new(options: RegisteredTurnRunnerOptions) -> Self {
        let events = BindingEvents {
            registry: Rc::downgrade(&options.registry),
            ledger: options.ledger.clone(),
            store: options.store.clone(),
            logger: options.logger.clone(),
        };
        let new_id = options.new_id.clone();
        let bindings = Rc::new(ProducerBindings::new(Rc::new(events), move || new_id()));
        Self { options, bindings }
    }

    pub fn has_admitted_provider_turn(&self, chat: &str) -> bool {
        self.options
            .ledger
            .active_run_id(chat)
            .is_some_and(|run| self.bindings.has_started(&run))
    }

    pub async fn start_session(
        &self,
        chat: &str,
        prompt: &str,
        options: StartSessionOptions,
    ) -> ExecutionOperationResult<()> {
        let launch = self.capture_launch(chat).map_err(execution_setup_failure)?;
        self.start_session_pending(launch, prompt, options).await
    }

    pub(crate) async fn start_session_prepared(
        &self,
        prompt: &str,
        options: StartSessionOptions,
        ledger: PreparedTurnLedger,
    ) -> ExecutionOperationResult<()> {
        let chat = ledger.key.chat_id.clone();
        let launch = PendingLaunch {
            chat: &chat,
            ledger: LaunchLedger::Prepared(ledger),
        };
        self.start_session_pending(launch, prompt, options).await
    }

    async fn start_session_pending(
        &self,
        launch: PendingLaunch<'_>,
        prompt: &str,
        options: StartSessionOptions,
    ) -> ExecutionOperationResult<()> {
        let run = RunAgentTurnOptions {
            images: options.images,
            model: options.model,
            permission_mode: options.permission_mode,
            thinking_mode: options.thinking_mode,
            agent_settings: options.agent_settings,
            client_request_id: options.client_request_id,
            client_message_id: options.client_message_id,
            turn_id: options.turn_id,
            command_type: options.command_type,
            execution_admission: options.execution_admission,
            api_provider_id: options.api_provider_id,
            model_endpoint_id: options.model_endpoint_id,
            approved_endpoint: options.approved_endpoint,
            managed_script_origin: options.managed_script_origin,
            script_control_guard: options.script_control_guard,
            script_profile: options.script_profile,
            ..Default::default()
        };
        self.start(
            launch,
            prompt,
            run,
            options.dispatch_deadline,
            options.on_context_preparation,
            options.workflow_input,
        )
        .await
    }

    async fn start(
        &self,
        launch: PendingLaunch<'_>,
        prompt: &str,
        options: RunAgentTurnOptions,
        deadline: Option<f64>,
        on_context: Option<crate::session_types::ContextPreparationListener>,
        workflow_input: Option<WorkflowInputJson>,
    ) -> ExecutionOperationResult<()> {
        let chat = launch.chat;
        let mut state = DispatchingRun::default();
        let result = async {
            Self::assert_admission(&options)?;
            if self.options.max_sessions > 0.0 && self.options.registry.get_running_session_count() as f64 >= self.options.max_sessions {
                let limit = number_to_string(self.options.max_sessions);
                return Err(DomainError::new(ErrorCode::SESSION_LIMIT, format!("Session limit reached ({limit}). Wait for existing sessions to complete or increase GARCON_MAX_SESSIONS."), 429, true).into());
            }
            self.ensure_adopted(&launch, &options).await?;
            let pin = self.pin_for_launch(&launch).await?;
            Self::assert_admission(&options)?;
            let entry = require_chat_for_launch(&self.options.chats, chat, options.model.as_deref())?;
            let integration = self.options.directory.require(&entry.agent_id, entry.executor_id.as_deref())?;
            let selection = resolve_execution_selection(&self.options.endpoints, chat, &entry, &options)?;
            Self::assert_workflow_selection(&options, &integration, &selection.model)?;
            if workflow_input.is_some() && !integration.literal_execution.as_ref().is_some_and(|literal| literal.runs_commands(&selection.model)) {
                return Err(workflow_input_refused().into());
            }
            validate_endpoint(&self.options.endpoints, &integration, &selection, options.execution_admission.as_deref(), deadline).await?;
            let prepared = self.transcript().prepare_prompt(chat, prompt, &options, deadline).await?;
            Self::assert_admission(&options)?;
            let PreparedAgentPrompt::Dispatch { prompt, outbound_prompt, attachments, excluded_ordinals, view_id, prompt_start_ordinal, submission } = prepared else { return Ok(()); };
            let submission = with_workflow_input(submission, workflow_input)?;
            launch.require_prepared_view(&view_id)?;
            let (lease, run_id) = self.begin(chat, &entry, &options, TurnCommandType::ChatStart, Some(&view_id))?;
            state.id = Some(run_id.clone());
            if integration.literal_execution.is_none() && options.native_fork.is_none() {
                self.freeze_unactivated_fork_before_fresh_start(chat, &entry, &view_id, prompt_start_ordinal)?;
            }
            drop(pin);
            drop(launch);
            Self::assert_admission(&options)?;
            let on_compaction = || {
                Self::assert_admission(&options)?;
                if let Some(on_context) = &on_context { on_context(ContextPreparationPhase::CompactingContext)?; }
                Ok(())
            };
            let outcome = if integration.literal_execution.is_some() || options.native_fork.is_some() { CarryOverOutcome::NoHistory } else {
                let excluded_ordinals: Vec<_> = excluded_ordinals.into_iter().collect();
                self.options.context.create_carried_context(CreateCarriedContextInput {
                    on_compaction_started: on_context.as_ref().map(|_| &on_compaction as _),
                    chat_id: chat, agent_id: &entry.agent_id, executor_id: entry.executor_id.as_deref(),
                    ownership_epoch: Some(&entry.agent_ownership_epoch), model: Some(options.model.as_deref().unwrap_or(&entry.model)),
                    transcript_view_id: &view_id, destination_prompt: &prompt,
                    client_request_id: options.client_request_id.as_deref(), signal: admission_signal(&options),
                }, &excluded_ordinals).await?
            };
            Self::assert_admission(&options)?;
            let carryover = resolve_carry_over_outcome(outcome);
            if let Some(notice) = carryover.notice {
                if let Some(guard) = &options.run_dispatch_fence { guard.check()?; }
                self.options.context.append_carryover_notice(chat, &transcript_view_id(&view_id)?, notice).await?;
                Self::assert_admission(&options)?;
            }
            if let Some(on_context) = &on_context { on_context(ContextPreparationPhase::StartingAgent)?; }
            let call = sending(&options, deadline);
            let context = self.context(chat, &entry, &options, &selection, &run_id, &integration, lease, call.clone(), submission).await?;
            let request = AgentExecutionStartRequest {
                context,
                prompt: outbound_prompt,
                attachments,
                carried_context: carryover.context,
                native_fork: options
                    .native_fork
                    .as_ref()
                    .map(|plan| plan.fork().clone()),
            };
            assert_deferred_fork_binding(&options, &request.context.producer_binding)?;
            Self::assert_dispatch_admission(&options)?;
            self.assert_settings_current(chat)?;
            Self::assert_workflow_selection(&options, &integration, &request.context.model)?;
            self.options.endpoints.resolve_endpoint_reference(&selection)?;
            state.invoked = true;
            self.options.registry.runtime_sessions().mark_launch_dispatched(chat, &run_id);
            let outcome = integration
                .execution
                .start_with_admission(request, Some(call), options.execution_admission.clone())
                .await;
            self.launch_settled(chat, &entry.agent_id, &run_id, outcome).await?;
            assert_execution_admission_open(options.execution_admission.as_deref(), || Box::new(LockAborted))?;
            let exists = if integration.literal_execution.is_some() { self.options.chats.has_chat(chat) } else {
                self.options.chats.update_chat(chat, ChatRegistryPatch {
                    model: Some(selection.model),
                    api_provider_id: Some(selection.api_provider_id.and_then(NonEmptyTrimmedString::new)),
                    model_endpoint_id: Some(selection.endpoint_id.and_then(NonEmptyTrimmedString::new)),
                    model_protocol: Some(selection.protocol),
                    ..Default::default()
                })?.is_some()
            };
            if !exists { return Err(format!("Session not initialized: {chat}. Call /api/chats/start first.").into()); }
            Ok(())
        }.await;
        self.finish_dispatch(chat, state, result)
    }

    async fn resume(
        &self,
        launch: PendingLaunch<'_>,
        prompt: &str,
        options: RunAgentTurnOptions,
        entry: ChatRegistryEntry,
        agent_session_id: String,
    ) -> ExecutionOperationResult<()> {
        let chat = launch.chat;
        if options.native_fork.is_some() {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The deferred native fork already has a published session",
                409,
                false,
            )
            .into());
        }
        let mut state = DispatchingRun::default();
        let result = async {
            let pin = self.pin_for_launch(&launch).await?;
            Self::assert_admission(&options)?;
            let current =
                require_chat_for_launch(&self.options.chats, chat, options.model.as_deref())?;
            if current.agent_ownership_epoch != entry.agent_ownership_epoch
                || current.agent_id != entry.agent_id
                || current.executor_id != entry.executor_id
                || current.agent_session_id.as_deref() != Some(agent_session_id.as_str())
                || current.project_path != entry.project_path
            {
                return Err(DomainError::new(
                    ErrorCode::STALE_CHAT_OWNERSHIP,
                    "The chat target changed before resuming execution.",
                    409,
                    false,
                )
                .into());
            }
            let selection =
                resolve_execution_selection(&self.options.endpoints, chat, &entry, &options)?;
            let integration = self
                .options
                .directory
                .require(&entry.agent_id, entry.executor_id.as_deref())?;
            Self::assert_workflow_selection(&options, &integration, &selection.model)?;
            validate_endpoint(
                &self.options.endpoints,
                &integration,
                &selection,
                options.execution_admission.as_deref(),
                None,
            )
            .await?;
            let PreparedAgentPrompt::Dispatch {
                outbound_prompt,
                attachments,
                view_id,
                submission,
                ..
            } = self
                .transcript()
                .prepare_prompt(chat, prompt, &options, None)
                .await?
            else {
                return Ok(());
            };
            Self::assert_admission(&options)?;
            launch.require_prepared_view(&view_id)?;
            let (lease, run_id) = self.begin(
                chat,
                &entry,
                &options,
                TurnCommandType::AgentRun,
                Some(&view_id),
            )?;
            state.id = Some(run_id.clone());
            drop(pin);
            drop(launch);
            let call = sending(&options, None);
            let context = self
                .context(
                    chat,
                    &entry,
                    &options,
                    &selection,
                    &run_id,
                    &integration,
                    lease,
                    call.clone(),
                    submission,
                )
                .await?;
            let request = AgentExecutionResumeRequest {
                context,
                agent_session_id,
                native_session: entry.native_session,
                prompt: outbound_prompt,
                attachments,
            };
            Self::assert_dispatch_admission(&options)?;
            self.assert_settings_current(chat)?;
            Self::assert_workflow_selection(&options, &integration, &request.context.model)?;
            self.options
                .endpoints
                .resolve_endpoint_reference(&selection)?;
            state.invoked = true;
            self.options
                .registry
                .runtime_sessions()
                .mark_launch_dispatched(chat, &run_id);
            let outcome = integration
                .execution
                .resume_with_admission(request, Some(call), options.execution_admission.clone())
                .await;
            self.launch_settled(chat, &entry.agent_id, &run_id, outcome)
                .await
        }
        .await;
        self.finish_dispatch(chat, state, result)
    }

    fn freeze_unactivated_fork_before_fresh_start(
        &self,
        chat: &str,
        entry: &ChatRegistryEntry,
        view_id: &str,
        prompt_start_ordinal: Option<u64>,
    ) -> ExecutionOperationResult<()> {
        let Some(prompt_start_ordinal) = prompt_start_ordinal else {
            return Ok(());
        };
        if entry
            .lineage
            .as_ref()
            .is_none_or(|lineage| lineage.kind != ChatLineageKind::Fork)
        {
            return Ok(());
        }
        let view_id = transcript_view_id(view_id)?;
        let Some(current) = self.options.store.current_view(chat)? else {
            return Ok(());
        };
        if current.content_start_ordinal >= prompt_start_ordinal
            || self.options.store.current_session(chat)?.is_some()
        {
            return Ok(());
        }
        self.options
            .store
            .advance_content_start(chat, &view_id, prompt_start_ordinal)?;
        Ok(())
    }

    fn transcript(&self) -> LaunchTranscript<'_> {
        LaunchTranscript {
            chats: &self.options.chats,
            directory: &self.options.directory,
            file_mentions: self.options.file_mentions.as_ref(),
            service: &self.options.ledger,
            store: &self.options.store,
        }
    }

    fn assert_settings_current(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.options
            .registry
            .settings_recovery()
            .assert_dispatch_current(chat, &self.options.chats)
    }

    fn assert_admission(options: &RunAgentTurnOptions) -> ExecutionOperationResult<()> {
        if let Some(plan) = &options.native_fork {
            if options.command_type != Some(TurnCommandType::ForkRun) {
                return Err(DomainError::new(
                    ErrorCode::STALE_CHAT_OWNERSHIP,
                    "A deferred native fork cannot be used by another turn",
                    409,
                    false,
                )
                .into());
            }
            plan.check_runtime()?;
        }
        if let Some(guard) = &options.fork_dispatch_fence {
            guard.check()?;
        }
        if let Some(guard) = &options.workflow_control_guard {
            guard.check()?;
        }
        if let Some(guard) = &options.script_control_guard {
            guard.check()?;
        }
        assert_execution_admission_open(options.execution_admission.as_deref(), || {
            Box::new(LockAborted)
        })
    }

    fn assert_workflow_selection(
        options: &RunAgentTurnOptions,
        integration: &AgentIntegration,
        model: &str,
    ) -> ExecutionOperationResult<()> {
        if options.workflow_control_guard.is_some() {
            assert_workflow_conversation(integration, model)?;
        }
        Ok(())
    }

    fn assert_dispatch_admission(options: &RunAgentTurnOptions) -> ExecutionOperationResult<()> {
        Self::assert_admission(options)?;
        if let Some(guard) = &options.run_dispatch_fence {
            guard.check()?;
        }
        Ok(())
    }

    fn capture_launch<'a>(&self, chat: &'a str) -> ExecutionOperationResult<PendingLaunch<'a>> {
        Ok(PendingLaunch {
            chat,
            ledger: LaunchLedger::Unpinned(self.options.ledger.capture_chat_key(chat)?),
        })
    }

    async fn pin_for_launch(
        &self,
        launch: &PendingLaunch<'_>,
    ) -> ExecutionOperationResult<Option<LedgerPin>> {
        match &launch.ledger {
            LaunchLedger::Unpinned(key) => {
                Ok(Some(self.options.ledger.ensure_open_pinned(key).await?))
            }
            LaunchLedger::Prepared(_) => Ok(None),
        }
    }

    async fn ensure_adopted(
        &self,
        launch: &PendingLaunch<'_>,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        let adoption = &self.options.adoption;
        let signal = admission_signal(options).map(garcon_ledger::store::TranscriptReadSignal::new);
        match &launch.ledger {
            LaunchLedger::Unpinned(key) => {
                adoption.ensure(key, signal).await?;
            }
            LaunchLedger::Prepared(ledger) => {
                adoption.repair_pinned_existing(&ledger.key, &ledger.pin, &ledger.view)?;
            }
        }
        Ok(())
    }

    fn begin(
        &self,
        chat: &str,
        entry: &ChatRegistryEntry,
        options: &RunAgentTurnOptions,
        default_command: TurnCommandType,
        view_id: Option<&str>,
    ) -> ExecutionOperationResult<(Rc<ProducerLease>, String)> {
        if let Some(guard) = &options.run_dispatch_fence {
            guard.check()?;
        }
        let ids = TurnOperationIds {
            client_request_id: options.client_request_id.as_deref(),
            client_message_id: options.client_message_id.as_deref(),
            turn_id: options.turn_id.as_deref(),
        };
        let operation = operation_identity(
            Some(&entry.agent_ownership_epoch),
            ids,
            options.command_type.unwrap_or(default_command),
            || (self.options.new_id)(),
        )?;
        let sessions = self.options.registry.runtime_sessions();
        let mut metadata = operation_metadata(&operation);
        let events = self.options.registry.events();
        let lease = if let Some(view_id) = view_id {
            let lease = sessions.producer(chat)?;
            metadata.execution_snapshot = Some(TurnExecutionSnapshot {
                agent_id: entry.agent_id.clone(),
                executor_id: effective_executor_id(entry.executor_id.as_deref()),
                project_path: entry.project_path.clone(),
                transcript_view_id: view_id.into(),
                producer_lease: lease.clone(),
            });
            events.track_turn(chat, &metadata)?;
            lease
        } else {
            events.track_turn(chat, &metadata)?;
            sessions.producer(chat)?
        };
        let admission = options.execution_admission.clone();
        let run_id =
            sessions.begin_run(chat, &operation.turn_id, self.bindings.clone(), move || {
                admission
                    .map(|admission| Box::pin(async move { admission.mark_started().await }) as _)
            })?;
        if options.managed_script_origin {
            self.options.ledger.mark_managed_run(chat, &run_id)?;
        }
        Ok((lease, run_id))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "start and resume supply the same captured launch inputs without a second context type"
    )]
    async fn context(
        &self,
        chat: &str,
        entry: &ChatRegistryEntry,
        options: &RunAgentTurnOptions,
        selection: &ResolvedModelSelection,
        run: &str,
        integration: &AgentIntegration,
        lease: Rc<ProducerLease>,
        call: ExecutorCallOptions,
        submission: Option<Box<AgentExecutionSubmission>>,
    ) -> ExecutionOperationResult<AgentExecutionContext> {
        let configuration = execution_configuration(
            &self.options.directory,
            &self.options.endpoints,
            entry,
            selection,
            options,
        )?;
        let producer_binding = self.bind(integration, chat, lease, call).await?;
        if !integration
            .literal_execution
            .as_ref()
            .is_some_and(|literal| literal.runs_commands(&selection.model))
        {
            let point = if integration.forking.is_some() {
                let key = self.options.store.capture_chat_key(chat)?;
                self.options
                    .store
                    .existing_current_view(chat)?
                    .map(|view| NativePointBinding {
                        route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
                            agent_id: entry.agent_id.clone(),
                            selection: garcon_contract::start_selection::ResolvedModelSelection {
                                model: selection.model.clone(),
                                api_provider_id: selection.api_provider_id.clone(),
                                model_endpoint_id: selection.endpoint_id.clone(),
                                model_protocol: selection.protocol,
                            },
                        }),
                        ledger_key: key,
                        view_id: view.view_id.to_string(),
                    })
            } else {
                None
            };
            self.options
                .registry
                .runtime_sessions()
                .bind_script_producer(
                    chat,
                    run,
                    &producer_binding.scope,
                    &entry.agent_ownership_epoch,
                    options,
                    point,
                )?;
        }
        Ok(AgentExecutionContext {
            chat_id: chat.into(),
            project_path: entry.project_path.clone(),
            model: selection.model.clone(),
            permission_mode: configuration.permission_mode,
            thinking_mode: configuration.thinking_mode,
            settings: configuration.settings,
            endpoint: configuration.endpoint,
            run_id: run.into(),
            producer_binding,
            submission: submission.map(|submission| *submission),
        })
    }

    async fn bind(
        &self,
        integration: &AgentIntegration,
        chat_id: &str,
        lease: Rc<ProducerLease>,
        call: ExecutorCallOptions,
    ) -> ExecutionOperationResult<AgentProducerBinding> {
        let producers = integration.producers.clone();
        self.bindings
            .bind(
                ProducerBindingTarget {
                    agent_id: integration.descriptor.id.clone(),
                    producers: producers.clone(),
                    read_scope: Rc::new(move || producers.scope()),
                },
                chat_id,
                lease,
                ProducerBindingOptions {
                    call,
                    abort_reason: None,
                },
            )
            .await
    }

    async fn launch_settled(
        &self,
        chat: &str,
        agent: &str,
        run: &str,
        result: ExecutionOperationResult<AgentExecutionHandle>,
    ) -> ExecutionOperationResult<()> {
        microtask_hop().await;
        match result {
            Ok(handle) => {
                self.options
                    .registry
                    .runtime_sessions()
                    .retain_or_abort_handle(chat, agent, run, handle);
                microtask_hop().await;
            }
            Err(error)
                if is_lost_launch_reply(error.as_ref())
                    && self.options.ledger.is_run_active(chat, Some(run)) =>
            {
                self.options.logger.warn(&format!("Execution launch reply was lost; the resumed executor settles it ({chat}, {run}): {error}"));
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn finish_dispatch(
        &self,
        chat: &str,
        state: DispatchingRun,
        result: ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<()> {
        let Err(error) = result else {
            return Ok(());
        };
        let error = if state.invoked {
            error
        } else {
            execution_setup_failure(error)
        };
        if let Some(run) = state.id {
            self.options
                .registry
                .runtime_sessions()
                .fail_definite_dispatch(chat, &run, error.as_ref())?;
        }
        Err(error)
    }
    async fn run_pending_turn(
        &self,
        launch: PendingLaunch<'_>,
        prompt: &str,
        mut options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        let chat = launch.chat;
        let prepare = async {
            Self::assert_admission(&options)?;
            self.ensure_adopted(&launch, &options).await?;
            if let Some(guard) = &options.fork_dispatch_fence {
                guard.check()?;
            }
            require_chat_for_launch(&self.options.chats, chat, options.model.as_deref())
        };
        let entry = prepare.await.map_err(execution_setup_failure)?;
        if let Some(agent_session_id) = entry
            .agent_session_id
            .as_ref()
            .filter(|value| !value.is_empty())
            .cloned()
        {
            self.resume(launch, prompt, options, entry, agent_session_id)
                .await
        } else {
            options
                .command_type
                .get_or_insert(TurnCommandType::AgentRun);
            self.start(launch, prompt, options, None, None, None).await
        }
    }
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for RegisteredTurnRunner {
    async fn run_agent_turn(
        &self,
        chat: &str,
        prompt: &str,
        options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        let launch = self.capture_launch(chat).map_err(execution_setup_failure)?;
        self.run_pending_turn(launch, prompt, options).await
    }

    async fn run_prepared_agent_turn(
        &self,
        prompt: &str,
        options: RunAgentTurnOptions,
        ledger: PreparedTurnLedger,
    ) -> ExecutionOperationResult<()> {
        let chat = ledger.key.chat_id.clone();
        let launch = PendingLaunch {
            chat: &chat,
            ledger: LaunchLedger::Prepared(ledger),
        };
        self.run_pending_turn(launch, prompt, options).await
    }

    async fn capture_steer_target(
        &self,
        chat: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
        let Some(entry) = self.options.chats.get_chat(chat) else {
            return Ok(None);
        };
        let integration = self
            .options
            .directory
            .require(&entry.agent_id, entry.executor_id.as_deref())?;
        let steering = integration
            .steering
            .as_ref()
            .ok_or_else(steering_unsupported_error)?;
        let (Some(agent_session_id), Some(expected_run_id)) = (
            entry.agent_session_id,
            self.options.ledger.active_run_id(chat),
        ) else {
            return Ok(None);
        };
        let lease = self.options.registry.runtime_sessions().producer(chat)?;
        let producer_binding = self
            .bind(
                &integration,
                chat,
                lease,
                ExecutorCallOptions {
                    dispatch_deadline: deadline,
                    ..Default::default()
                },
            )
            .await?;
        steering
            .capture_target(
                AgentSteerTargetRequest {
                    chat_id: chat.into(),
                    agent_session_id,
                    native_session: entry.native_session,
                    producer_binding,
                    expected_run_id,
                },
                Some(read_before(deadline, None)),
            )
            .await
    }

    async fn steer_input(
        &self,
        chat: &str,
        input: &str,
        options: &AgentSteerOptions,
        target: Option<&AgentSteerTarget>,
        prepare_delivery: PrepareSteerDelivery<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<AgentSteerResult> {
        self.assert_settings_current(chat).map_err(|error| {
            SteerDeliveryError::new(error, SteerDeliveryFailureOutcome::NotSent)
        })?;
        self.options
            .registry
            .runtime_router()
            .steer_input(chat, input, options, target, prepare_delivery, deadline)
            .await
    }

    async fn abort_session(&self, chat: &str) -> ExecutionOperationResult<bool> {
        self.options.registry.runtime_sessions().abort_session(chat)
    }

    fn is_chat_running(&self, chat: &str) -> bool {
        self.options.registry.is_chat_running(chat)
    }
}

struct BindingEvents {
    registry: Weak<AgentRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    logger: Rc<dyn Logger>,
}

impl BindingEvents {
    fn owner(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> Option<Rc<AgentRegistry>> {
        self.registry
            .upgrade()
            .filter(|owner| owner.runtime_sessions().is_current_producer(chat, lease))
    }
}

impl ProducerBindingEvents for BindingEvents {
    fn on_error(&self, error: &(dyn Error + 'static)) {
        self.logger
            .warn(&format!("Producer binding failed: {error}"));
    }

    fn on_publication_failed(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: &AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        if let (Some(owner), Some(run)) = (self.owner(chat, lease), self.ledger.active_run_id(chat))
        {
            owner.runtime_sessions().abort_publication(chat, &run);
            self.ledger.fail_run(chat, &run, Some(error.clone()))?;
        }
        Ok(())
    }

    fn on_publication_gap(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutionOperationResult<bool> {
        in_ledger_callback(|| {
            if let Some(owner) = self.owner(chat, lease)
                && !lease.closed()
                && let Some(view) = self.store.current_view(chat)?
            {
                if let Some(run) = self.ledger.active_run_id(chat) {
                    owner.runtime_sessions().fence_script_producer(chat, &run);
                }
                self.ledger.append_notice(
                    chat,
                    &view.view_id,
                    TranscriptNoticeInput {
                        title: Some("Output not delivered"),
                        content: EXECUTOR_OUTPUT_GAP_NOTICE,
                        detail: Some(&TranscriptNoticeDetail::PublicationGap),
                        at: None,
                    },
                )?;
                return Ok(true);
            }
            Ok(false)
        })
    }

    fn on_binding_lost(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        _error: &AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        if let Some(owner) = self.owner(chat, lease) {
            owner.runtime_sessions().producer_session_lost(chat)?;
        }
        Ok(())
    }

    fn on_launch_settled(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        agent: &str,
        event: LaunchSettledEvent,
    ) -> ExecutionOperationResult<()> {
        if let Some(owner) = self.owner(chat, lease) {
            owner
                .runtime_sessions()
                .settle_lost_launch(chat, agent, event)?;
        }
        Ok(())
    }

    fn on_steerable(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        run: &str,
    ) -> ExecutionOperationResult<()> {
        if let Some(owner) = self.owner(chat, lease)
            && self.ledger.is_run_active(chat, Some(run))
        {
            let chat = chat.to_owned();
            spawn_started_contained(
                "execution.producer.steerable",
                self.logger.clone(),
                async move { owner.events().publish_run_steerable(&chat).await },
            );
        }
        Ok(())
    }
}

fn admission_signal(options: &RunAgentTurnOptions) -> Option<&tokio_util::sync::CancellationToken> {
    options
        .execution_admission
        .as_ref()
        .map(|admission| admission.signal())
}

fn sending(options: &RunAgentTurnOptions, dispatch_deadline: Option<f64>) -> ExecutorCallOptions {
    ExecutorCallOptions {
        signal: admission_signal(options).cloned(),
        dispatch_deadline,
        timeout_ms: None,
    }
}

fn with_workflow_input(
    submission: Option<Box<AgentExecutionSubmission>>,
    workflow_input: Option<WorkflowInputJson>,
) -> ExecutionOperationResult<Option<Box<AgentExecutionSubmission>>> {
    let Some(workflow_input) = workflow_input else {
        return Ok(submission);
    };
    let mut submission = submission.ok_or_else(workflow_input_refused)?;
    submission.workflow_input_json = Some(workflow_input);
    Ok(Some(submission))
}

fn workflow_input_refused() -> DomainError {
    DomainError::new_validation(
        "Workflow input data is accepted only by a submitted command in a command mode.",
    )
}
