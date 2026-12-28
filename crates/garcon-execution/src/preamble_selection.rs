use std::rc::Rc;

use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    preambles::{ChatPreambleSelection, Preamble, PreambleId},
    script_permissions::ScriptTurnProfile,
};
use garcon_stores::preambles::{
    matching::NewChatPreambleContext,
    selection::{
        assert_preamble_selection_composition, render_selected_script_preamble,
        resolve_chat_preamble_selection, resolve_preamble_selection,
    },
    store::PreambleStore,
};

use crate::{registered_input::InputPreambleSelection, types::ExecutionOperationResult};

type ScriptGuidance = dyn Fn(&str, ScriptTurnProfile) -> Option<String>;

pub struct StoredPreambleSelection {
    pub store: Rc<PreambleStore>,
    script_guidance: Option<Rc<ScriptGuidance>>,
}

impl StoredPreambleSelection {
    pub fn new(store: Rc<PreambleStore>) -> Self {
        Self {
            store,
            script_guidance: None,
        }
    }

    pub fn with_script_guidance(
        mut self,
        render: impl Fn(&str, ScriptTurnProfile) -> Option<String> + 'static,
    ) -> Self {
        self.script_guidance = Some(Rc::new(render));
        self
    }

    pub fn new_chat(
        &self,
        context: &NewChatPreambleContext<'_>,
        chat_id: &str,
        ordered_ids: Option<&[PreambleId]>,
        retained: &[PreambleId],
    ) -> ExecutionOperationResult<ChatPreambleSelection> {
        Ok(resolve_chat_preamble_selection(
            &self.store.snapshot(),
            context,
            chat_id,
            ordered_ids,
            retained,
        )?)
    }
}

impl InputPreambleSelection for StoredPreambleSelection {
    fn resolve(&self, session: &ChatRegistryEntry) -> Vec<Preamble> {
        resolve_preamble_selection(
            &session.preamble_selection,
            &self.store.snapshot(),
            &session.project_path,
            session.executor_id.as_deref(),
        )
        .eligible
    }

    fn resolve_for_input(
        &self,
        chat_id: &str,
        session: &ChatRegistryEntry,
        profile: ScriptTurnProfile,
    ) -> Vec<Preamble> {
        render_selected_script_preamble(self.resolve(session), || {
            if profile == ScriptTurnProfile::EmitOnly {
                return None;
            }
            self.script_guidance.as_ref()?.as_ref()(chat_id, profile)
        })
    }

    fn assert_composition(
        &self,
        chat_id: &str,
        eligible: &[Preamble],
    ) -> ExecutionOperationResult<()> {
        Ok(assert_preamble_selection_composition(chat_id, eligible)?)
    }
}
