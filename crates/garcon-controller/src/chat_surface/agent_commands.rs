use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};

use garcon_base::subscription::Subscription;
use garcon_chats::{
    agent_command_composition::{AgentCommandComposition, AgentCommandLedgerNotices},
    agent_ownership_journal::AgentOwnershipJournal,
    chat_id_allocator::ChatIdAllocator,
    inter_agent_message_controller::InterAgentMessageControllerOptions,
    store::RegistryEvent,
};
use garcon_contract::script_permissions::ScriptTurnProfile;
use garcon_execution::{agent_command_ports::AgentCommandQueue, types::ExecutionOperationResult};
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
}

pub(super) struct AgentCommandRuntimeOptions<'a> {
    pub execution: &'a ExecutionHandles,
    pub settings: &'a Rc<SettingsStore>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub store: Rc<TranscriptLedgerStore>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub scheduled: &'a Rc<ScheduledPrompts>,
    pub tickets: Rc<TicketRuntime>,
    pub providers: Rc<ApiProviderService>,
    pub preambles: Rc<garcon_stores::preambles::store::PreambleStore>,
    pub script_approvals: Rc<crate::script_permissions::broker::ScriptApprovalBroker>,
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

    pub(super) fn new() -> Self {
        Self {
            commands: AgentCommandComposition::default(),
            scripts: OnceCell::new(),
            stopped: Cell::new(false),
        }
    }

    pub(super) fn sink(self: &Rc<Self>) -> Rc<GarconCommandSink> {
        let runtime = Rc::downgrade(self);
        Rc::new(move |command| {
            if let Some(runtime) = runtime.upgrade()
                && !runtime.stopped.get()
                && runtime
                    .scripts
                    .get()
                    .is_some_and(|script| script.uses_chat_id_category(&command))
            {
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
        let ledger = options.ledger.clone();
        let settings = options.settings.clone();
        let notices = Rc::new(AgentCommandLedgerNotices {
            store: options.store.clone(),
            service: ledger.clone(),
        });
        self.scripts
            .set(ChatScripts::bind(options, &self.commands))
            .map_err(|_| "Script commands are already initialized")?;
        let queue = Rc::new(AgentCommandQueue(execution.runtime.coordinator.clone()));
        self.commands.initialize(
            InterAgentMessageControllerOptions {
                adoption: execution.runtime.adoption.clone(),
                execution: queue.clone(),
                notices,
                chat_mutation_lock: support.chat_mutation_lock.clone(),
            },
            queue,
            Rc::new(move || {
                let features = settings.feature_settings().agent_commands;
                features.enabled && features.chat_id_discovery
            }),
        )?;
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
        let replaced = ledger.subscribe(Rc::new(move |event| {
            if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref()
                && let Some(runtime) = runtime.upgrade()
            {
                runtime.commands.discard_source(chat_id);
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        let runtime = Rc::downgrade(self);
        let input = ledger.subscribe_input_committed(Rc::new(move |chat_id, view_id| {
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
