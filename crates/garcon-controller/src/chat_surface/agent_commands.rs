use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use garcon_base::subscription::Subscription;
use garcon_chats::{
    agent_command_composition::{
        AgentCommandComposition, AgentCommandCompositionOptions, AgentCommandLedgerNotices,
    },
    agent_ownership_journal::AgentOwnershipJournal,
    chat_id_allocator::ChatIdAllocator,
    store::RegistryEvent,
};
use garcon_contract::chat_id::ChatId;
use garcon_execution::{
    agent_command_ports::AgentCommandQueue,
    agent_handoff_service::AgentHandoffService,
    agent_start_selection_service::AgentStartSelectionService,
    delegated_stop_commands::{DelegatedStopCommands, DelegatedStopLifecycle},
    session_commands::SessionCommands,
    start_commands::DelegatedStartCommands,
    types::ExecutionOperationResult,
};
use garcon_js::Clock;
use garcon_ledger::{
    service::{
        GarconCommandSink, TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
    },
    store::TranscriptLedgerStore,
};
use garcon_stores::{
    api_providers::service::ApiProviderService, settings::SettingsStore,
    tickets::setup::TicketRuntime,
};

use crate::{
    execution::ExecutionHandles, scheduled_prompts::ScheduledPrompts,
    ticket_commands::TicketCommandController,
};

#[derive(Default)]
pub(super) struct AgentCommandRuntime {
    commands: AgentCommandComposition,
    stopped: Cell<bool>,
    #[cfg(test)]
    pub(super) requests: Cell<usize>,
    #[cfg(test)]
    pub(super) capture_requests: Cell<bool>,
    #[cfg(test)]
    pub(super) terminal_waits: Rc<Cell<usize>>,
}

pub(super) struct AgentCommandRuntimeOptions<'a> {
    pub execution: &'a ExecutionHandles,
    pub settings: &'a Rc<SettingsStore>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub store: Rc<TranscriptLedgerStore>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub clock: Rc<dyn Clock>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub scheduled: &'a Rc<ScheduledPrompts>,
    pub tickets: Rc<TicketRuntime>,
    pub providers: Rc<ApiProviderService>,
}

impl AgentCommandRuntime {
    pub(super) fn sink(self: &Rc<Self>) -> Rc<GarconCommandSink> {
        // The controllers hold the ledger through their notice ports.
        let runtime = Rc::downgrade(self);
        Rc::new(move |command| {
            if let Some(runtime) = runtime.upgrade()
                && !runtime.stopped.get()
            {
                #[cfg(test)]
                if matches!(
                    command,
                    garcon_ledger::garcon_command_publication::GarconCommandDispatch::Request { .. }
                ) {
                    runtime.requests.set(runtime.requests.get() + 1);
                    if runtime.capture_requests.get() {
                        return Ok(());
                    }
                }
                runtime.commands.dispatch(command)?;
            }
            Ok(())
        })
    }

    pub(super) fn initialize(
        self: &Rc<Self>,
        options: AgentCommandRuntimeOptions<'_>,
    ) -> ExecutionOperationResult<[Subscription; 3]> {
        let execution = options.execution;
        let support = &execution.session_commands.support;
        let chats = &support.chats;
        let queue = Rc::new(AgentCommandQueue(execution.runtime.coordinator.clone()));
        let notices = Rc::new(AgentCommandLedgerNotices {
            store: options.store.clone(),
            service: options.ledger.clone(),
        });
        self.commands.initialize(AgentCommandCompositionOptions {
            registry: chats.clone(),
            adoption: execution.runtime.adoption.clone(),
            control: queue.clone(),
            message_execution: queue.clone(),
            discovery_execution: queue,
            notices,
            chat_mutation_lock: support.chat_mutation_lock.clone(),
            clock: options.clock,
            settings: Rc::new({
                let settings = options.settings.clone();
                move || settings.feature_settings().agent_commands
            }),
            execution_defaults: Rc::new({
                let settings = options.settings.clone();
                move || settings.snapshot().execution_defaults.clone()
            }),
            selection: Rc::new(AgentStartSelectionService {
                agents: execution.runtime.catalog.clone(),
                api_providers: options.providers,
            }),
            start_commands: Rc::new(DelegatedStartCommands::new(
                execution.start_commands.clone(),
                self.commands.tasks(),
            )),
            resume_commands: execution.session_commands.clone(),
            stop_commands: Rc::new(DelegatedStopCommands::new(
                chats.clone(),
                options.store,
                execution.runtime.coordinator.clone(),
                Rc::new(StopLifecycle {
                    sessions: execution.session_commands.clone(),
                    handoffs: execution.handoffs.clone(),
                    ownership: options.ownership,
                    settings: options.settings.clone(),
                }),
            )),
            turns: {
                #[cfg(test)]
                {
                    Rc::new(TrackingTerminals {
                        ledger: execution.runtime.command_ledger.clone(),
                        registered: self.terminal_waits.clone(),
                    })
                }
                #[cfg(not(test))]
                {
                    execution.runtime.command_ledger.clone()
                }
            },
            chat_ids: options.chat_ids,
            scheduler: options.scheduled.agent_scheduler(),
            tickets: Box::new({
                let chats = chats.clone();
                let ledger = options.ledger.clone();
                let executors = execution.runtime.manager.clone();
                move |context| {
                    Rc::new(TicketCommandController::new(
                        context,
                        chats,
                        ledger,
                        options.tickets,
                        executors,
                    ))
                }
            }),
        })?;
        let runtime = Rc::downgrade(self);
        let removed = chats.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatRemoved(chat, _) = event
                && let Some(runtime) = runtime.upgrade()
            {
                runtime.commands.discard_source(chat);
            }
            Ok(())
        }));
        let runtime = Rc::downgrade(self);
        let replaced = options.ledger.subscribe(Rc::new(move |event| {
            if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref()
                && let Some(runtime) = runtime.upgrade()
            {
                runtime.commands.discard_source(chat_id);
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        let runtime = Rc::downgrade(self);
        let input = options
            .ledger
            .subscribe_input_committed(Rc::new(move |chat_id, view_id| {
                if let Some(runtime) = runtime.upgrade() {
                    runtime.commands.note_user_input(chat_id, view_id);
                }
            }));
        Ok([removed, replaced, input])
    }

    pub(super) fn shutdown(&self) {
        if !self.stopped.replace(true) {
            self.commands.shutdown();
        }
    }

    pub(super) async fn drain(&self) {
        self.commands.drain().await;
    }
}

#[cfg(test)]
struct TrackingTerminals {
    ledger: Rc<garcon_execution::command_ledger::CommandLedger>,
    registered: Rc<Cell<usize>>,
}

#[cfg(test)]
impl garcon_chats::agent_child_turn_replies::ChildTurnTerminals for TrackingTerminals {
    fn wait_for_turn_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: tokio_util::sync::CancellationToken,
    ) -> futures::future::LocalBoxFuture<
        'static,
        garcon_ledger::sqlite_operations::LedgerResult<
            Option<garcon_chats::agent_child_turn_replies::ChildTurnReceipt>,
        >,
    > {
        use garcon_chats::agent_child_turn_replies::ChildTurnTerminals;

        self.registered.set(self.registered.get() + 1);
        ChildTurnTerminals::wait_for_turn_terminal(&*self.ledger, chat_id, turn_id, signal)
    }
}

impl Drop for AgentCommandRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct StopLifecycle {
    sessions: Rc<SessionCommands>,
    handoffs: Rc<AgentHandoffService>,
    ownership: Rc<AgentOwnershipJournal>,
    settings: Rc<SettingsStore>,
}

#[async_trait(?Send)]
impl DelegatedStopLifecycle for StopLifecycle {
    fn cancel_handoff_preparation(&self, chat_id: &str) {
        self.handoffs.cancel_preparation(chat_id);
    }

    async fn delete_chat_locked(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        let chat_id = ChatId::parse_str(chat_id)?;
        self.sessions
            .delete_chat_locked(chat_id, &self.ownership, &self.settings)
            .await?;
        Ok(())
    }
}
