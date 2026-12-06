//! Adapts the shared chat store, project service, and ledger to cwd settlement.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_chats::store::{ChatRegistry, RegistryDurability};
use garcon_contract::{
    project_resolution::ProjectResolution, ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_ledger::{contracts::TranscriptViewId, store::TranscriptLedgerStore};

use crate::{
    transcript_notice_writer::{AppendTranscriptNotice, TranscriptNoticeInput},
    types::ExecutionOperationResult,
    working_directory_settlement::{WorkingDirectoryBinding, WorkingDirectoryPorts},
};
use garcon_remote_client::executor_manager::ExecutorManager;

pub struct RegisteredWorkingDirectory {
    pub chats: Rc<ChatRegistry>,
    pub executors: Rc<ExecutorManager>,
    pub ledger: Rc<TranscriptLedgerStore>,
    pub notices: Rc<dyn AppendTranscriptNotice>,
}

#[async_trait(?Send)]
impl WorkingDirectoryPorts for RegisteredWorkingDirectory {
    fn get_chat(&self, chat_id: &str) -> Option<WorkingDirectoryBinding> {
        self.chats
            .get_chat(chat_id)
            .map(|entry| WorkingDirectoryBinding {
                agent_id: entry.agent_id,
                executor_id: entry.executor_id.as_option().cloned(),
                epoch: entry.agent_ownership_epoch,
                project_path: entry.project_path,
            })
    }

    fn existing_view_id(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Option<TranscriptViewId>> {
        Ok(self
            .ledger
            .existing_current_view(chat_id)?
            .map(|view| view.view_id))
    }

    async fn inspect(
        &self,
        path: &str,
        executor_id: &str,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        self.executors
            .inspect_project(path.into(), Some(executor_id), Some(options))
            .await
    }

    async fn update_observed_path(
        &self,
        chat_id: &str,
        update: ChatProjectPathUpdatedPayload,
    ) -> ExecutionOperationResult<bool> {
        Ok(self
            .chats
            .update_observed_project_path(chat_id, update)
            .await?
            .is_some_and(|result| result.durability == RegistryDurability::Durable))
    }

    fn append_failure_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        title: &str,
        content: &str,
    ) -> ExecutionOperationResult<()> {
        self.notices.append_notice(
            chat_id,
            view_id,
            TranscriptNoticeInput {
                title: Some(title),
                content,
                detail: None,
                at: None,
            },
        )
    }
}
