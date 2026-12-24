use std::rc::Rc;

use futures::future::LocalBoxFuture;
use garcon_chats::chat_list_projector::{
    ChatListProjectionError, ChatListProjector, ProjectedChatListEntry,
};
use garcon_contract::{chat_id::ChatId, error_codes::ErrorCode};

use crate::{command_validation_error::CommandValidationError, types::ExecutionOperationResult};

pub(crate) type CaptureCommitFanout = dyn Fn(&str) -> LocalBoxFuture<'static, ()>;

pub struct CommandChatProjection {
    pub projector: Rc<ChatListProjector>,
    pub capture_fanout: Rc<CaptureCommitFanout>,
}

impl CommandChatProjection {
    pub async fn build_one(
        &self,
        chat: &ChatId,
    ) -> Result<Option<ProjectedChatListEntry>, ChatListProjectionError> {
        (self.capture_fanout)(chat).await;
        self.projector.build_one(chat)
    }

    pub(crate) async fn require_chat(
        &self,
        chat: &ChatId,
    ) -> ExecutionOperationResult<ProjectedChatListEntry> {
        self.build_one(chat).await?.ok_or_else(|| {
            CommandValidationError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("Session could not be projected after a successful command: {chat}"),
                500,
                true,
            )
            .into()
        })
    }
}
