//! Ports `agents/cursor/cursor-transcript-source.ts`.

use async_trait::async_trait;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::resources::ExecutorResult;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    cursor_native_path::get_cursor_agent_session_id_from_native_path,
    history_loader::{cursor_store_db_path, load_importable_cursor_chat_messages_by_session_id},
};

pub struct CursorTranscriptReference {
    pub agent_session_id: Option<String>,
    pub native_path: Option<String>,
    pub project_path: String,
}

impl CursorTranscriptReference {
    fn session_id(&self) -> Option<String> {
        self.agent_session_id
            .clone()
            .filter(|id| !id.is_empty())
            .or_else(|| {
                get_cursor_agent_session_id_from_native_path(
                    &self.native_path.as_deref().map_or(Value::Null, Value::from),
                )
            })
    }
}

#[async_trait(?Send)]
pub trait CursorTranscriptReader {
    async fn load_messages(
        &self,
        session: CursorTranscriptReference,
        signal: CancellationToken,
    ) -> ExecutorResult<Vec<ChatMessage>>;
    fn source_path(&self, session: &CursorTranscriptReference) -> ExecutorResult<Option<String>>;
}

#[derive(Default)]
pub struct CursorTranscriptSource {
    pub cursor_home: Option<String>,
}

#[async_trait(?Send)]
impl CursorTranscriptReader for CursorTranscriptSource {
    async fn load_messages(
        &self,
        session: CursorTranscriptReference,
        signal: CancellationToken,
    ) -> ExecutorResult<Vec<ChatMessage>> {
        let id = session.session_id().unwrap_or_default();
        load_importable_cursor_chat_messages_by_session_id(
            id,
            session.project_path,
            self.cursor_home.clone(),
            signal,
        )
        .await
    }

    fn source_path(&self, session: &CursorTranscriptReference) -> ExecutorResult<Option<String>> {
        session
            .session_id()
            .map(|id| cursor_store_db_path(&id, &session.project_path, self.cursor_home.as_deref()))
            .transpose()
    }
}
