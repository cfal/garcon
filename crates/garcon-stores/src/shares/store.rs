use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_base::{
    KeyedLock,
    domain_error::DomainError,
    event_loop::microtask_hop,
    json_file_store::{JsonFileStore, JsonWriteOptions, WriteFileError},
    log::{Logger, ScopedLogger, create_logger},
    stored_json::parse_stored_json,
    task_worker::TaskWorkerResult,
};
use garcon_contract::{error_codes::ErrorCode, share_types::SharedChatOrigin};
use garcon_js::{
    clock::{Clock, SystemClock},
    utf16,
};
use garcon_ledger::codec::StoredLedgerRow;
use indexmap::IndexMap;
use serde::Serialize;
use tokio::{fs, io::AsyncReadExt};
use tokio_util::sync::CancellationToken;

use super::snapshot::{HEADER_READ_BYTES, count};
use super::*;

const VERSION: u64 = 2;
const PRIVATE_JSON: JsonWriteOptions = JsonWriteOptions {
    mode: Some(0o600),
    trailing_newline: None,
};

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

pub struct SharePublication {
    pub chat_id: String,
    pub title: String,
    pub agent_id: String,
    pub model: String,
    pub project_path: String,
    pub shared_at: String,
    pub origin: Option<SharedChatOrigin>,
    pub content_start_ordinal: u64,
}

impl SharePublication {
    fn header(self, token: String) -> ShareSnapshotHeader {
        ShareSnapshotHeader {
            entry: ShareIndexEntry {
                share_token: token,
                chat_id: self.chat_id,
                title: self.title,
                agent_id: self.agent_id,
                model: self.model,
                project_path: self.project_path,
                shared_at: self.shared_at,
            },
            origin: self.origin,
            message_count: 0,
            frozen_message_count: None,
        }
    }
}

pub type SelectShareMessageRange = dyn Fn(&ShareSnapshotHeader) -> Range<u64>;

pub struct ShareStoreOptions {
    pub rendering: Rc<dyn ShareRendering>,
    pub clock: Rc<dyn Clock>,
    pub cache_limit: usize,
    pub cache_bytes: usize,
    pub cache_ttl_ms: i64,
}

impl ShareStoreOptions {
    pub fn new(rendering: Rc<dyn ShareRendering>) -> Self {
        Self {
            rendering,
            clock: Rc::new(SystemClock),
            cache_limit: 50,
            cache_bytes: 16 * 1024 * 1024,
            cache_ttl_ms: 10 * 60 * 1000,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredEntry {
    #[serde(flatten)]
    entry: ShareIndexEntry,
    artifact_revision: u64,
}

type ShareIndex = IndexMap<String, StoredEntry>;

#[derive(Serialize)]
struct IndexFile<'a> {
    version: u64,
    shares: &'a ShareIndex,
}

struct Cached {
    shared: Arc<SharedChatMessages>,
    bytes: usize,
    last_access: i64,
}

#[derive(Default)]
struct State {
    shares: Option<ShareIndex>,
    chats: HashMap<String, String>,
    cache: IndexMap<String, Cached>,
    durability_unknown: bool,
}

impl State {
    fn index(&mut self, shares: ShareIndex) {
        self.chats = shares
            .iter()
            .map(|(token, share)| (share.entry.chat_id.clone(), token.clone()))
            .collect();
        self.shares = Some(shares);
    }

    fn available(&self) -> TaskWorkerResult<()> {
        if self.durability_unknown {
            return Err(DomainError::new(ErrorCode::SHARE_STORAGE_UNAVAILABLE, "Share index durability is unknown. Restart the controller before accessing shares.", 503, false).into());
        }
        Ok(())
    }
}

pub struct ShareStore {
    root: PathBuf,
    options: ShareStoreOptions,
    files: JsonFileStore,
    logger: ScopedLogger,
    state: RefCell<State>,
    chat_locks: KeyedLock,
    index_lock: KeyedLock,
    persistence: garcon_base::persistence::Persistence,
}

impl ShareStore {
    pub fn new(root: impl Into<PathBuf>, options: ShareStoreOptions) -> Self {
        Self {
            root: root.into(),
            options,
            files: JsonFileStore::default(),
            logger: create_logger("chats:share-store"),
            state: RefCell::default(),
            chat_locks: KeyedLock::new(),
            index_lock: KeyedLock::new(),
            persistence: Default::default(),
        }
    }

    pub fn persistence(&self) -> garcon_base::persistence::Persistence {
        self.persistence.clone()
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("shared-chats.json")
    }

    fn artifact(&self, token: &str, extension: &str) -> PathBuf {
        debug_assert!(is_valid_share_token(token));
        self.root
            .join("shares")
            .join(format!("{token}.{extension}"))
    }

    pub async fn init(&self) -> TaskWorkerResult<()> {
        if self.state.borrow().shares.is_some() {
            return Ok(());
        }
        let directory = self.root.join("shares");
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&directory).await?;
        self.repair_permissions(&directory, 0o700, "shares directory")
            .await;
        let path = self.index_path();
        let parsed = match fs::read(&path).await {
            Ok(raw) => {
                self.repair_permissions(&path, 0o600, "shared-chats.json")
                    .await;
                parse_stored_json(&String::from_utf8_lossy(&raw), "shared-chats.json")
                    .inspect_err(|error| {
                        self.logger.warn(&format!(
                            "share-store: failed to read shared-chats.json: {error}"
                        ))
                    })
                    .ok()
            }
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    self.logger.warn(&format!(
                        "share-store: failed to read shared-chats.json: {error}"
                    ));
                }
                None
            }
        };
        let mut index = ShareIndex::new();
        if let Some(parsed) = parsed.as_ref()
            && let Some(shares) = parsed["shares"].as_object()
        {
            if count(&parsed["version"]) == Some(VERSION) {
                for (token, raw) in shares {
                    if let Some(entry) = normalize_share_index_entry(token, raw) {
                        index.insert(
                            entry.share_token.clone(),
                            StoredEntry {
                                entry,
                                artifact_revision: count(&raw["artifactRevision"])
                                    .filter(|&n| n > 0)
                                    .unwrap_or(1),
                            },
                        );
                    }
                }
            } else {
                for (token, raw) in shares {
                    let Some(snapshot) = decode_legacy_share_snapshot(token, raw) else {
                        continue;
                    };
                    // INFALLIBLE: decoding succeeded using the same index normalizer.
                    let entry = normalize_share_index_entry(token, raw)
                        .expect("legacy snapshot checked its entry");
                    self.files
                        .write_json_file_atomic(
                            path_str(&self.artifact(&entry.share_token, "json"))?,
                            &snapshot,
                            PRIVATE_JSON,
                        )
                        .await?;
                    index.insert(
                        entry.share_token.clone(),
                        StoredEntry {
                            entry,
                            artifact_revision: 1,
                        },
                    );
                }
                self.write_index(&index).await?;
            }
        }
        self.state.borrow_mut().index(index);
        Ok(())
    }

    async fn repair_permissions(&self, path: &Path, mode: u32, description: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let Ok(_write) = self.persistence.enter() else {
                return;
            };
            if let Err(error) =
                fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await
            {
                self.logger.warn(&format!(
                    "share-store: failed to repair {description} permissions: {error}"
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = (path, mode, description);
    }

    async fn write_index(&self, shares: &ShareIndex) -> Result<(), WriteFileError> {
        self.files
            .write_json_file_atomic(
                path_str(&self.index_path())?,
                &IndexFile {
                    version: VERSION,
                    shares,
                },
                PRIVATE_JSON,
            )
            .await
    }

    async fn commit(&self, change: impl FnOnce(&mut ShareIndex)) -> TaskWorkerResult<()> {
        self.index_lock
            .run_exclusive(
                "index",
                || async {
                    let mut candidate = {
                        let state = self.state.borrow();
                        state.available()?;
                        state
                            .shares
                            .as_ref()
                            .ok_or("ShareStore not initialized")?
                            .clone()
                    };
                    change(&mut candidate);
                    if let Err(error) = self.write_index(&candidate).await {
                        if matches!(&error, WriteFileError::Atomic(error) if error.renamed) {
                            let mut state = self.state.borrow_mut();
                            state.durability_unknown = true;
                            state.cache.clear();
                        }
                        return Err(error.into());
                    }
                    self.state.borrow_mut().index(candidate);
                    Ok(())
                },
                None,
            )
            .await?
    }

    pub async fn publish(
        &self,
        chat_id: &str,
        publication: SharePublication,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<ShareIndexEntry> {
        {
            let state = self.state.borrow();
            state.available()?;
            if state.shares.is_none() {
                return Err("ShareStore not initialized".into());
            }
        }
        self.persistence
            .run_preflight(
                &self.chat_locks,
                chat_id,
                || async {
                    self.state.borrow().available()?;
                    let existing = self.state.borrow().chats.get(chat_id).cloned();
                    let token = match existing {
                        Some(token) => token,
                        None => new_token()?,
                    };
                    let start = publication.content_start_ordinal;
                    let rendered = self
                        .options
                        .rendering
                        .render_share_snapshot(
                            publication.header(token.clone()),
                            start,
                            rows,
                            signal,
                        )
                        .await?;
                    self.state.borrow().available()?;
                    let _write = self.persistence.enter()?;
                    self.write_rendered(&token, &rendered).await?;
                    let entry = rendered.header.entry;
                    self.state.borrow_mut().cache.shift_remove(&token);
                    self.commit(|index| {
                        index.insert(
                            token,
                            StoredEntry {
                                entry: entry.clone(),
                                artifact_revision: SHARE_ARTIFACT_REVISION,
                            },
                        );
                    })
                    .await?;
                    Ok(entry)
                },
                signal,
            )
            .await?
    }

    pub fn get_entry_by_chat_id(&self, chat_id: &str) -> TaskWorkerResult<Option<ShareIndexEntry>> {
        let state = self.state.borrow();
        state.available()?;
        Ok(state
            .chats
            .get(chat_id)
            .and_then(|token| state.shares.as_ref()?.get(token))
            .map(|share| share.entry.clone()))
    }

    fn share_entry(&self, token: &str) -> TaskWorkerResult<Option<StoredEntry>> {
        let state = self.state.borrow();
        state.available()?;
        Ok(state
            .shares
            .as_ref()
            .and_then(|index| {
                is_valid_share_token(token)
                    .then(|| index.get(token))
                    .flatten()
            })
            .cloned())
    }

    pub async fn get_header(&self, token: &str) -> TaskWorkerResult<Option<ShareSnapshotHeader>> {
        if self.current_share(token).await?.is_none() {
            return Ok(None);
        }
        if let Some(cached) = self.cached(token) {
            return Ok(Some(cached.header.clone()));
        }
        let path = self.artifact(token, "ndjson");
        let mut bytes = Vec::with_capacity(HEADER_READ_BYTES);
        if let Some(file) = missing(fs::File::open(&path).await)? {
            file.take(HEADER_READ_BYTES as u64)
                .read_to_end(&mut bytes)
                .await?;
        }
        self.state.borrow().available()?;
        let line = bytes.split(|&b| b == b'\n').next().unwrap_or_default();
        if let Some(header) = decode_share_snapshot_header(token, &String::from_utf8_lossy(line)) {
            return Ok(Some(header));
        }
        Ok(self
            .get_messages(token, None)
            .await?
            .map(|share| share.header.clone()))
    }

    pub async fn get_messages(
        &self,
        token: &str,
        select: Option<&SelectShareMessageRange>,
    ) -> TaskWorkerResult<Option<Arc<SharedChatMessages>>> {
        let Some(entry) = self.current_share(token).await? else {
            return Ok(None);
        };
        if let Some(cached) = self.cached(token) {
            return Ok(Some(select_messages(cached, select)));
        }
        self.persistence
            .run_preflight(
                &self.chat_locks,
                &entry.entry.chat_id,
                || async {
                    if !self
                        .share_entry(token)?
                        .is_some_and(|e| e.entry.chat_id == entry.entry.chat_id)
                    {
                        return Ok(None);
                    }
                    if let Some(cached) = self.cached(token) {
                        return Ok(Some(select_messages(cached, select)));
                    }
                    let path = self.artifact(token, "ndjson");
                    if let Some(select) = select {
                        let Some(page) =
                            missing(read_share_snapshot_range(&path, token, select).await)?
                        else {
                            return Ok(None);
                        };
                        self.repair_permissions(&path, 0o600, "share snapshot")
                            .await;
                        self.state.borrow().available()?;
                        return Ok(page.map(Arc::new));
                    }
                    let Some(raw) = missing(fs::read(&path).await)? else {
                        return Ok(None);
                    };
                    self.repair_permissions(&path, 0o600, "share snapshot")
                        .await;
                    let file_token = token.to_owned();
                    let loaded = tokio::task::spawn_blocking(move || {
                        let shared =
                            decode_share_snapshot(&file_token, &String::from_utf8_lossy(&raw))?;
                        let bytes = 2 * serde_json::to_string(&shared.header)
                            .map_or(0, |s| utf16::len(&s))
                            + shared
                                .messages
                                .iter()
                                .map(|line| 2 * utf16::len(line) + 32)
                                .sum::<usize>();
                        Some((shared, bytes))
                    })
                    .await?;
                    self.state.borrow().available()?;
                    let Some((shared, bytes)) = loaded else {
                        self.logger
                            .warn("share-store: share snapshot is unreadable");
                        return Ok(None);
                    };
                    Ok(Some(self.cache(token.to_owned(), Arc::new(shared), bytes)))
                },
                None,
            )
            .await?
    }

    pub async fn get_text_path(&self, token: &str) -> TaskWorkerResult<Option<PathBuf>> {
        if self.current_share(token).await?.is_none() {
            return Ok(None);
        }
        let path = self.artifact(token, "txt");
        Ok(fs::try_exists(&path).await?.then_some(path))
    }

    pub async fn revoke_share_by_chat_id(&self, chat_id: &str) -> TaskWorkerResult<bool> {
        self.state.borrow().available()?;
        self.persistence
            .run_exclusive(&self.chat_locks, chat_id, || async {
                self.state.borrow().available()?;
                let token = self.state.borrow().chats.get(chat_id).cloned();
                let Some(token) = token else {
                    // The original awaits even an empty revocation before releasing the chat lock.
                    microtask_hop().await;
                    return Ok(false);
                };
                self.commit(|index| {
                    index.shift_remove(&token);
                })
                .await?;
                self.state.borrow_mut().cache.shift_remove(&token);
                for ext in ["ndjson", "txt", "json"] {
                    missing(fs::remove_file(self.artifact(&token, ext)).await)?;
                }
                Ok(true)
            })
            .await?
    }

    async fn current_share(&self, token: &str) -> TaskWorkerResult<Option<StoredEntry>> {
        let Some(entry) = self.share_entry(token)? else {
            return Ok(None);
        };
        if entry.artifact_revision == SHARE_ARTIFACT_REVISION {
            return Ok(Some(entry));
        }
        self.persistence
            .run_preflight(
                &self.chat_locks,
                &entry.entry.chat_id,
                || async {
                    let Some(current) = self
                        .share_entry(token)?
                        .filter(|e| e.entry.chat_id == entry.entry.chat_id)
                    else {
                        return Ok(None);
                    };
                    if current.artifact_revision == SHARE_ARTIFACT_REVISION {
                        return Ok(Some(current));
                    }
                    let mut stored = None;
                    for (format, ext) in [
                        (ShareSnapshotFormat::Lines, "ndjson"),
                        (ShareSnapshotFormat::Document, "json"),
                    ] {
                        let path = self.artifact(token, ext);
                        if fs::try_exists(&path).await? {
                            stored = Some((format, path));
                            break;
                        }
                    }
                    self.state.borrow().available()?;
                    let Some((format, path)) = stored else {
                        let _write = self.persistence.enter()?;
                        self.commit(|index| {
                            index.shift_remove(token);
                        })
                        .await?;
                        return Ok(None);
                    };
                    let rendered = self
                        .options
                        .rendering
                        .upgrade_share_snapshot(token.into(), format, path)
                        .await?;
                    self.state.borrow().available()?;
                    let Some(rendered) = rendered else {
                        self.logger
                            .warn("share-store: a stored share snapshot is unreadable");
                        return Ok(None);
                    };
                    let _write = self.persistence.enter()?;
                    self.write_rendered(token, &rendered).await?;
                    self.state.borrow_mut().cache.shift_remove(token);
                    let upgraded = StoredEntry {
                        entry: rendered.header.entry,
                        artifact_revision: SHARE_ARTIFACT_REVISION,
                    };
                    self.commit(|index| {
                        index.insert(token.into(), upgraded.clone());
                    })
                    .await?;
                    Ok(Some(upgraded))
                },
                None,
            )
            .await?
    }

    async fn write_rendered(
        &self,
        token: &str,
        rendered: &RenderedShareSnapshot,
    ) -> TaskWorkerResult<()> {
        self.files
            .write_file_atomic(
                path_str(&self.artifact(token, "txt"))?,
                &rendered.text,
                Some(0o600),
            )
            .await?;
        self.files
            .write_file_atomic(
                path_str(&self.artifact(token, "ndjson"))?,
                &rendered.snapshot,
                Some(0o600),
            )
            .await?;
        missing(fs::remove_file(self.artifact(token, "json")).await)?;
        Ok(())
    }

    fn cached(&self, token: &str) -> Option<Arc<SharedChatMessages>> {
        let now = self.options.clock.now_ms();
        let mut state = self.state.borrow_mut();
        if let Some(entry) = state.cache.get_mut(token)
            && now - entry.last_access <= self.options.cache_ttl_ms
        {
            entry.last_access = now;
            return Some(entry.shared.clone());
        }
        state.cache.shift_remove(token);
        None
    }

    fn cache(
        &self,
        token: String,
        shared: Arc<SharedChatMessages>,
        bytes: usize,
    ) -> Arc<SharedChatMessages> {
        let now = self.options.clock.now_ms();
        if bytes > self.options.cache_bytes {
            return shared;
        }
        let mut state = self.state.borrow_mut();
        state.cache.insert(
            token,
            Cached {
                shared: shared.clone(),
                bytes,
                last_access: now,
            },
        );
        state
            .cache
            .retain(|_, cached| now - cached.last_access <= self.options.cache_ttl_ms);
        let mut total: usize = state.cache.values().map(|entry| entry.bytes).sum();
        let mut entries = state
            .cache
            .iter()
            .map(|(token, entry)| (token.clone(), entry.last_access))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, access)| *access);
        for (token, _) in entries {
            if state.cache.len() <= self.options.cache_limit && total <= self.options.cache_bytes {
                break;
            }
            if let Some(evicted) = state.cache.shift_remove(&token) {
                total -= evicted.bytes;
            }
        }
        shared
    }
}

fn select_messages(
    shared: Arc<SharedChatMessages>,
    select: Option<&SelectShareMessageRange>,
) -> Arc<SharedChatMessages> {
    let Some(select) = select else {
        return shared;
    };
    let range = select(&shared.header);
    let length = shared.messages.len() as u64;
    let end = range.end.min(length);
    let start = range.start.min(end);
    Arc::new(SharedChatMessages {
        header: shared.header.clone(),
        messages: shared.messages[start as usize..end as usize].to_vec(),
    })
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn missing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn path_str(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Share storage path is not UTF-8",
        )
    })
}
