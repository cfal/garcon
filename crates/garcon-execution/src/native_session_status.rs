use std::time::Duration;

use garcon_chats::{
    carryover::segments::carry_over_revision, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::chat_id::ChatId;
use garcon_interface::native_history::{AgentHistoryImportRequest, NativeSessionAvailability};
use garcon_ledger::contracts::{LedgerRowData, TranscriptNativeActivityState};
use tokio_util::sync::CancellationToken;

use crate::{
    handoff_commands::HandoffCommands, integration_chat_reference::to_agent_chat_reference,
    types::ExecutionOperationResult,
};

#[derive(serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionBinding {
    agent_ownership_epoch: String,
    transcript_view_id: String,
    session_ordinal: u64,
}

#[derive(serde::Serialize)]
pub struct SessionStatus {
    binding: Option<SessionBinding>,
    availability: NativeSessionAvailability,
}

impl SessionBinding {
    pub(crate) fn from_snapshot(
        snapshot: TranscriptNativeActivityState,
        entry: &ChatRegistryEntry,
    ) -> Option<Self> {
        let row = snapshot.session?;
        let LedgerRowData::Session { detail } = row.data else {
            return None;
        };
        if entry.agent_session_id.as_ref() != Some(&detail.agent_session_id)
            || entry.native_session != detail.native_session
        {
            return None;
        }
        Some(Self {
            agent_ownership_epoch: entry.agent_ownership_epoch.clone(),
            transcript_view_id: snapshot.view_id.as_str().into(),
            session_ordinal: row.ordinal,
        })
    }
}

impl HandoffCommands {
    fn idle_session(
        &self,
        chat: &ChatId,
    ) -> ExecutionOperationResult<Option<(SessionBinding, ChatRegistryEntry)>> {
        if self.coordinator.owns_execution(chat) {
            return Ok(None);
        }
        let snapshot = self.session.transcripts.native_activity_state(chat)?;
        let Some(entry) = self.session.support.chats.get_chat(chat) else {
            return Ok(None);
        };
        Ok(SessionBinding::from_snapshot(snapshot, &entry).map(|binding| (binding, entry)))
    }

    pub async fn session_status(
        &self,
        chat: ChatId,
        signal: CancellationToken,
    ) -> ExecutionOperationResult<SessionStatus> {
        let unknown = SessionStatus {
            binding: None,
            availability: NativeSessionAvailability::Unknown,
        };
        if self.coordinator.owns_execution(&chat) {
            let idle = CancellationToken::new();
            let notify = idle.clone();
            let expected = chat.clone();
            let _subscription = self.coordinator.on_chat_idle(move |id| {
                if id == expected.as_ref() {
                    notify.cancel();
                }
                Ok(())
            });
            tokio::select! {
                _ = signal.cancelled() => return Ok(unknown),
                _ = idle.cancelled() => (),
                _ = tokio::time::sleep(Duration::from_secs(1)) => (),
            }
        }
        let key = self.session.transcripts.capture_chat_key(&chat)?;
        let Some(_pin) = self.session.transcripts.probe_existing_pinned(&key).await? else {
            return Ok(unknown);
        };
        let Some((binding, entry)) = self.idle_session(&chat)? else {
            return Ok(unknown);
        };
        let integration = self
            .session
            .directory
            .get(&entry.agent_id, entry.executor_id.as_deref());
        if integration
            .as_ref()
            .is_some_and(|agent| agent.literal_execution.is_some())
        {
            return Ok(unknown);
        }
        let cancellation = signal.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let check = async {
            let integration = integration?;
            let probe = integration.native_availability.as_ref()?;
            let reference = to_agent_chat_reference(
                &entry.agent_id,
                integration.settings.as_ref(),
                &chat,
                &entry,
                &carry_over_revision(
                    &entry.carry_over_segments,
                    entry.carry_over_migration_quarantine.as_ref(),
                ),
            )
            .ok()?;
            probe
                .availability(AgentHistoryImportRequest {
                    chat: reference,
                    signal: cancellation.clone(),
                })
                .await
                .ok()
        };
        let availability = tokio::select! {
            _ = signal.cancelled() => return Ok(unknown),
            result = tokio::time::timeout(Duration::from_secs(5), check) => {
                result.ok().flatten().unwrap_or(NativeSessionAvailability::Unknown)
            }
        };
        let Some((current_binding, current)) = self.idle_session(&chat)? else {
            return Ok(unknown);
        };
        if current_binding != binding
            || current.project_path != entry.project_path
            || current.native_session != entry.native_session
        {
            return Ok(unknown);
        }
        Ok(SessionStatus {
            binding: Some(binding),
            availability,
        })
    }
}
