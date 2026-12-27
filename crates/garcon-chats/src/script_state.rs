use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    rc::Rc,
};

use garcon_base::{
    json_file_store::{FileAccess, JsonFileStore, WriteFileError},
    keyed_lock::KeyedLock,
};
use garcon_contract::{
    script::{SCRIPT_MAX_VALUE_BYTES, ScriptObject, object_depth_is_valid, script_fits_encoded},
    script_result::ScriptChatDataStatus,
};
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerKey, LedgerPin, TranscriptLedgerStore},
};
use garcon_stores::persistence::DetachedWrites;
use serde::{Deserialize, Deserializer, Serialize, de};
use tokio_util::sync::CancellationToken;

const VERSION: u32 = 1;
const MAX_FILE_BYTES: usize = SCRIPT_MAX_VALUE_BYTES + 128;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStateSnapshot {
    version: u32,
    pub revision: u64,
    #[serde(deserialize_with = "read_dictionary")]
    pub data: ScriptObject,
}

fn read_dictionary<'de, D: Deserializer<'de>>(decoder: D) -> Result<ScriptObject, D::Error> {
    struct Dictionary;

    impl<'de> de::Visitor<'de> for Dictionary {
        type Value = ScriptObject;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a script state dictionary")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut fields = ScriptObject::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(de::Error::custom("duplicate state key"));
                }
            }
            Ok(fields)
        }
    }

    decoder.deserialize_map(Dictionary)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScriptStateError {
    #[error("Cannot access the original chat's script state.")]
    Unavailable,
    #[error("The saved script state is invalid.")]
    Corrupt,
    #[error("The proposed script state is invalid or too large.")]
    Invalid,
    #[error("The saved script state changed. The proposed update was discarded.")]
    Conflict,
    #[error("The script state update was cancelled.")]
    Cancelled,
    #[error("Could not save the proposed script state.")]
    WriteFailed,
    #[error("The script state write may have committed.")]
    Unknown,
}

impl ScriptStateError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "CHAT_DATA_UNAVAILABLE",
            Self::Corrupt => "CHAT_DATA_CORRUPT",
            Self::Invalid => "INVALID_CHAT_DATA",
            Self::Conflict => "CHAT_DATA_CONFLICT",
            Self::Cancelled => "CANCELLED",
            Self::WriteFailed => "CHAT_DATA_WRITE_FAILED",
            Self::Unknown => "CHAT_DATA_WRITE_UNKNOWN",
        }
    }

    pub fn chat_data_status(self) -> ScriptChatDataStatus {
        match self {
            Self::Unknown => ScriptChatDataStatus::Unknown,
            Self::Conflict => ScriptChatDataStatus::Conflict,
            _ => ScriptChatDataStatus::Discarded,
        }
    }
}

pub struct ScriptStateStore {
    ledger: Rc<TranscriptLedgerStore>,
    files: JsonFileStore,
    lock: KeyedLock,
    tasks: DetachedWrites,
    shutdown: CancellationToken,
}

struct Update {
    expected: ScriptStateSnapshot,
    data: ScriptObject,
    guard: Rc<dyn Fn() -> bool>,
}

impl ScriptStateStore {
    pub fn new(ledger: Rc<TranscriptLedgerStore>) -> Rc<Self> {
        Rc::new(Self {
            ledger,
            files: JsonFileStore::default(),
            lock: KeyedLock::new(),
            tasks: DetachedWrites::new(),
            shutdown: CancellationToken::new(),
        })
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
        self.tasks.close();
    }

    pub async fn drain(&self) {
        self.shutdown();
        self.tasks.wait().await;
    }

    pub async fn load(
        self: &Rc<Self>,
        key: &LedgerKey,
        view: &TranscriptViewId,
    ) -> Result<ScriptStateSnapshot, ScriptStateError> {
        self.access(key, view, None).await
    }

    pub async fn commit(
        self: &Rc<Self>,
        key: &LedgerKey,
        view: &TranscriptViewId,
        snapshot: &ScriptStateSnapshot,
        data: ScriptObject,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<ScriptChatDataStatus, ScriptStateError> {
        if !object_depth_is_valid(&data) || !script_fits_encoded(&data, SCRIPT_MAX_VALUE_BYTES) {
            return Err(ScriptStateError::Invalid);
        }
        let update = Update {
            expected: snapshot.clone(),
            data,
            guard,
        };
        let saved = self.access(key, view, Some(update)).await?;
        Ok(if saved.revision == snapshot.revision {
            ScriptChatDataStatus::Unchanged
        } else {
            ScriptChatDataStatus::Committed
        })
    }

    async fn access(
        self: &Rc<Self>,
        key: &LedgerKey,
        view: &TranscriptViewId,
        update: Option<Update>,
    ) -> Result<ScriptStateSnapshot, ScriptStateError> {
        if self.tasks.is_closed() {
            return Err(ScriptStateError::Cancelled);
        }
        let owner = self.clone();
        let key = key.clone();
        let view = view.clone();
        let signal = self.shutdown.child_token();
        let _cancel = signal.clone().drop_guard();
        let failure = if update.is_some() {
            ScriptStateError::Unknown
        } else {
            ScriptStateError::Unavailable
        };
        self.tasks
            .spawn_local(async move {
                owner
                    .lock
                    .run_exclusive(
                        key.chat_id(),
                        || async { owner.access_locked(&key, &view, update, &signal).await },
                        Some(&signal),
                    )
                    .await
                    .map_err(|_| ScriptStateError::Cancelled)?
            })
            .await
            .map_err(|_| failure)?
    }

    fn path(
        &self,
        key: &LedgerKey,
        view: &TranscriptViewId,
        pin: &LedgerPin,
    ) -> Result<PathBuf, ScriptStateError> {
        let current = self
            .ledger
            .current_view_for_pin(key, pin)
            .map_err(|_| ScriptStateError::Unavailable)?
            .ok_or(ScriptStateError::Unavailable)?;
        if current.view_id != *view {
            return Err(ScriptStateError::Unavailable);
        }
        let dir = self
            .ledger
            .directory_for_pin(key, pin)
            .map_err(|_| ScriptStateError::Unavailable)?;
        Ok(dir.join("script_state.json"))
    }

    async fn access_locked(
        &self,
        key: &LedgerKey,
        view: &TranscriptViewId,
        update: Option<Update>,
        signal: &CancellationToken,
    ) -> Result<ScriptStateSnapshot, ScriptStateError> {
        use ScriptStateError::*;
        let pin = self
            .ledger
            .probe_existing_pinned(key)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Unavailable)?;
        let path = self.path(key, view, &pin)?;
        let current = tokio::task::spawn_blocking(move || read_snapshot(&path))
            .await
            .map_err(|_| Unavailable)??;
        let path = self.path(key, view, &pin)?;
        if signal.is_cancelled() {
            return Err(Cancelled);
        }
        let Some(update) = update else {
            return Ok(current);
        };
        if current != update.expected {
            return Err(Conflict);
        }
        if !(update.guard)() {
            return Err(Cancelled);
        }
        if current.data == update.data {
            return Ok(current);
        }
        let next = ScriptStateSnapshot {
            version: VERSION,
            revision: current.revision.checked_add(1).ok_or(Invalid)?,
            data: update.data,
        };
        let bytes = serde_json::to_vec(&next).map_err(|_| Invalid)?;
        self.files
            .write_file_atomic_in_existing_directory(
                path.to_str().ok_or(Unavailable)?,
                &bytes,
                FileAccess::OwnerOnly,
            )
            .await
            .map_err(|error| match error {
                WriteFileError::Atomic(error) if error.renamed => Unknown,
                _ => WriteFailed,
            })?;
        Ok(next)
    }
}

fn read_snapshot(path: &Path) -> Result<ScriptStateSnapshot, ScriptStateError> {
    use ScriptStateError::*;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let dir = path.parent().ok_or(Unavailable)?;
            if !dir.is_dir() {
                return Err(Unavailable);
            }
            return Ok(ScriptStateSnapshot {
                version: VERSION,
                revision: 0,
                data: ScriptObject::new(),
            });
        }
        Err(_) => return Err(Unavailable),
        Ok(info) if !info.is_file() || info.len() > MAX_FILE_BYTES as u64 => return Err(Corrupt),
        Ok(_) => {}
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| Unavailable)?
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Unavailable)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Corrupt);
    }
    let snapshot: ScriptStateSnapshot =
        garcon_js::json::from_strict_slice(&bytes).map_err(|_| Corrupt)?;
    if snapshot.version != VERSION
        || snapshot.revision == 0
        || !script_fits_encoded(&snapshot.data, SCRIPT_MAX_VALUE_BYTES)
    {
        return Err(Corrupt);
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
