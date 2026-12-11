use std::{collections::HashSet, error::Error, future::Future, rc::Rc};

use garcon_base::{
    chat_board_error::ChatBoardDomainError,
    log::{Logger, ScopedLogger, create_logger},
};
use garcon_contract::{
    chat_boards::{
        CHAT_BOARD_ERROR_CODES as CODE, ChatBoardCatalog, ChatBoardId, ChatBoardInvalidationReason,
        CreateChatBoardRequest, DeleteChatBoardRequest, ReorderChatBoardsRequest,
        UpdateChatBoardRequest, is_chat_board_id, normalize_chat_board,
    },
    ws_events::ChatBoardsInvalidatedMessage,
};
use serde_json::Value;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

use super::{
    Result,
    store::{CatalogRevisionLease, ChatBoardMutationCommit, ChatBoardStore, validation_error},
};

pub type InvalidationListener =
    Rc<dyn Fn(ChatBoardsInvalidatedMessage) -> std::result::Result<(), Box<dyn Error>>>;

pub struct ChatBoardService {
    store: Rc<ChatBoardStore>,
    new_id: Rc<dyn Fn() -> String>,
    invalidated: Option<InvalidationListener>,
    tasks: TaskTracker,
    logger: ScopedLogger,
}

impl ChatBoardService {
    pub fn new(
        store: Rc<ChatBoardStore>,
        new_id: Option<Rc<dyn Fn() -> String>>,
        invalidated: Option<InvalidationListener>,
    ) -> Rc<Self> {
        Rc::new(Self {
            store,
            new_id: new_id.unwrap_or_else(|| Rc::new(|| Uuid::new_v4().to_string())),
            invalidated,
            tasks: TaskTracker::new(),
            logger: create_logger("chat-boards"),
        })
    }

    pub fn snapshot(&self) -> ChatBoardCatalog {
        self.store.snapshot()
    }

    pub async fn acquire_revision(&self, expected: u64) -> Result<CatalogRevisionLease<'_>> {
        self.store.acquire_revision(expected).await
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
        self.store.drain().await;
    }

    pub fn persistence(&self) -> garcon_base::persistence::Persistence {
        self.store.persistence()
    }

    pub async fn create(
        self: &Rc<Self>,
        request: CreateChatBoardRequest,
    ) -> Result<ChatBoardMutationCommit<ChatBoardId>> {
        let new_id = self.new_id.clone();
        self.mutate(
            ChatBoardInvalidationReason::Created,
            move |store| async move {
                store
                    .create_with_generated_id(request.name, request.expected_revision, move || {
                        new_id()
                    })
                    .await
            },
        )
        .await
    }

    pub async fn update(
        self: &Rc<Self>,
        request: UpdateChatBoardRequest,
    ) -> Result<ChatBoardCatalog> {
        let board = normalize_chat_board(&serde_json::to_value(request.board)?)
            .ok_or_else(|| validation_error("Chat board is invalid"))?;
        let commit = self
            .mutate(
                ChatBoardInvalidationReason::Updated,
                move |store| async move { store.update(board, request.expected_revision).await },
            )
            .await?;
        Ok(commit.catalog)
    }

    pub async fn remove(
        self: &Rc<Self>,
        request: DeleteChatBoardRequest,
    ) -> Result<ChatBoardCatalog> {
        if !is_chat_board_id(&Value::String(request.board_id.as_str().into())) {
            return Err(validation_error("Chat board is invalid").into());
        }
        let commit = self
            .mutate(
                ChatBoardInvalidationReason::Removed,
                move |store| async move {
                    store
                        .remove(request.board_id, request.expected_revision)
                        .await
                },
            )
            .await?;
        Ok(commit.catalog)
    }

    pub async fn reorder(
        self: &Rc<Self>,
        request: ReorderChatBoardsRequest,
    ) -> Result<ChatBoardCatalog> {
        let ids = request.ordered_board_ids;
        if ids
            .iter()
            .any(|id| !is_chat_board_id(&Value::String(id.as_str().into())))
            || ids.iter().collect::<HashSet<_>>().len() != ids.len()
        {
            return Err(validation_error("Chat board is invalid").into());
        }
        let commit = self
            .mutate(
                ChatBoardInvalidationReason::Reordered,
                move |store| async move { store.reorder(ids, request.expected_revision).await },
            )
            .await?;
        Ok(commit.catalog)
    }

    async fn mutate<T, F, Fut>(
        self: &Rc<Self>,
        reason: ChatBoardInvalidationReason,
        work: F,
    ) -> Result<ChatBoardMutationCommit<T>>
    where
        T: 'static,
        F: FnOnce(Rc<ChatBoardStore>) -> Fut + 'static,
        Fut: Future<Output = Result<ChatBoardMutationCommit<T>>> + 'static,
    {
        let service = self.clone();
        tokio::task::spawn_local(self.tasks.track_future(async move {
            match work(service.store.clone()).await {
                Ok(commit) => {
                    service.emit_invalidation(commit.catalog.revision, reason);
                    Ok(commit)
                }
                Err(error) if error.chat_board_committed_unknown() => {
                    service.emit_invalidation(service.snapshot().revision, reason);
                    Err(ChatBoardDomainError::new(CODE.catalog_save_unknown,
                        "The chat board catalog was saved, but its durability could not be confirmed.",
                        503, false).into())
                }
                Err(error) => Err(error),
            }
        })).await?
    }

    fn emit_invalidation(&self, revision: u64, reason: ChatBoardInvalidationReason) {
        if let Some(listener) = &self.invalidated
            && let Err(error) = listener(ChatBoardsInvalidatedMessage::new(revision, reason))
        {
            self.logger.error(&format!(
                "Chat board invalidation listener failed (revision {revision}, {reason:?}): {error}"
            ));
        }
    }
}
