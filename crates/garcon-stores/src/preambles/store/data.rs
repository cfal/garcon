use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    rc::Rc,
};

use garcon_base::{
    json_file_store::{FileAccess, JsonFileStore},
    keyed_lock::KeyedLock,
};
use garcon_contract::{
    chat_id::ChatId,
    js_safe_u64::JsSafeU64,
    preamble_data::{PreambleDataEntry, PreambleDataResponse, PreambleDataValue},
    preambles::PreambleErrorCode,
    script::{ScriptObject, ScriptValue},
};
use garcon_js::{
    Clock, SystemClock,
    clock::{parse_iso_timestamp, to_iso_string},
    json,
};
use serde::{Deserialize, Serialize};
use tokio::fs;

use super::{PreambleDomainError, PreambleStore, Result, not_found};
use crate::{error::StoreError, persistence::DetachedWrites};

const VALUE_LIMIT: usize = 32 * 1024;
const TOTAL_LIMIT: usize = 64 * 1024;
const FILE_LIMIT: u64 = 2 * 1024 * 1024;

pub(super) struct DataStore {
    catalog_path: PathBuf,
    pub(super) locks: KeyedLock,
    pub(super) writes: DetachedWrites,
}

impl DataStore {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            catalog_path: path.to_owned(),
            locks: KeyedLock::new(),
            writes: DetachedWrites::new(),
        }
    }

    async fn path(&self, id: &str) -> Result<PathBuf> {
        let directory = super::files::folder(&self.catalog_path, id, false)
            .await?
            .ok_or_else(|| invalid("The preamble folder is unavailable."))?;
        Ok(directory.join("data.json"))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    revision: JsSafeU64,
    #[serde(deserialize_with = "unique_entries")]
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    value: ScriptValue,
    updated_at: String,
    chat_id: Option<ChatId>,
}

fn unique_entries<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<BTreeMap<String, Entry>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = BTreeMap<String, Entry>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("unique preamble keys")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if entries.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("Duplicate preamble key"));
                }
            }
            Ok(entries)
        }
    }
    decoder.deserialize_map(Entries)
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let value = json::from_strict_slice(bytes)
        .map_err(|_| invalid("Enter valid JSON without null values or duplicate keys."))?;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while matches!(
                    bytes.get(i),
                    Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                ) {
                    i += 1;
                }
                let number = &bytes[start..i];
                if number.len() >= 19
                    && !number.iter().any(|c| matches!(c, b'.' | b'e' | b'E'))
                    && std::str::from_utf8(number)
                        .ok()
                        .and_then(|s| s.parse::<i64>().ok())
                        .is_none()
                {
                    return Err(
                        invalid("Whole numbers must fit in a signed 64-bit integer.").into(),
                    );
                }
            }
            _ => i += 1,
        }
    }
    Ok(value)
}

pub enum DataChange {
    Read,
    Write {
        key: String,
        expected: Option<ScriptValue>,
        value: Option<ScriptValue>,
        chat_id: Option<ChatId>,
    },
    Clear(Option<JsSafeU64>),
}

fn invalid(message: &str) -> PreambleDomainError {
    PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, message, 400)
}

pub fn write_uncertain(cause: &StoreError) -> bool {
    match cause {
        StoreError::Join(_) => true,
        StoreError::Write(error) => {
            matches!(error.as_ref(),garcon_base::json_file_store::WriteFileError::Atomic(write) if write.renamed)
        }
        _ => false,
    }
}

fn changed(message: impl Into<String>) -> PreambleDomainError {
    PreambleDomainError::new(PreambleErrorCode::DATA_CHANGED, message, 409)
}

pub fn parse_value(value: PreambleDataValue) -> Result<ScriptValue> {
    match value {
        PreambleDataValue::Text(text) => Ok(ScriptValue::String(text)),
        PreambleDataValue::Json(text) => decode(text.as_bytes()),
    }
}

pub fn check_key(key: &str) -> Result<()> {
    if !garcon_contract::script::valid_data_key(key) {
        return Err(invalid("Use 1 to 128 bytes for the key and no control characters.").into());
    }
    Ok(())
}

pub fn check_value(value: &ScriptValue) -> Result<usize> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > VALUE_LIMIT {
        return Err(invalid("A preamble value exceeds 32 KiB.").into());
    }
    json::from_strict_slice::<ScriptValue>(&bytes)
        .map_err(|_| invalid("The value contains null or exceeds the script data limits."))?;
    Ok(bytes.len())
}

impl File {
    fn empty() -> Self {
        Self {
            version: 1,
            revision: JsSafeU64::saturating_from_u64(0),
            entries: BTreeMap::new(),
        }
    }

    fn values(&self) -> ScriptObject {
        self.entries
            .iter()
            .map(|(key, entry)| (key.clone(), entry.value.clone()))
            .collect()
    }

    fn validate(&self) -> Result<usize> {
        if self.version != 1 {
            return Err(invalid("Unknown preamble data version.").into());
        }
        for (key, entry) in &self.entries {
            check_key(key)?;
            check_value(&entry.value)?;
            if parse_iso_timestamp(&entry.updated_at).is_none() {
                return Err(invalid("Invalid preamble data timestamp.").into());
            }
        }
        let total = serde_json::to_vec(&self.values())?.len();
        if total > TOTAL_LIMIT {
            return Err(invalid("The preamble data exceeds 64 KiB.").into());
        }
        Ok(total)
    }

    fn apply(&mut self, change: DataChange) -> Result<bool> {
        match change {
            DataChange::Read => return Ok(false),
            DataChange::Clear(expected) => {
                if expected.is_some_and(|revision| revision != self.revision) {
                    return Err(changed("The preamble data changed.").into());
                }
                if expected.is_none() {
                    self.revision =
                        JsSafeU64::saturating_from_u64(SystemClock.now_ms().unsigned_abs());
                }
                self.entries.clear();
            }
            DataChange::Write {
                key,
                expected,
                value,
                chat_id,
            } => {
                check_key(&key)?;
                if self.entries.get(&key).map(|entry| &entry.value) != expected.as_ref() {
                    return Err(changed(format!("Preamble key {key:?} changed.")).into());
                }
                if value == expected {
                    return Ok(false);
                }
                if let Some(value) = value {
                    let updated_at = to_iso_string(SystemClock.now_ms())?;
                    self.entries.insert(
                        key,
                        Entry {
                            value,
                            updated_at,
                            chat_id,
                        },
                    );
                } else {
                    self.entries.remove(&key);
                }
            }
        }
        self.revision = JsSafeU64::new(self.revision.get() + 1)
            .ok_or_else(|| invalid("The preamble data revision is exhausted."))?;
        Ok(true)
    }

    fn response(self, total: usize) -> Result<PreambleDataResponse> {
        let mut entries = Vec::with_capacity(self.entries.len());
        for (key, entry) in self.entries {
            let text = serde_json::to_string(&entry.value)?;
            let bytes = JsSafeU64::saturating_from_usize(text.len());
            let value = match entry.value {
                ScriptValue::String(value) => PreambleDataValue::Text(value),
                _ => PreambleDataValue::Json(text),
            };
            entries.push(PreambleDataEntry {
                key,
                value,
                bytes,
                updated_at: entry.updated_at,
                chat_id: entry.chat_id,
            });
        }
        Ok(PreambleDataResponse::Ready {
            revision: self.revision,
            total_bytes: JsSafeU64::saturating_from_usize(total),
            entries,
        })
    }
}

async fn load(path: &Path) -> Result<File> {
    match fs::symlink_metadata(path).await {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(File::empty()),
        Ok(meta)
            if garcon_base::private_file::is_regular_file(&meta) && meta.len() <= FILE_LIMIT => {}
        _ => return Err(invalid("Cannot read the preamble data file.").into()),
    }
    let bytes = fs::read(path).await?;
    let file: File = decode(&bytes).map_err(|_| invalid("Invalid preamble data file."))?;
    file.validate()?;
    Ok(file)
}

pub struct DataAccess {
    pub title: String,
    pub reads: bool,
    pub sets: bool,
    pub deletes: bool,
}

impl PreambleStore {
    pub fn data_access(
        &self,
        library: &garcon_contract::script_library::ScriptLibrary,
    ) -> Result<Option<DataAccess>, String> {
        self.catalog.with_state(|file| {
            let entry = file
                .preambles
                .iter()
                .find(|item| item.id == library.id)
                .ok_or_else(|| format!("Preamble {} was deleted.", library.id))?;
            let changed = || {
                format!(
                    "Preamble {:?} has changed. Check completed effects before retrying.",
                    entry.definition.title
                )
            };
            let parsed = entry
                .definition
                .script
                .as_ref()
                .ok_or_else(changed)?
                .library()
                .map_err(|_| changed())?;
            let group = parsed.groups.get(&library.group).ok_or_else(changed)?;
            if parsed
                .select(&library.id, &library.group)
                .map_err(|_| changed())?
                .source
                != library.source
            {
                return Err(changed());
            }
            Ok(
                (group.reads_data || group.sets_data || group.deletes_data).then(|| DataAccess {
                    title: entry.definition.title.clone(),
                    reads: group.reads_data,
                    sets: group.sets_data,
                    deletes: group.deletes_data,
                }),
            )
        })
    }

    fn check_script(&self, id: &str) -> Result<()> {
        self.catalog.with_state(|file| {
            if file
                .preambles
                .iter()
                .any(|item| item.id == id && item.definition.script.is_some())
            {
                Ok(())
            } else {
                Err(not_found().into())
            }
        })
    }

    pub async fn preamble_values(&self, id: &str) -> Result<ScriptObject> {
        self.data
            .locks
            .run_exclusive_many(&[id], || async {
                self.check_script(id)?;
                let file = load(&self.data.path(id).await?).await?;
                Ok(file.values())
            })
            .await
    }

    pub async fn preamble_data(
        self: &Rc<Self>,
        id: String,
        change: DataChange,
    ) -> Result<PreambleDataResponse> {
        self.guarded_data(id, change, Rc::new(|| true))
            .await
            .map_err(|error| {
                if write_uncertain(&error) {
                    changed("The data may have been saved. Read it again.").into()
                } else {
                    error
                }
            })
    }

    pub async fn guarded_data(
        self: &Rc<Self>,
        id: String,
        change: DataChange,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<PreambleDataResponse> {
        let permit = self.persistence().enter()?;
        let store = self.clone();
        self.data
            .writes
            .run(async move {
                let _permit = permit;
                store
                    .data
                    .locks
                    .run_exclusive_many(&[&id], || async {
                        store.access_data(&id, change, guard).await
                    })
                    .await
            })
            .await
    }

    async fn access_data(
        &self,
        id: &str,
        change: DataChange,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<PreambleDataResponse> {
        self.check_script(id)?;
        let path = self.data.path(id).await?;
        let mut file = match load(&path).await {
            Ok(_) if matches!(change, DataChange::Clear(None)) => {
                return Err(changed("The data is now readable.").into());
            }
            Ok(file) => file,
            Err(_) if matches!(change, DataChange::Clear(None)) => File::empty(),
            Err(error) if matches!(change, DataChange::Read) => {
                return Ok(PreambleDataResponse::Unreadable {
                    error: error.to_string(),
                });
            }
            Err(_) => return Err(invalid("Cannot edit unreadable preamble data.").into()),
        };
        if !guard() {
            return Err(invalid("The preamble write is no longer authorized.").into());
        }
        let save = file.apply(change)?;
        let total = file.validate()?;
        if save {
            self.check_script(id)?;
            let bytes = serde_json::to_vec(&file)?;
            JsonFileStore::default()
                .write_file_atomic(&path, &bytes, FileAccess::OwnerOnly)
                .await?;
        }
        file.response(total)
    }
}

#[cfg(test)]
mod tests;
