//! Ports `server-agents/factory/src/agents/factory/factory-transcript-source.ts` (TypeScript reference).

use std::rc::Rc;

use garcon_contract::chat_types::ChatMessage;
use garcon_interface::{
    host::AgentLogger, native_message_source::NativeSourced, resources::ExecutorResult,
};
use garcon_js::trim;

use crate::{
    config::FactoryConfig,
    history_loader::{find_factory_session_file_by_session_id_strict, load_factory_chat_messages},
};

#[derive(Default)]
pub struct FactoryTranscriptReference {
    pub agent_session_id: Option<String>,
    pub native_path: Option<String>,
}

pub struct FactoryTranscriptReader {
    config: Rc<FactoryConfig>,
    logger: Rc<dyn AgentLogger>,
}

impl FactoryTranscriptReader {
    pub fn new(config: Rc<FactoryConfig>, logger: Rc<dyn AgentLogger>) -> Self {
        Self { config, logger }
    }

    pub async fn load_messages(
        &self,
        session: &FactoryTranscriptReference,
    ) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
        let Some(path) = session
            .native_path
            .as_deref()
            .filter(|path| !trim(path).is_empty())
        else {
            return Ok(Vec::new());
        };
        load_factory_chat_messages(path, Some(self.logger.as_ref()), true).await
    }

    pub async fn resolve_native_path(
        &self,
        session: &FactoryTranscriptReference,
    ) -> ExecutorResult<Option<String>> {
        let Some(id) = session
            .agent_session_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        find_factory_session_file_by_session_id_strict(
            id,
            self.config.home_override()?.as_deref(),
            None,
        )
        .await
    }
}
