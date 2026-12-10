use std::{fs, io, path::Path};

use garcon_base::log::Logger;

use super::files::{ChatFiles, non_empty_size, sidecar};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScannedKind {
    Migrate,
    Recover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedChat {
    pub chat_id: String,
    pub kind: ScannedKind,
    pub source_bytes: u64,
}

pub fn scan_ledger_root(root: &Path) -> io::Result<Vec<ScannedChat>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        match scan_entry(entry) {
            Ok(Some(chat)) => found.push(chat),
            Ok(None) => {}
            Err(error) => {
                super::LOGGER.warn(&format!("Ledger migration scan skipped an entry: {error}"))
            }
        }
    }
    found.sort_by(|left, right| {
        (left.kind != ScannedKind::Recover)
            .cmp(&(right.kind != ScannedKind::Recover))
            .then(right.source_bytes.cmp(&left.source_bytes))
            .then(left.chat_id.cmp(&right.chat_id))
    });
    found.dedup_by(|left, right| left.chat_id == right.chat_id);
    Ok(found)
}

fn scan_entry(entry: io::Result<fs::DirEntry>) -> io::Result<Option<ScannedChat>> {
    let entry = entry?;
    let Some(chat_id) = entry.file_name().to_str().map(str::to_owned) else {
        return Ok(None);
    };
    if !is_chat_directory_name(&chat_id) || !entry.file_type()?.is_dir() {
        return Ok(None);
    }
    let files = ChatFiles::new(entry.path());
    files.sweep_temporary_files()?;
    let legacy = files.legacy();
    let legacy_bytes = non_empty_size(&legacy)?;
    if legacy_bytes == 0 {
        return Ok(None);
    }
    let kind = if non_empty_size(&files.v4())? > 0 {
        ScannedKind::Recover
    } else {
        ScannedKind::Migrate
    };
    Ok(Some(ScannedChat {
        chat_id,
        kind,
        source_bytes: legacy_bytes + non_empty_size(&sidecar(&legacy, "-wal"))?,
    }))
}

fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
