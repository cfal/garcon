use std::{cell::OnceCell, rc::Rc};

pub use crate::inter_agent_message_composition::InterAgentMessageComposition;
use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
};
use garcon_contract::{
    garcon_commands::GarconEdgeCommand,
    garcon_ticket_command::GarconTicketCommand,
    settings::{AgentCommandsFeatureSettings, RemoteExecutionDefaults},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::{
    contracts::TranscriptViewId,
    garcon_command_publication::GarconCommandDispatch,
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    store::{LedgerKey, LedgerKeyError, LedgerPin, TranscriptLedgerStore, WritablePinError},
};
use tokio_util::task::TaskTracker;

use crate::{
    agent_child_turn_replies::ChildTurnTerminals,
    agent_command_rejections::AgentCommandRejections,
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplyContext, AgentCommandSource, GarconCommandRejectionSource,
        ServerControlInput,
    },
    agent_resume_controller::{AgentResumeCommands, AgentResumeController},
    agent_schedule_controller::{AgentCommandScheduler, AgentScheduleController},
    agent_start_controller::{
        AgentStartCommands, AgentStartController, AgentStartControllerOptions, AgentStartSelection,
    },
    agent_stop_controller::{AgentStopCommands, AgentStopController},
    chat_id_allocator::ChatIdAllocator,
    chat_id_discovery_controller::{
        ChatIdDiscoveryController, ChatIdDiscoveryControllerOptions, ChatIdDiscoveryExecution,
        ChatIdDiscoveryRequest,
    },
    inter_agent_message_controller::{
        InterAgentMessageAdoption, InterAgentMessageControllerOptions, InterAgentMessageExecution,
        InterAgentMessageRequest,
    },
    store::ChatRegistry,
};

pub trait AgentTicketCommands {
    fn request(
        &self,
        source: AgentCommandSource,
        command: GarconTicketCommand,
    ) -> ExecutorResult<()>;
    fn discard_source(&self, chat_id: &str);
    fn shutdown(&self);
}

pub(crate) type BuildAgentTicketCommands =
    Box<dyn FnOnce(AgentCommandContext) -> Rc<dyn AgentTicketCommands>>;

pub struct AgentCommandCompositionOptions {
    pub registry: Rc<ChatRegistry>,
    pub adoption: Rc<dyn InterAgentMessageAdoption>,
    pub control: Rc<dyn AgentCommandControl>,
    pub message_execution: Rc<dyn InterAgentMessageExecution>,
    pub discovery_execution: Rc<dyn ChatIdDiscoveryExecution>,
    pub notices: Rc<dyn AgentCommandNotices>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub clock: Rc<dyn Clock>,
    pub settings: Rc<dyn Fn() -> AgentCommandsFeatureSettings>,
    pub execution_defaults: Rc<dyn Fn() -> RemoteExecutionDefaults>,
    pub selection: Rc<dyn AgentStartSelection>,
    pub start_commands: Rc<dyn AgentStartCommands>,
    pub resume_commands: Rc<dyn AgentResumeCommands>,
    pub stop_commands: Rc<dyn AgentStopCommands>,
    pub turns: Rc<dyn ChildTurnTerminals>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub scheduler: Rc<dyn AgentCommandScheduler>,
    pub tickets: BuildAgentTicketCommands,
}

pub struct AgentCommandLedgerNotices {
    pub store: Rc<TranscriptLedgerStore>,
    pub service: Rc<TranscriptLedgerService>,
}

impl AgentCommandNotices for AgentCommandLedgerNotices {
    fn capture_chat_key(&self, chat_id: &str) -> Result<Option<LedgerKey>, LedgerKeyError> {
        self.store.capture_chat_key(chat_id).map(Some)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a LedgerKey,
    ) -> futures::future::LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(self.store.probe_existing_writable_pinned(key))
    }

    fn existing_current_view(&self, chat_id: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        Ok(self
            .store
            .existing_current_view(chat_id)?
            .map(|view| view.view_id))
    }

    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        self.service.append_notice(
            chat_id,
            view_id,
            TranscriptNoticeInput {
                title: Some(&notice.title),
                content: &notice.content,
                detail: Some(&notice.detail),
                at: notice.at.as_deref(),
            },
        )?;
        Ok(())
    }
}

struct Controllers {
    notices: Rc<dyn AgentCommandNotices>,
    chat_id_discovery: Rc<ChatIdDiscoveryController>,
    starts: AgentStartController,
    resumes: AgentResumeController,
    stops: AgentStopController,
    schedules: AgentScheduleController,
    tickets: Rc<dyn AgentTicketCommands>,
    rejections: AgentCommandRejections,
}

#[derive(Default)]
pub struct AgentCommandComposition {
    legacy_usage: crate::agent_command_usage::LegacyCommandUsage,
    pub inter_agent_messages: Rc<InterAgentMessageComposition>,
    controllers: OnceCell<Controllers>,
    tasks: TaskTracker,
}

impl AgentCommandComposition {
    pub fn initialize(&self, options: AgentCommandCompositionOptions) -> ExecutorResult<()> {
        if self.controllers.get().is_some() {
            return Err("Agent command controllers are already initialized".into());
        }
        let enabled = |setting: fn(AgentCommandsFeatureSettings) -> bool| -> Rc<dyn Fn() -> bool> {
            let settings = options.settings.clone();
            Rc::new(move || {
                let current = settings();
                current.enabled && setting(current)
            })
        };
        let exists: Rc<dyn Fn(&str) -> bool> = Rc::new({
            let registry = options.registry.clone();
            move |chat_id| registry.has_chat(chat_id)
        });
        let replies = AgentCommandReplyContext {
            chat_exists: exists.clone(),
            notices: options.notices.clone(),
            execution: options.control,
            chat_mutation_lock: options.chat_mutation_lock.clone(),
            clock: options.clock,
            tasks: self.tasks.clone(),
        };
        let context = |setting| AgentCommandContext {
            replies: replies.clone(),
            is_enabled: enabled(setting),
        };
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let controllers = Controllers {
            notices: options.notices.clone(),
            starts: AgentStartController::new(AgentStartControllerOptions {
                context: context(|settings| settings.start_agent),
                registry: options.registry.clone(),
                selection: options.selection,
                execution_defaults: options.execution_defaults,
                commands: options.start_commands,
                chat_ids: options.chat_ids,
                turns: options.turns.clone(),
                new_id: new_id.clone(),
            }),
            resumes: AgentResumeController::new(
                context(|settings| settings.resume_agent),
                options.registry.clone(),
                options.resume_commands,
                options.turns,
                new_id,
            ),
            stops: AgentStopController::new(
                context(|settings| settings.resume_agent),
                options.registry,
                options.stop_commands,
            ),
            schedules: AgentScheduleController::new(
                context(|settings| settings.schedule),
                options.scheduler,
            ),
            tickets: (options.tickets)(context(|settings| settings.tickets)),
            rejections: AgentCommandRejections::new(replies.clone(), options.settings.clone()),
            chat_id_discovery: ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
                execution: options.discovery_execution,
                notices: options.notices.clone(),
                is_enabled: enabled(|settings| settings.chat_id_discovery),
                tasks: self.tasks.clone(),
                on_error: Some(Rc::new(|error, chat_id| {
                    create_logger("agent-commands").warn(&format!(
                        "Chat ID auto-discovery delivery failed: chatId={chat_id} reason={error}"
                    ))
                })),
            }),
        };
        self.inter_agent_messages
            .initialize(InterAgentMessageControllerOptions {
                chat_exists: exists,
                adoption: options.adoption,
                execution: options.message_execution,
                notices: options.notices,
                chat_mutation_lock: options.chat_mutation_lock,
                is_enabled: enabled(|settings| settings.send_message),
                tasks: self.tasks.clone(),
                on_disposition: None,
                on_error: None,
            })?;
        self.controllers
            .set(controllers)
            .map_err(|_| "Agent command controllers are already initialized".into())
    }

    pub fn observe_legacy_usage(&self, input: &GarconCommandDispatch<'_>) {
        self.legacy_usage.observe(input);
    }

    pub fn dispatch(&self, input: GarconCommandDispatch<'_>) -> ExecutorResult<()> {
        self.observe_legacy_usage(&input);
        let ready = |message| self.controllers.get().ok_or(message);
        match input {
            GarconCommandDispatch::Request { source, command } => {
                let source = source.into();
                match command {
                    GarconEdgeCommand::StartAgent(command) => {
                        ready("Agent start controller is not initialized")?
                            .starts
                            .request(source, command.clone())
                    }
                    GarconEdgeCommand::ResumeAgent(command) => {
                        ready("Agent resume controller is not initialized")?
                            .resumes
                            .request(source, command.clone())
                    }
                    GarconEdgeCommand::StopAgent(command) => {
                        ready("Agent stop controller is not initialized")?
                            .stops
                            .request(source, command.clone())
                    }
                    GarconEdgeCommand::Schedule(command) => {
                        ready("Agent schedule controller is not initialized")?
                            .schedules
                            .request(source, command.clone())
                    }
                    GarconEdgeCommand::Ticket(command) => {
                        ready("Ticket command controller is not initialized")?
                            .tickets
                            .request(source, command.as_ref().clone())?
                    }
                    GarconEdgeCommand::GetChatId | GarconEdgeCommand::SendMessage { .. } => {
                        return Err("Invalid Garcon command dispatch".into());
                    }
                }
            }
            GarconCommandDispatch::ChatIdRequest {
                chat_id,
                view_id,
                run_id,
                at,
                ..
            } => {
                let controllers = ready("Chat ID discovery controller is not initialized")?;
                controllers
                    .chat_id_discovery
                    .request(ChatIdDiscoveryRequest {
                        chat_id: chat_id.to_owned(),
                        view_id: view_id.clone(),
                        run_id: run_id.map(str::to_owned),
                        at: at.to_owned(),
                    });
            }
            GarconCommandDispatch::InterAgentMessage {
                source_chat_id,
                source_view_id,
                request_at,
                recipients,
                hide_sender,
                body,
                ..
            } => {
                self.inter_agent_messages
                    .request(InterAgentMessageRequest {
                        source_chat_id: source_chat_id.to_owned(),
                        source_view_id: source_view_id.clone(),
                        request_at: request_at.to_owned(),
                        recipients: recipients.to_vec(),
                        hide_sender,
                        body: body.to_owned(),
                    })?;
            }
            GarconCommandDispatch::Rejected {
                chat_id,
                view_id,
                notice_ordinal,
                issues,
            } => {
                let controllers = ready("Agent command replies are not initialized")?;
                controllers.rejections.reject(
                    GarconCommandRejectionSource {
                        chat_id: chat_id.to_owned(),
                        view_id: view_id.clone(),
                        notice_ordinal,
                    },
                    issues.to_vec(),
                );
            }
        }
        Ok(())
    }

    pub fn append_control_receipt(
        &self,
        chat_id: &str,
        entry: ServerControlInput,
    ) -> ExecutorResult<()> {
        let Some(receipt) = entry.receipt else {
            return Ok(());
        };
        let controllers = self
            .controllers
            .get()
            .ok_or("Agent command notices are not initialized")?;
        controllers.notices.append_notice(
            chat_id,
            &entry.transcript_view_id,
            AgentCommandNotice {
                title: receipt.title,
                content: receipt.content,
                detail: *receipt.detail,
                at: Some(entry.created_at),
            },
        )
    }

    pub fn note_user_input(&self, chat_id: &str, view_id: &TranscriptViewId) {
        if let Some(controllers) = self.controllers.get() {
            controllers
                .chat_id_discovery
                .note_user_input(chat_id, view_id);
        }
    }

    pub fn discard_source(&self, chat_id: &str) {
        if let Some(controllers) = self.controllers.get() {
            controllers.starts.discard_source(chat_id);
            controllers.resumes.discard_source(chat_id);
            controllers.stops.discard_source(chat_id);
            controllers.schedules.discard_source(chat_id);
            controllers.tickets.discard_source(chat_id);
            controllers.rejections.discard_source(chat_id);
            controllers.chat_id_discovery.discard(chat_id);
        }
        self.inter_agent_messages.discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.tasks.close();
        if let Some(controllers) = self.controllers.get() {
            controllers.starts.shutdown();
            controllers.resumes.shutdown();
            controllers.stops.shutdown();
            controllers.schedules.shutdown();
            controllers.tickets.shutdown();
            controllers.rejections.shutdown();
            controllers.chat_id_discovery.shutdown();
        }
        self.inter_agent_messages.shutdown();
    }

    pub async fn drain(&self) {
        self.tasks.wait().await;
    }

    pub fn tasks(&self) -> TaskTracker {
        self.tasks.clone()
    }
}
