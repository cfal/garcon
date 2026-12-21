#[cfg(test)]
use std::path::{Path, PathBuf};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};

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
use garcon_contract::{chat_id::ChatId, script_permissions::ScriptTurnProfile};
use garcon_execution::{
    agent_command_ports::AgentCommandQueue,
    agent_handoff_service::AgentHandoffService,
    agent_start_selection_service::AgentStartSelectionService,
    delegated_stop_commands::{DelegatedStopCommands, DelegatedStopLifecycle},
    session_commands::SessionCommands,
    start_commands::DelegatedStartCommands,
    ticket_commands::TicketCommandController,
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

use crate::{execution::ExecutionHandles, scheduled_prompts::ScheduledPrompts};

mod scripts;
use scripts::ChatScripts;

pub(super) struct AgentCommandRuntime {
    commands: AgentCommandComposition,
    scripts: OnceCell<ChatScripts>,
    stopped: Cell<bool>,
    #[cfg(test)]
    workspace: PathBuf,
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
    pub preambles: Rc<garcon_stores::preambles::store::PreambleStore>,
    pub script_approvals: Rc<crate::script_permissions::broker::ScriptApprovalBroker>,
    pub script_activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    pub services: super::ScriptChatServices,
    pub forks: Rc<garcon_execution::fork_commands::ForkCommands>,
    pub script_search: Rc<dyn garcon_chats::workspace_reads::ChatSearchDep>,
}

impl AgentCommandRuntime {
    pub(super) fn script_guidance(
        &self,
        chat_id: &str,
        profile: ScriptTurnProfile,
    ) -> Option<String> {
        if self.stopped.get() {
            return None;
        }
        self.scripts.get()?.preamble(chat_id, profile)
    }

    pub(super) fn inter_agent_messages(
        &self,
    ) -> &garcon_chats::agent_command_composition::InterAgentMessageComposition {
        &self.commands.inter_agent_messages
    }
    pub(super) fn new(#[cfg(test)] workspace: &Path) -> Self {
        Self {
            commands: AgentCommandComposition::default(),
            scripts: OnceCell::new(),
            stopped: Cell::new(false),
            #[cfg(test)]
            workspace: workspace.to_owned(),
        }
    }

    pub(super) fn sink(self: &Rc<Self>) -> Rc<GarconCommandSink> {
        let runtime = Rc::downgrade(self);
        Rc::new(move |command| {
            if let Some(runtime) = runtime.upgrade()
                && !runtime.stopped.get()
            {
                #[cfg(test)]
                if instrumentation::withholds_request(&command, &runtime.workspace) {
                    return Ok(());
                }
                if runtime
                    .scripts
                    .get()
                    .is_none_or(|script| !script.legacy_compatibility(&command))
                {
                    runtime.commands.observe_legacy_usage(&command);
                    return Ok(());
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
        let starts = Rc::new(DelegatedStartCommands::new(
            execution.start_commands.clone(),
            self.commands.tasks(),
        ));
        let selection = Rc::new(AgentStartSelectionService {
            agents: execution.runtime.catalog.clone(),
            api_providers: options.providers.clone(),
        });
        self.scripts
            .set(ChatScripts::bind(
                execution,
                options.ownership.clone(),
                options.store.clone(),
                options.ledger.clone(),
                options.settings.clone(),
                options.preambles,
                options.script_approvals,
                options.script_activities,
                self.commands.inter_agent_messages.clone(),
                starts.clone(),
                selection.clone(),
                options.chat_ids.clone(),
                options.scheduled.clone(),
                options.tickets.clone(),
                options.script_search,
                options.services,
                options.forks,
            ))
            .map_err(|_| "Script commands are already initialized")?;
        let queue = Rc::new(AgentCommandQueue(execution.runtime.coordinator.clone()));
        let notices = Rc::new(AgentCommandLedgerNotices {
            store: options.store.clone(),
            service: options.ledger.clone(),
        });
        let turns = execution.runtime.command_ledger.clone();
        #[cfg(test)]
        let turns = Rc::new(instrumentation::ScopedTerminals {
            ledger: turns,
            workspace: self.workspace.clone(),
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
                move || {
                    let mut features = settings.feature_settings().agent_commands;
                    features.enabled &= settings
                        .script_policy()
                        .is_some_and(|policy| policy.uses_legacy_categories());
                    features
                }
            }),
            execution_defaults: Rc::new({
                let settings = options.settings.clone();
                move || settings.snapshot().execution_defaults.clone()
            }),
            selection,
            start_commands: starts,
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
            turns,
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
            if let RegistryEvent::ChatRemoved(chat, _)
            | RegistryEvent::ChatScriptPermissionsUpdated(chat)
            | RegistryEvent::ChatScriptAuthorityUpdated(chat) = event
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
            if let Some(scripts) = self.scripts.get() {
                scripts.shutdown();
            }
        }
    }

    pub(super) async fn drain(&self) {
        self.commands.drain().await;
        if let Some(scripts) = self.scripts.get() {
            scripts.drain().await;
        }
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

#[cfg(test)]
mod instrumentation {
    use super::{Path, PathBuf, Rc};
    use futures::future::LocalBoxFuture;
    use garcon_base::panic_containment::test_fault::{self, Reached};
    use garcon_chats::agent_child_turn_replies::{ChildTurnReceipt, ChildTurnTerminals};
    use garcon_execution::command_ledger::CommandLedger;
    use garcon_interface::resources::ExecutorResult;
    use garcon_ledger::garcon_command_publication::GarconCommandDispatch;
    use tokio_util::sync::CancellationToken;

    use crate::fault_points::{AGENT_COMMAND_REQUEST, AGENT_COMMAND_TURN_TERMINAL_WAIT};

    pub(super) fn withholds_request(command: &GarconCommandDispatch, workspace: &Path) -> bool {
        matches!(command, GarconCommandDispatch::Request { .. })
            && test_fault::reach_blocking(AGENT_COMMAND_REQUEST, workspace) == Reached::Fail
    }

    pub(super) struct ScopedTerminals {
        pub(super) ledger: Rc<CommandLedger>,
        pub(super) workspace: PathBuf,
    }

    impl ChildTurnTerminals for ScopedTerminals {
        fn wait_for_turn_terminal(
            &self,
            chat_id: &str,
            turn_id: &str,
            signal: CancellationToken,
        ) -> LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
            test_fault::reach_blocking(AGENT_COMMAND_TURN_TERMINAL_WAIT, &self.workspace);
            ChildTurnTerminals::wait_for_turn_terminal(&*self.ledger, chat_id, turn_id, signal)
        }
    }
}
