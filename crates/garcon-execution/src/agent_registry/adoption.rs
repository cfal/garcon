use std::rc::Rc;

use garcon_chats::{
    carryover::segments::carry_over_revision,
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRegistryPatch},
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::adoption::{
    RegisteredTranscriptChat, TranscriptAdoptionRegistry, TranscriptSessionCache,
};

pub struct AdoptionChatRegistry(Rc<ChatRegistry>);

impl AdoptionChatRegistry {
    pub fn new(registry: Rc<ChatRegistry>) -> Self {
        Self(registry)
    }
}

impl TranscriptAdoptionRegistry for AdoptionChatRegistry {
    fn get_chat(&self, chat_id: &str) -> Option<RegisteredTranscriptChat> {
        self.0.get_chat(chat_id).map(registered_transcript_chat)
    }

    fn update_session_cache(
        &self,
        chat_id: &str,
        value: TranscriptSessionCache,
    ) -> ExecutorResult<()> {
        let _ = self.0.update_chat(
            chat_id,
            ChatRegistryPatch {
                agent_session_id: Some(value.agent_session_id),
                native_session: Some(value.native_session),
                native_seed_receipt: Some(value.native_seed_receipt),
                ..Default::default()
            },
        )?;
        Ok(())
    }
}

pub(crate) fn registered_transcript_chat(entry: ChatRegistryEntry) -> RegisteredTranscriptChat {
    let carry_over_revision = carry_over_revision(
        &entry.carry_over_segments,
        entry.carry_over_migration_quarantine.as_ref(),
    );
    RegisteredTranscriptChat {
        agent_id: entry.agent_id,
        executor_id: entry.executor_id.as_option().cloned(),
        ownership_epoch: entry.agent_ownership_epoch,
        project_path: entry.project_path,
        model: entry.model,
        settings_by_agent: entry.agent_settings_by_id,
        session: TranscriptSessionCache {
            agent_session_id: entry.agent_session_id,
            native_session: entry.native_session,
            native_seed_receipt: entry.native_seed_receipt,
        },
        carry_over_revision,
        legacy_carryover: !entry.carry_over_segments.is_empty()
            || entry.carry_over_migration_quarantine.is_some(),
    }
}
