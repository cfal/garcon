//! Uses the shared preamble policy for chat creation and input admission.

use std::rc::Rc;

use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::preambles::{ChatPreambleSelection, Preamble, PreambleId};
use garcon_stores::preambles::{
    matching::NewChatPreambleContext,
    selection::{
        assert_preamble_selection_composition, resolve_new_chat_preamble_selection,
        resolve_preamble_selection,
    },
    store::PreambleStore,
};

use crate::{registered_input::InputPreambleSelection, types::ExecutionOperationResult};

pub struct StoredPreambleSelection(pub Rc<PreambleStore>);

impl StoredPreambleSelection {
    pub fn new_chat(
        &self,
        context: &NewChatPreambleContext<'_>,
        chat_id: &str,
        ordered_ids: Option<&[PreambleId]>,
    ) -> ExecutionOperationResult<ChatPreambleSelection> {
        resolve_new_chat_preamble_selection(&self.0.snapshot(), context, chat_id, ordered_ids)
    }
}

impl InputPreambleSelection for StoredPreambleSelection {
    fn resolve(&self, session: &ChatRegistryEntry) -> Vec<Preamble> {
        resolve_preamble_selection(
            &session.preamble_selection,
            &self.0.snapshot(),
            &session.project_path,
            session.executor_id.as_deref(),
        )
        .eligible
    }

    fn assert_composition(
        &self,
        chat_id: &str,
        eligible: &[Preamble],
    ) -> ExecutionOperationResult<()> {
        assert_preamble_selection_composition(chat_id, eligible)
    }
}
