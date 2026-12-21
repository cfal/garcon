use std::path::{Path, PathBuf};
use std::{error::Error, rc::Rc};

use crate::persistence::{Persistence, WriteGuard};
use garcon_base::{
    json_file_store::{AtomicBytesWriter, JsonFileStore},
    stored_json::parse_stored_json,
};
use garcon_contract::chat_boards::{
    CHAT_BOARD_ERROR_CODES as CODE, CHAT_BOARD_MAX_COUNT, CHAT_BOARDS_FILE_MAX_BYTES, ChatBoard,
    ChatBoardCatalog, ChatBoardId, is_chat_board_id, normalize_chat_board,
    normalize_chat_board_catalog,
};
use garcon_js::json;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::fs;

use crate::error::StoreError;
use crate::revisioned_catalog::{
    CatalogPolicy, RevisionedCatalog, reordered_by_id, serialize_pretty_json_bytes,
};

use super::{
    Result,
    errors::{ChatBoardCatalogCommittedUnknownError, ChatBoardDomainError},
};

const VERSION: u8 = 1;

#[derive(Serialize)]
struct ChatBoardsFile<'a> {
    version: u8,
    #[serde(flatten)]
    catalog: &'a ChatBoardCatalog,
}

pub struct ChatBoardMutationCommit<T> {
    pub result: T,
    pub catalog: ChatBoardCatalog,
}

fn parse_file(value: &Value) -> Result<ChatBoardCatalog> {
    let raw = value
        .as_object()
        .ok_or("chat-boards.json must contain an object")?;
    if raw.get("version").and_then(json::as_number) != Some(f64::from(VERSION))
        || raw
            .keys()
            .any(|key| !matches!(key.as_str(), "version" | "revision" | "boards"))
    {
        return Err("chat-boards.json is invalid".into());
    }
    let catalog = normalize_chat_board_catalog(
        &json!({"revision":value["revision"],"boards":value["boards"]}),
    )
    .ok_or("chat-boards.json contains a non-canonical catalog")?;
    if json::stringify(&serde_json::to_value(&catalog.boards)?) != json::stringify(&value["boards"])
    {
        return Err("chat-boards.json contains a non-canonical catalog".into());
    }
    Ok(catalog)
}

#[derive(Debug, thiserror::Error)]
#[error("Failed to load {}: {cause}", .path.display())]
pub struct LoadChatBoardsError {
    pub(crate) path: PathBuf,
    #[source]
    pub(crate) cause: Box<dyn Error>,
}

fn parse_text(raw: &str) -> Result<ChatBoardCatalog> {
    if raw.len() > CHAT_BOARDS_FILE_MAX_BYTES {
        return Err("chat-boards.json exceeds the maximum file size".into());
    }
    parse_file(parse_stored_json(raw, "chat-boards.json")?.as_value())
}

struct ChatBoardPolicy;

impl CatalogPolicy for ChatBoardPolicy {
    type State = ChatBoardCatalog;

    fn revision(state: &Self::State) -> u64 {
        state.revision
    }

    fn set_revision(state: &mut Self::State, revision: u64) {
        state.revision = revision;
    }

    fn serialize(state: &Self::State) -> Result<Vec<u8>> {
        Ok(serialize_pretty_json_bytes(&ChatBoardsFile {
            version: VERSION,
            catalog: state,
        })?)
    }

    fn byte_limit() -> Option<(usize, fn() -> StoreError)> {
        Some((CHAT_BOARDS_FILE_MAX_BYTES, || {
            validation_error("The chat board catalog would exceed the maximum file size").into()
        }))
    }

    fn unknown_durability_error() -> StoreError {
        ChatBoardDomainError::new(
            CODE.catalog_save_unknown,
            "The chat board catalog has an unconfirmed save; restart the server before further changes.",
            503,
            false,
        )
        .into()
    }

    fn revision_conflict_error(current: &Self::State) -> StoreError {
        let mut error = ChatBoardDomainError::new(
            CODE.revision_conflict,
            "Chat boards changed in another client; review the latest catalog",
            409,
            true,
        );
        error.catalog = Some(current.clone());
        error.into()
    }

    fn revision_exhausted_error() -> StoreError {
        ChatBoardDomainError::new(
            CODE.revision_exhausted,
            "Chat board revision limit reached",
            503,
            false,
        )
        .into()
    }

    fn committed_unknown_error(cause: Box<dyn Error>) -> StoreError {
        ChatBoardCatalogCommittedUnknownError(cause).into()
    }
}

pub struct CatalogRevisionLease<'a> {
    _guard: WriteGuard<'a, ()>,
    catalog: ChatBoardCatalog,
}

impl CatalogRevisionLease<'_> {
    pub fn catalog(&self) -> &ChatBoardCatalog {
        &self.catalog
    }
}

pub struct ChatBoardStore {
    catalog: RevisionedCatalog<ChatBoardPolicy>,
}

impl ChatBoardStore {
    pub async fn open(workspace_dir: impl AsRef<Path>) -> Result<Rc<Self>> {
        Self::open_with_writer(workspace_dir, Rc::new(JsonFileStore::default())).await
    }

    pub(super) async fn open_with_writer(
        workspace_dir: impl AsRef<Path>,
        writer: Rc<dyn AtomicBytesWriter>,
    ) -> Result<Rc<Self>> {
        let path = workspace_dir.as_ref().join("chat-boards.json");
        let catalog = match fs::read(&path).await {
            Ok(bytes) => parse_text(&String::from_utf8_lossy(&bytes)).map_err(|cause| {
                LoadChatBoardsError {
                    path: path.clone(),
                    cause: cause.into(),
                }
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ChatBoardCatalog {
                revision: 0,
                boards: Vec::new(),
            },
            Err(error) => return Err(error.into()),
        };
        Ok(Rc::new(Self {
            catalog: RevisionedCatalog::new(path, catalog, writer),
        }))
    }

    pub async fn drain(&self) {
        self.catalog.drain().await;
    }

    pub fn persistence(&self) -> Persistence {
        self.catalog.persistence()
    }

    pub fn snapshot(&self) -> ChatBoardCatalog {
        self.catalog.with_state(Clone::clone)
    }

    pub async fn acquire_revision(&self, expected: u64) -> Result<CatalogRevisionLease<'_>> {
        let (guard, catalog) = self.catalog.acquire_revision(expected).await?;
        Ok(CatalogRevisionLease {
            _guard: guard,
            catalog,
        })
    }

    pub async fn create_with_generated_id(
        self: &Rc<Self>,
        name: String,
        expected_revision: u64,
        generate: impl FnOnce() -> String + 'static,
    ) -> Result<ChatBoardMutationCommit<ChatBoardId>> {
        self.mutate(expected_revision, move |draft| {
            if draft.boards.len() >= CHAT_BOARD_MAX_COUNT {
                return Err(ChatBoardDomainError::new(
                    CODE.limit_reached,
                    &format!("A maximum of {CHAT_BOARD_MAX_COUNT} chat boards is allowed"),
                    409,
                    false,
                )
                .into());
            }
            let id = generate();
            if !is_chat_board_id(&Value::String(id.clone()))
                || draft.boards.iter().any(|board| board.id.as_str() == id)
            {
                return Err(ChatBoardDomainError::new(
                    CODE.validation_failed,
                    "Generated chat board ID is invalid or already in use",
                    500,
                    false,
                )
                .into());
            }
            let board = normalize_chat_board(&json!({"id":id, "name":name, "columns":[]}))
                .ok_or_else(|| validation_error("Chat board is invalid"))?;
            let created = board.id.clone();
            draft.boards.push(board);
            Ok(created)
        })
        .await
    }

    pub async fn update(
        self: &Rc<Self>,
        board: ChatBoard,
        expected_revision: u64,
    ) -> Result<ChatBoardMutationCommit<()>> {
        self.mutate(expected_revision, move |draft| {
            let current = draft
                .boards
                .iter_mut()
                .find(|candidate| candidate.id == board.id)
                .ok_or_else(not_found)?;
            *current = normalize_chat_board(&serde_json::to_value(board)?)
                .ok_or_else(|| validation_error("Chat board is invalid"))?;
            Ok(())
        })
        .await
    }

    pub async fn remove(
        self: &Rc<Self>,
        id: ChatBoardId,
        expected_revision: u64,
    ) -> Result<ChatBoardMutationCommit<()>> {
        self.mutate(expected_revision, move |draft| {
            let index = draft
                .boards
                .iter()
                .position(|board| board.id == id)
                .ok_or_else(not_found)?;
            draft.boards.remove(index);
            Ok(())
        })
        .await
    }

    pub async fn reorder(
        self: &Rc<Self>,
        ordered_ids: Vec<ChatBoardId>,
        expected_revision: u64,
    ) -> Result<ChatBoardMutationCommit<()>> {
        self.mutate(expected_revision, move |draft| {
            draft.boards = reordered_by_id(&draft.boards, &ordered_ids, |board| &board.id)
                .ok_or_else(|| validation_error("Chat board order is invalid"))?;
            Ok(())
        })
        .await
    }

    async fn mutate<T: 'static>(
        self: &Rc<Self>,
        expected_revision: u64,
        change: impl FnOnce(&mut ChatBoardCatalog) -> Result<T> + 'static,
    ) -> Result<ChatBoardMutationCommit<T>> {
        let commit = self
            .catalog
            .mutate(expected_revision, move |catalog| {
                let result = change(catalog)?;
                if normalize_chat_board_catalog(&serde_json::to_value(&*catalog)?).is_none() {
                    return Err(validation_error("Chat board is invalid").into());
                }
                Ok(result)
            })
            .await?;
        Ok(ChatBoardMutationCommit {
            result: commit.output,
            catalog: (*commit.state).clone(),
        })
    }
}

fn not_found() -> ChatBoardDomainError {
    ChatBoardDomainError::new(CODE.not_found, "Chat board not found", 404, false)
}

pub(super) fn validation_error(message: &str) -> ChatBoardDomainError {
    ChatBoardDomainError::new(CODE.validation_failed, message, 400, false)
}
