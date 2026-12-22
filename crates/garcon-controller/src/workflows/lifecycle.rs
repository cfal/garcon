use std::{collections::HashSet, rc::Rc};

use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::chat_id::ChatId;
use garcon_execution::{
    agent_handoff_service::AgentHandoffService,
    chat_execution_coordinator::ChatExecutionCoordinator, session_commands::SessionCommands,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::workflows::records::{Receipt, RunDeletion};
use tokio_util::sync::CancellationToken;

use super::{
    errors::{conflict, invalid, store_error},
    invalidation::WorkflowInvalidation,
    runs::WorkflowRunService,
};
use crate::{chat_surface::StartedChatSurface, scheduled_prompts::ScheduledPrompts};

#[cfg_attr(test, derive(Default))]
pub(crate) struct Lifecycle {
    locks: Rc<KeyedLock>,
    chats: Option<BranchCommands>,
    scheduled: Option<Rc<ScheduledPrompts>>,
    pub(super) invalidations: Option<Rc<WorkflowInvalidation>>,
}

struct BranchCommands {
    execution: Rc<ChatExecutionCoordinator>,
    sessions: Rc<SessionCommands>,
    ownership: Rc<AgentOwnershipJournal>,
    handoffs: Rc<AgentHandoffService>,
}

impl Lifecycle {
    pub(super) async fn check_retirement(
        &self,
        definition_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        if let Some(scheduled) = &self.scheduled
            && scheduled
                .has_enabled_workflow_schedule(definition_id)
                .await?
        {
            return Err(conflict(
                "Pause all schedules for this workflow in Scheduled Prompts before deleting it.",
            )
            .into());
        }
        if signal.is_cancelled() {
            return Err(conflict("Workflow deletion was cancelled.").into());
        }
        Ok(())
    }

    pub(super) fn new(
        chats: &StartedChatSurface,
        scheduled: Rc<ScheduledPrompts>,
        invalidations: Rc<WorkflowInvalidation>,
    ) -> Self {
        Self {
            scheduled: Some(scheduled),
            invalidations: Some(invalidations),
            locks: chats
                .execution
                .start_commands
                .support
                .chat_mutation_lock
                .clone(),
            chats: Some(BranchCommands {
                execution: chats.execution.runtime.coordinator.clone(),
                sessions: chats.execution.session_commands.clone(),
                ownership: chats.ownership.clone(),
                handoffs: chats.execution.handoffs.clone(),
            }),
        }
    }
}

impl WorkflowRunService {
    async fn with_run_locks<T>(
        &self,
        run: &str,
        branch: Vec<ChatId>,
        apply: impl AsyncFnOnce(Vec<ChatId>) -> ExecutorResult<T>,
    ) -> ExecutorResult<T> {
        let keys: Vec<_> = branch
            .iter()
            .map(ChatId::as_str)
            .chain(std::iter::once(run))
            .map(|id| format!("chat:{id}"))
            .collect();
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        self.lifecycle
            .locks
            .run_exclusive_many(&keys, || apply(branch))
            .await
    }

    fn check_branch(&self, run: &str, branch: &[ChatId]) -> ExecutorResult<()> {
        if self.registry.workflow_owned_branch(run) != branch {
            return Err(conflict("The workflow branch changed.").into());
        }
        if let Some(chats) = &self.lifecycle.chats
            && branch
                .iter()
                .any(|id| chats.execution.owns_execution(id.as_str()))
        {
            return Err(conflict("A child chat is still busy.").into());
        }
        Ok(())
    }

    pub(super) async fn with_archive_branch<T>(
        &self,
        run: &str,
        apply: impl AsyncFnOnce(Vec<ChatId>) -> ExecutorResult<T>,
    ) -> ExecutorResult<T> {
        self.with_run_locks(
            run,
            self.registry.workflow_owned_branch(run),
            async |branch| {
                let detail = self.run_detail_record(run).await?;
                if detail.outstanding.claimed_attempts != 0
                    || (detail.archived.is_none() && !detail.outstanding.can_archive)
                {
                    return Err(conflict(
                        "Finish the run and resolve all outstanding effects first.",
                    )
                    .into());
                }
                self.check_branch(run, &branch)?;
                apply(branch).await
            },
        )
        .await
    }

    pub(super) async fn archive_branch(
        &self,
        run: &str,
        branch: Vec<ChatId>,
    ) -> ExecutorResult<()> {
        let mut ids = branch
            .into_iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>();
        if self.registry.snapshot().workflow_runs.contains_key(run) {
            ids.push(run.to_owned());
        }
        self.settings.archive_workflow_branch(ids).await?;
        Ok(())
    }

    pub(super) async fn complete_archive(
        &self,
        run: String,
        captured: Vec<String>,
    ) -> ExecutorResult<()> {
        let captured = captured.into_iter().collect::<HashSet<_>>();
        let branch = self
            .registry
            .workflow_owned_branch(&run)
            .into_iter()
            .filter(|id| captured.contains(id.as_str()))
            .collect();
        self.archive_branch(&run, branch).await?;
        self.journal
            .finish_archive(run)
            .await
            .map_err(store_error)?;
        Ok(())
    }

    async fn detach_run(&self, id: &ChatId) -> ExecutorResult<()> {
        self.registry.remove_workflow_run(id).await?;
        if let Some(metadata) = &self.metadata {
            metadata.remove_workflow(id);
        }
        if let Some(invalidations) = &self.lifecycle.invalidations {
            invalidations.request_refresh(self.journal.revision());
        }
        self.settings.remove_from_all_order_lists(id).await?;
        Ok(())
    }

    pub(super) async fn delete_history(
        &self,
        run: &str,
        expected: Option<Vec<ChatId>>,
        receipt: Receipt,
    ) -> ExecutorResult<()> {
        let id = ChatId::parse_str(run).map_err(|_| invalid("Invalid workflow run ID."))?;
        let delete_children = expected.is_some();
        let branch = if delete_children {
            self.registry.workflow_owned_branch(run)
        } else {
            Vec::new()
        };
        self.with_run_locks(run, branch, async |branch| {
            let prior = self
                .journal
                .deletion(receipt.clone())
                .await
                .map_err(store_error)?;
            if let Some(prior) = &prior {
                if prior.run_id != run || prior.children.is_some() != delete_children {
                    return Err(conflict("This request ID was used for another deletion.").into());
                }
                if prior.completed {
                    if self.registry.snapshot().workflow_runs.contains_key(run) {
                        self.detach_run(&id).await?;
                    }
                    return Ok(());
                }
                if delete_children {
                    return Err(conflict("Deletion was interrupted. Review the remaining chats and confirm again with a new request ID.").into());
                }
            }
            if self.registry.has_chat(run) {
                return Err(invalid("Expected a workflow run ID.").into());
            }
            if let Some(expected) = expected {
                let count = expected.len();
                let expected = expected.into_iter().collect::<HashSet<_>>();
                if count != branch.len() || branch.iter().any(|id| !expected.contains(id)) {
                    return Err(conflict("The owned chats changed. Refresh and confirm the remaining chats.").into());
                }
                self.check_branch(run, &branch)?;
                if !branch.is_empty() && self.lifecycle.chats.is_none() {
                    return Err(conflict("Chat deletion is unavailable.").into());
                }
            }
            let deletion = match prior {
                Some(deletion) => deletion,
                None => self
                    .journal
                    .begin_deletion(
                        receipt,
                        run.to_owned(),
                        delete_children.then(|| branch.iter().map(ToString::to_string).collect()),
                    )
                    .await
                    .map_err(store_error)?,
            };
            self.driver.retire_evaluation(run);
            if let Err(error) = self.finish_history_deletion(&deletion, branch).await {
                if let Err(repair) = self.reconcile_deletion(&id, &deletion).await {
                    create_logger("workflows").warn(&format!(
                        "Could not reconcile deletion of workflow run {run}: {repair}"
                    ));
                }
                return Err(error);
            }
            self.detach_run(&id).await
        })
        .await
    }

    async fn reconcile_deletion(&self, id: &ChatId, deletion: &RunDeletion) -> ExecutorResult<()> {
        let saved = self
            .journal
            .deletion(deletion.receipt.clone())
            .await
            .map_err(store_error)?
            .ok_or_else(|| conflict("Missing workflow deletion request."))?;
        if saved.completed {
            return self.detach_run(id).await;
        }
        if let Some((run, children)) = saved.pending_archive {
            self.complete_archive(run, children).await?;
        }
        Ok(())
    }

    async fn finish_history_deletion(
        &self,
        deletion: &RunDeletion,
        branch: Vec<ChatId>,
    ) -> ExecutorResult<()> {
        if let Some(children) = &deletion.children {
            self.check_branch(&deletion.run_id, &branch)?;
            let expected = children.iter().map(String::as_str).collect::<HashSet<_>>();
            if branch.iter().any(|id| !expected.contains(id.as_str())) {
                return Err(conflict("The workflow branch changed during deletion.").into());
            }
            let mut remaining = branch.into_iter().collect::<HashSet<_>>();
            for child in children.iter().rev() {
                let Some(child) = remaining.take(child.as_str()) else {
                    continue;
                };
                let chats = self
                    .lifecycle
                    .chats
                    .as_ref()
                    .ok_or_else(|| conflict("Chat deletion is unavailable."))?;
                if chats.execution.owns_execution(&child) {
                    return Err(conflict("A child chat is still busy.").into());
                }
                chats.handoffs.cancel_preparation(&child);
                chats
                    .sessions
                    .delete_chat_locked(child, &chats.ownership, &self.settings)
                    .await?;
            }
            if !self
                .registry
                .workflow_owned_branch(&deletion.run_id)
                .is_empty()
            {
                return Err(conflict("The workflow branch changed during deletion.").into());
            }
        }
        self.journal
            .finish_deletion(deletion.receipt.clone())
            .await
            .map_err(store_error)?;
        Ok(())
    }
}
