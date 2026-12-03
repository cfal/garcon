//! Ports `server/legacy/server/controller/chats/agent-stop-controller.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::garcon_stop_agent::GarconStopAgentCommand;
use garcon_ledger::{contracts::TranscriptViewId, sqlite_operations::LedgerResult};
use tokio_util::sync::CancellationToken;

use crate::{
    agent_command_replies::{
        AgentCommandContext, AgentCommandReplies, AgentCommandSource, ReplySource,
    },
    agent_delegation::is_direct_delegated_child,
    store::ChatRegistry,
};

pub struct AgentStopRequest<'a> {
    pub source_chat_id: &'a str,
    pub source_view_id: &'a TranscriptViewId,
    pub chat_id: &'a str,
    pub remove: bool,
}

#[async_trait(?Send)]
pub trait AgentStopCommands {
    async fn submit_agent_command_stop_locked(
        &self,
        input: AgentStopRequest<'_>,
        signal: &CancellationToken,
    ) -> LedgerResult<()>;
}

pub struct AgentStopController {
    context: AgentCommandContext,
    operations: AgentCommandReplies,
    registry: Rc<ChatRegistry>,
    commands: Rc<dyn AgentStopCommands>,
}

impl AgentStopController {
    pub fn new(
        context: AgentCommandContext,
        registry: Rc<ChatRegistry>,
        commands: Rc<dyn AgentStopCommands>,
    ) -> Self {
        Self {
            operations: AgentCommandReplies::new(context.replies.clone()),
            context,
            registry,
            commands,
        }
    }

    pub fn request(&self, source: AgentCommandSource, command: GarconStopAgentCommand) {
        let address = ReplySource::Request(source.clone());
        let (operations, context, registry, commands) = (
            self.operations.clone(),
            self.context.clone(),
            self.registry.clone(),
            self.commands.clone(),
        );
        self.operations
            .launch(address.clone(), move |signal| async move {
                if signal.is_cancelled() {
                    return Ok(());
                }
                let target = command.chat_id.as_str();
                let delegated = || {
                    let chat = registry.get_chat(target);
                    is_direct_delegated_child(
                        &source.chat_id,
                        target,
                        chat.as_ref()
                            .and_then(|chat| chat.parent_chat_id.as_ref())
                            .map(|id| id.as_str()),
                    )
                };
                let locks_target = delegated();
                let source_key = format!("chat:{}", source.chat_id);
                let target_key = format!("chat:{target}");
                let mut keys = vec![source_key.as_str()];
                if locks_target {
                    keys.push(&target_key);
                }
                context
                    .replies
                    .chat_mutation_lock
                    .run_exclusive_many(&keys, || async {
                        if !operations.current(&address, &signal)?
                            || !(context.is_enabled)()
                            || !locks_target
                            || !delegated()
                        {
                            return Ok(());
                        }
                        commands
                            .submit_agent_command_stop_locked(
                                AgentStopRequest {
                                    source_chat_id: &source.chat_id,
                                    source_view_id: &source.view_id,
                                    chat_id: target,
                                    remove: command.remove,
                                },
                                &signal,
                            )
                            .await
                    })
                    .await
            });
    }

    pub fn discard_source(&self, chat_id: &str) {
        self.operations.discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.operations.shutdown();
    }
}
