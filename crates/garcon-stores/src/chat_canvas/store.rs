//! Ports `legacy/server/controller/chat-canvas/store.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::persistence::{DetachedWrites, Persistence};
use garcon_base::{
    errors::{DiagnosticError, ErrorInput, ErrorMetadata, has_node_error_code},
    json_file_store::{JsonFileStore, JsonWriteOptions, sync_directory},
    keyed_lock::KeyedLock,
};
use garcon_contract::chat_canvas::{
    CANVAS_MAX_COUNT, CanvasContent, CanvasListResponse, ChatCanvas, canvas_summary, is_canvas_id,
    parse_chat_canvas,
};
use garcon_js::{
    Clock,
    clock::{InvalidTimeValue, to_iso_string},
    collation::Collation,
    date_parse::date_parse,
    json,
    path::native,
};
use serde_json::Value;
use tokio::fs;

use crate::revisioned_catalog::MAX_REVISION;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct CanvasError {
    pub code: &'static str,
    pub message: String,
    pub status: u16,
}

impl CanvasError {
    pub fn new(code: &'static str, message: impl Into<String>, status: u16) -> Self {
        Self {
            code,
            message: message.into(),
            status,
        }
    }
}

impl DiagnosticError for CanvasError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "CanvasError",
            code: Some(self.code),
        }
    }
}

pub struct CanvasStore {
    directory: String,
    clock: Rc<dyn Clock>,
    lock: KeyedLock,
    persistence: Persistence,
    tasks: DetachedWrites,
}

impl CanvasStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub fn new(workspace_dir: &str, clock: Rc<dyn Clock>) -> Rc<Self> {
        Rc::new(Self {
            directory: native::join(&[workspace_dir, "chat-canvases"]),
            clock,
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            tasks: DetachedWrites::new(),
        })
    }

    pub async fn drain(&self) {
        self.tasks.drain().await;
    }

    pub async fn list(&self) -> Result<CanvasListResponse> {
        self.list_with(async |path| fs::read(path).await).await
    }

    async fn list_with(
        &self,
        read: impl AsyncFn(String) -> std::io::Result<Vec<u8>>,
    ) -> Result<CanvasListResponse> {
        let mut catalog = CanvasListResponse {
            canvases: Vec::new(),
            unavailable_ids: Vec::new(),
        };
        let mut directory = match fs::read_dir(&self.directory).await {
            Ok(directory) => directory,
            Err(error) if has_node_error_code(ErrorInput::Error(&error), "ENOENT") => {
                return Ok(catalog);
            }
            Err(error) => return Err(error.into()),
        };
        let mut ids = Vec::new();
        while let Some(entry) = directory.next_entry().await? {
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json"))
                && is_canvas_id(&Value::String(id.into()))
            {
                ids.push(id.to_owned());
            }
        }
        for id in ids {
            match self.get_with(&id, &read).await {
                Ok(canvas) => catalog.canvases.push(canvas_summary(&canvas)),
                Err(error) if is_not_found(error.as_ref()) => continue,
                Err(error)
                    if error
                        .downcast_ref::<CanvasError>()
                        .is_some_and(|error| error.code == "CANVAS_CORRUPT") =>
                {
                    catalog.unavailable_ids.push(id)
                }
                Err(error) => return Err(error),
            }
        }
        let compare = Collation::english();
        catalog.canvases.sort_by(|left, right| {
            compare
                .compare(&right.updated_at, &left.updated_at)
                .then_with(|| compare.compare(&left.id, &right.id))
        });
        // Canvas IDs are ASCII, so this is also UTF-16 code-unit order.
        catalog.unavailable_ids.sort();
        Ok(catalog)
    }

    pub async fn get(&self, id: &str) -> Result<ChatCanvas> {
        self.get_with(id, &async |path| fs::read(path).await).await
    }

    async fn get_with(
        &self,
        id: &str,
        read: &impl AsyncFn(String) -> std::io::Result<Vec<u8>>,
    ) -> Result<ChatCanvas> {
        let path = self.path(id)?;
        let raw = match read(path).await {
            Ok(raw) => raw,
            Err(error) => {
                let input = ErrorInput::Error(&error);
                if has_node_error_code(input, "ENOENT") {
                    return Err(
                        CanvasError::new("CANVAS_NOT_FOUND", "Canvas not found", 404).into(),
                    );
                }
                if ["EACCES", "EPERM", "EISDIR", "ELOOP"]
                    .iter()
                    .any(|code| has_node_error_code(input, code))
                {
                    return Err(unreadable_canvas().into());
                }
                return Err(error.into());
            }
        };
        let parsed =
            json::parse(&String::from_utf8_lossy(&raw)).map_err(|_| unreadable_canvas())?;
        let canvas = parse_chat_canvas(&parsed).map_err(|_| unreadable_canvas())?;
        if canvas.id != id {
            return Err(unreadable_canvas().into());
        }
        Ok(canvas)
    }

    pub async fn create(self: &Rc<Self>, id: String, content: CanvasContent) -> Result<ChatCanvas> {
        let path = self.path(&id)?;
        let store = self.clone();
        let key = format!("canvas:{id}");
        self.tasks
            .run(async move {
                store
                    .persistence
                    .run_exclusive(&store.lock, "catalog", || async {
                        store
                            .persistence
                            .run_exclusive(&store.lock, &key, || async {
                                match store.get(&id).await {
                                    Ok(existing) if existing.content == content => {
                                        sync_directory(&store.directory).await?;
                                        return Ok(existing);
                                    }
                                    Ok(_) => {
                                        return Err(CanvasError::new(
                                            "CANVAS_EXISTS",
                                            "A canvas with this ID already exists",
                                            409,
                                        )
                                        .into());
                                    }
                                    Err(error) if is_not_found(error.as_ref()) => {}
                                    Err(error) => return Err(error),
                                }
                                let catalog = store.list().await?;
                                if catalog.canvases.len() + catalog.unavailable_ids.len()
                                    >= CANVAS_MAX_COUNT
                                {
                                    return Err(CanvasError::new(
                                        "CANVAS_LIMIT",
                                        format!(
                                            "A maximum of {CANVAS_MAX_COUNT} canvases is allowed"
                                        ),
                                        409,
                                    )
                                    .into());
                                }
                                let canvas = ChatCanvas {
                                    version: 1,
                                    id,
                                    revision: 1,
                                    updated_at: to_iso_string(store.clock.now_ms())?,
                                    content,
                                };
                                write(&path, &canvas).await?;
                                Ok(canvas)
                            })
                            .await?
                    })
                    .await?
            })
            .await
    }

    pub async fn update(
        self: &Rc<Self>,
        id: String,
        expected_revision: u64,
        content: CanvasContent,
    ) -> Result<ChatCanvas> {
        let store = self.clone();
        let key = format!("canvas:{id}");
        self.tasks
            .run(async move {
                store
                    .persistence
                    .run_exclusive(&store.lock, &key, || async {
                        let current = store.get(&id).await?;
                        // Repeating an identical update confirms durability before checking the revision.
                        if current.content == content {
                            sync_directory(&store.directory).await?;
                            return Ok(current);
                        }
                        assert_revision(&current, expected_revision)?;
                        if current.revision == MAX_REVISION {
                            return Err(CanvasError::new(
                                "CANVAS_REVISION_EXHAUSTED",
                                "Canvas revision limit reached",
                                409,
                            )
                            .into());
                        }
                        let previous = date_parse(&current.updated_at).ok_or(InvalidTimeValue)?;
                        let canvas = ChatCanvas {
                            revision: current.revision + 1,
                            updated_at: to_iso_string(store.clock.now_ms().max(previous + 1))?,
                            content,
                            ..current
                        };
                        write(&store.path(&id)?, &canvas).await?;
                        Ok(canvas)
                    })
                    .await?
            })
            .await
    }

    pub async fn remove(self: &Rc<Self>, id: String, expected_revision: u64) -> Result<()> {
        let store = self.clone();
        let key = format!("canvas:{id}");
        self.tasks
            .run(async move {
                store
                    .persistence
                    .run_exclusive(&store.lock, &key, || async {
                        let current = match store.get(&id).await {
                            Ok(current) => current,
                            Err(error) if is_not_found(error.as_ref()) => {
                                if let Err(sync) = sync_directory(&store.directory).await
                                    && !has_node_error_code(ErrorInput::Error(&sync), "ENOENT")
                                {
                                    return Err(sync.into());
                                }
                                return Err(error);
                            }
                            Err(error) => return Err(error),
                        };
                        assert_revision(&current, expected_revision)?;
                        fs::remove_file(store.path(&id)?).await?;
                        sync_directory(&store.directory).await?;
                        Ok(())
                    })
                    .await?
            })
            .await
    }

    fn path(&self, id: &str) -> Result<String> {
        if !is_canvas_id(&Value::String(id.into())) {
            return Err(CanvasError::new("CANVAS_INVALID", "Invalid canvas ID", 400).into());
        }
        Ok(native::join(&[&self.directory, &format!("{id}.json")]))
    }
}

fn is_not_found(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<CanvasError>()
        .is_some_and(|error| error.status == 404)
}

fn unreadable_canvas() -> CanvasError {
    CanvasError::new(
        "CANVAS_CORRUPT",
        "Canvas data could not be read. Restore it from a backup.",
        500,
    )
}

fn assert_revision(canvas: &ChatCanvas, expected: u64) -> Result<()> {
    if canvas.revision == expected {
        return Ok(());
    }
    Err(CanvasError::new("CANVAS_CONFLICT", "This canvas changed in another client. Load the latest version or save your work as a copy.", 409).into())
}

async fn write(path: &str, canvas: &ChatCanvas) -> Result<()> {
    JsonFileStore::default()
        .write_json_file_atomic(
            path,
            canvas,
            JsonWriteOptions {
                mode: Some(0o600),
                ..JsonWriteOptions::default()
            },
        )
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
