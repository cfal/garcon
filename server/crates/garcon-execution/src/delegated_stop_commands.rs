//! Ports the delegated stop and removal entry point in `session-commands.ts`.

use std::rc::Rc;

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_stop_controller::{AgentStopCommands, AgentStopRequest},
    store::ChatRegistry,
};
use garcon_contract::{chat_stop::is_stop_satisfied, error_codes::ErrorCode};
use garcon_ledger::store::TranscriptLedgerStore;
use tokio_util::sync::CancellationToken;

use crate::{
    command_support::validation,
    types::{ChatExecutionCommands, ExecutionOperationResult, StopActiveTurnResult},
};

#[async_trait(?Send)]
pub trait DelegatedStopLifecycle {
    fn cancel_handoff_preparation(&self, chat_id: &str);

    /// Runs the shared deletion transaction with the target's mutation lock already held.
    async fn delete_chat_locked(&self, chat_id: &str) -> ExecutionOperationResult<()>;
}

type StopActiveTurn =
    dyn Fn(String) -> LocalBoxFuture<'static, ExecutionOperationResult<StopActiveTurnResult>>;

pub struct DelegatedStopCommands {
    chats: Rc<ChatRegistry>,
    transcripts: Rc<TranscriptLedgerStore>,
    lifecycle: Rc<dyn DelegatedStopLifecycle>,
    stop_active_turn: Rc<StopActiveTurn>,
}

impl DelegatedStopCommands {
    pub fn new(
        chats: Rc<ChatRegistry>,
        transcripts: Rc<TranscriptLedgerStore>,
        queue: Rc<dyn ChatExecutionCommands>,
        lifecycle: Rc<dyn DelegatedStopLifecycle>,
    ) -> Self {
        Self {
            chats,
            transcripts,
            lifecycle,
            stop_active_turn: Rc::new(move |chat_id| {
                let queue = queue.clone();
                Box::pin(async move { queue.stop_active_turn(&chat_id).await })
            }),
        }
    }
}

#[async_trait(?Send)]
impl AgentStopCommands for DelegatedStopCommands {
    async fn submit_agent_command_stop_locked(
        &self,
        input: AgentStopRequest<'_>,
        signal: &CancellationToken,
    ) -> ExecutionOperationResult<()> {
        if signal.is_cancelled() {
            return Err(LockAborted.into());
        }
        let child = self.chats.get_chat(input.chat_id);
        let parent_id = child
            .as_ref()
            .and_then(|child| child.parent_chat_id.as_ref());
        if !self.chats.has_chat(input.source_chat_id)
            || !is_direct_delegated_child(
                input.source_chat_id,
                input.chat_id,
                parent_id.map(|id| id.as_str()),
            )
        {
            return Err(validation(
                ErrorCode::AGENT_STOP_NOT_DELEGATED,
                "Only a directly delegated child can be stopped or removed",
                403,
            )
            .into());
        }
        if self
            .transcripts
            .existing_current_view(input.source_chat_id)?
            .as_ref()
            .map(|view| &view.view_id)
            != Some(input.source_view_id)
        {
            return Err(validation(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The requesting transcript view is no longer current",
                409,
            )
            .into());
        }

        self.lifecycle.cancel_handoff_preparation(input.chat_id);
        if input.remove {
            return self.lifecycle.delete_chat_locked(input.chat_id).await;
        }
        let result = (self.stop_active_turn)(input.chat_id.to_owned()).await?;
        if !is_stop_satisfied(result.outcome) {
            return Err(validation(
                ErrorCode::SESSION_BUSY,
                "The delegated child could not be stopped",
                409,
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
