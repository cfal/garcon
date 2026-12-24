use std::rc::Rc;

use async_trait::async_trait;
use garcon_chats::{registry_contracts::ChatRegistryEntry, store::ChatRegistry};
use garcon_contract::chat_id::ChatId;
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution::{
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdatePreparation, AgentProjectPathUpdates,
    },
    native_history::AgentHistoryImportRequest,
    producer::{AgentEstablishedSession, AgentProducerEvent},
    resources::AgentResourceScope,
    transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;
use tokio_util::sync::CancellationToken;

use crate::{
    integration_chat_reference::to_agent_chat_reference,
    session_types::PrepareProjectPathUpdateRequest, types::ExecutionOperationResult,
};

use super::AgentRegistry;

fn check_native_owner(
    chat_id: &ChatId,
    agent_id: &str,
    owner_id: &str,
) -> ExecutionOperationResult<()> {
    if owner_id != agent_id {
        return Err(format!("Native session owner mismatch for {chat_id}").into());
    }
    Ok(())
}

impl AgentRegistry {
    pub async fn resolve_native_session(
        &self,
        chat: &ChatRegistryEntry,
        chat_id: &ChatId,
    ) -> ExecutionOperationResult<Option<AgentNativeSessionRef>> {
        if chat.agent_session_id.as_deref().is_none_or(str::is_empty) {
            return Ok(None);
        }
        let executor = chat.executor_id.as_deref();
        if !self.directory.is_ready(executor) {
            return Ok(chat.native_session.clone());
        }
        let Some(integration) = self.directory.get(&chat.agent_id, executor) else {
            return Ok(None);
        };
        let Some(native_sessions) = &integration.native_sessions else {
            return Ok(None);
        };
        let reference = native_sessions
            .resolve_native_session(AgentHistoryImportRequest {
                chat: to_agent_chat_reference(
                    &integration.descriptor.id,
                    integration.settings.as_ref(),
                    chat_id,
                    chat,
                    &(self.get_carry_over_revision)(chat),
                )?,
                signal: CancellationToken::new(),
            })
            .await?;
        if let Some(native) = &reference {
            check_native_owner(chat_id, &chat.agent_id, &native.owner_id)?;
        }
        Ok(reference)
    }

    pub async fn prepare_project_path_update(
        &self,
        chats: &ChatRegistry,
        agent_id: &str,
        expected_scope: &AgentResourceScope,
        request: PrepareProjectPathUpdateRequest,
    ) -> ExecutionOperationResult<Option<Rc<dyn AgentProjectPathUpdatePreparation>>> {
        let mut entry = chats
            .get_chat(&request.chat_id)
            .ok_or_else(|| format!("Session not found: {}", request.chat_id))?;
        let integration = self
            .directory
            .require(agent_id, entry.executor_id.as_deref())?;
        let Some(updates) = &integration.project_path_updates else {
            return Ok(None);
        };
        if entry.agent_id != agent_id
            || entry.agent_session_id != request.agent_session_id
            || entry.project_path != request.previous_project_path
        {
            return Err(format!(
                "Session changed while preparing project path: {}",
                request.chat_id
            )
            .into());
        }
        entry.native_session = request.native_session;
        let Some(prepared) = updates
            .prepare(
                AgentPrepareProjectPathUpdateRequest {
                    chat: to_agent_chat_reference(
                        &integration.descriptor.id,
                        integration.settings.as_ref(),
                        &request.chat_id,
                        &entry,
                        &(self.get_carry_over_revision)(&entry),
                    )?,
                    next_project_path: request.next_project_path,
                },
                None,
            )
            .await?
        else {
            return Ok(None);
        };
        if &prepared.preparation.scope != expected_scope {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                "Project path preparation belongs to a different executor instance",
            )
            .into());
        }
        Ok(Some(Rc::new(ProjectPathPreparation {
            updates: updates.clone(),
            prepared,
        })))
    }

    pub fn publish_session_fact(
        &self,
        chat_id: &str,
        session: AgentEstablishedSession,
    ) -> ExecutionOperationResult<()> {
        self.runtime_sessions()
            .producer(chat_id)?
            .sink()
            .publish(AgentProducerEvent::Session { session })
    }
}

struct ProjectPathPreparation {
    updates: Rc<dyn AgentProjectPathUpdates>,
    prepared: AgentPreparedProjectPathUpdate,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for ProjectPathPreparation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        let native = &self.prepared.native_session;
        if native.is_absent() {
            OptionalNullable::ABSENT
        } else {
            native.as_option().into()
        }
    }

    async fn commit(&self) -> ExecutionOperationResult<()> {
        self.updates
            .commit(self.prepared.preparation.clone(), None)
            .await
    }

    async fn rollback(&self) -> ExecutionOperationResult<()> {
        self.updates
            .rollback(self.prepared.preparation.clone(), None)
            .await
    }
}

#[cfg(test)]
mod tests;
