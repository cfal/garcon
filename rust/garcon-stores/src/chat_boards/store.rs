//! Ports `server/controller/chat-boards/store.ts`.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
};

use garcon_base::{
    chat_board_error::ChatBoardDomainError,
    event_loop::spawn_started,
    json_file_store::{JsonFileStore, WriteFileError},
    persistence::{Persistence, WriteGuard},
    stored_json::parse_stored_json,
};
use garcon_contract::chat_boards::{
    CHAT_BOARD_ERROR_CODES as CODE, CHAT_BOARD_MAX_COUNT, CHAT_BOARDS_FILE_MAX_BYTES, ChatBoard,
    ChatBoardCatalog, is_chat_board_id, normalize_chat_board, normalize_chat_board_catalog,
};
use garcon_js::{json, path::native};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{fs, sync::Mutex};
use tokio_util::task::TaskTracker;

use super::{Result, errors::ChatBoardCatalogCommittedUnknownError};

const VERSION: u8 = 1;
const MAX_REVISION: u64 = 9_007_199_254_740_991;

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
#[error("Failed to load {path}: {cause}")]
struct LoadChatBoardsError {
    path: String,
    #[source]
    cause: Box<dyn Error>,
}

fn parse_text(raw: &str) -> Result<ChatBoardCatalog> {
    if raw.len() > CHAT_BOARDS_FILE_MAX_BYTES {
        return Err("chat-boards.json exceeds the maximum file size".into());
    }
    parse_file(parse_stored_json(raw, "chat-boards.json")?.as_value())
}

#[async_trait::async_trait(?Send)]
pub(super) trait CatalogWriter {
    async fn write(&self, path: &str, payload: &[u8]) -> Result<()>;
}

#[async_trait::async_trait(?Send)]
impl CatalogWriter for JsonFileStore {
    async fn write(&self, path: &str, payload: &[u8]) -> Result<()> {
        match self.write_file_atomic(path, payload, Some(0o600)).await {
            Ok(()) => Ok(()),
            Err(WriteFileError::Atomic(error)) if error.renamed => {
                Err(ChatBoardCatalogCommittedUnknownError(error.into()).into())
            }
            Err(error) => Err(error.into()),
        }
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
    path: String,
    lock: Mutex<()>,
    persistence: Persistence,
    catalog: RefCell<ChatBoardCatalog>,
    unknown_durability: Cell<bool>,
    tasks: TaskTracker,
    writer: Rc<dyn CatalogWriter>,
}

impl ChatBoardStore {
    pub async fn open(workspace_dir: &str) -> Result<Rc<Self>> {
        Self::open_with_writer(workspace_dir, Rc::new(JsonFileStore::default())).await
    }

    pub(super) async fn open_with_writer(
        workspace_dir: &str,
        writer: Rc<dyn CatalogWriter>,
    ) -> Result<Rc<Self>> {
        let path = native::join(&[workspace_dir, "chat-boards.json"]);
        let catalog = match fs::read(&path).await {
            Ok(bytes) => parse_text(&String::from_utf8_lossy(&bytes)).map_err(|cause| {
                LoadChatBoardsError {
                    path: path.clone(),
                    cause,
                }
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ChatBoardCatalog {
                revision: 0,
                boards: Vec::new(),
            },
            Err(error) => return Err(error.into()),
        };
        Ok(Rc::new(Self {
            path,
            lock: Mutex::new(()),
            persistence: Persistence::default(),
            catalog: RefCell::new(catalog),
            unknown_durability: Cell::new(false),
            tasks: TaskTracker::new(),
            writer,
        }))
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub fn snapshot(&self) -> ChatBoardCatalog {
        self.catalog.borrow().clone()
    }

    pub async fn acquire_revision(&self, expected: u64) -> Result<CatalogRevisionLease<'_>> {
        let guard = self.persistence.lock(&self.lock).await?;
        self.assert_readable(expected)?;
        Ok(CatalogRevisionLease {
            _guard: guard,
            catalog: self.snapshot(),
        })
    }

    pub async fn create_with_generated_id(
        self: &Rc<Self>,
        name: String,
        expected_revision: u64,
        generate: impl FnOnce() -> String + 'static,
    ) -> Result<ChatBoardMutationCommit<String>> {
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
                || draft.boards.iter().any(|board| board.id == id)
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
            draft.boards.push(board);
            Ok(id)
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
        id: String,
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
        ordered_ids: Vec<String>,
        expected_revision: u64,
    ) -> Result<ChatBoardMutationCommit<()>> {
        self.mutate(expected_revision, move |draft| {
            draft.boards = reordered(&draft.boards, &ordered_ids)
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
        let store = self.clone();
        spawn_started(self.tasks.track_future(async move {
            let _guard = store.persistence.lock(&store.lock).await?;
            store.assert_readable(expected_revision)?;
            let mut catalog = store.snapshot();
            if catalog.revision == MAX_REVISION {
                return Err(ChatBoardDomainError::new(
                    CODE.revision_exhausted,
                    "Chat board revision limit reached",
                    503,
                    false,
                )
                .into());
            }
            let result = change(&mut catalog)?;
            if normalize_chat_board_catalog(&serde_json::to_value(&catalog)?).is_none() {
                return Err(validation_error("Chat board is invalid").into());
            }
            catalog.revision += 1;
            let mut payload = serde_json::to_vec_pretty(&ChatBoardsFile {
                version: VERSION,
                catalog: &catalog,
            })?;
            payload.push(b'\n');
            if payload.len() > CHAT_BOARDS_FILE_MAX_BYTES {
                return Err(validation_error(
                    "The chat board catalog would exceed the maximum file size",
                )
                .into());
            }
            if let Err(error) = store.writer.write(&store.path, &payload).await {
                if error.is::<ChatBoardCatalogCommittedUnknownError>() {
                    *store.catalog.borrow_mut() = catalog;
                    store.unknown_durability.set(true);
                }
                return Err(error);
            }
            *store.catalog.borrow_mut() = catalog.clone();
            Ok(ChatBoardMutationCommit { result, catalog })
        }))
        .await?
    }

    fn assert_readable(&self, expected_revision: u64) -> Result<()> {
        if self.unknown_durability.get() {
            return Err(ChatBoardDomainError::new(CODE.catalog_save_unknown,
                "The chat board catalog has an unconfirmed save; restart the server before further changes.", 503, false).into());
        }
        if self.catalog.borrow().revision != expected_revision {
            let mut error = ChatBoardDomainError::new(
                CODE.revision_conflict,
                "Chat boards changed in another client; review the latest catalog",
                409,
                true,
            );
            error.catalog = Some(self.snapshot());
            return Err(error.into());
        }
        Ok(())
    }
}

fn reordered(boards: &[ChatBoard], ids: &[String]) -> Option<Vec<ChatBoard>> {
    if ids.len() != boards.len() || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return None;
    }
    let by_id: HashMap<_, _> = boards.iter().map(|board| (&board.id, board)).collect();
    ids.iter()
        .map(|id| by_id.get(id).map(|board| (*board).clone()))
        .collect()
}

fn not_found() -> ChatBoardDomainError {
    ChatBoardDomainError::new(CODE.not_found, "Chat board not found", 404, false)
}

pub(super) fn validation_error(message: &str) -> ChatBoardDomainError {
    ChatBoardDomainError::new(CODE.validation_failed, message, 400, false)
}
