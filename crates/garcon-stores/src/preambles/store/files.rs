use super::*;
use garcon_base::{
    json_file_store::{AtomicWriteFailure, containing_dir, sync_directory},
    log::{Logger, create_logger},
    private_file::{self, OwnerOnly},
};
use sha2::{Digest, Sha256};
use std::{io, path::PathBuf};

fn source(entry: &Preamble) -> (&'static str, &str) {
    match entry.kind {
        PreambleKind::Text => ("text", &entry.definition.content),
        PreambleKind::Script => match &entry.definition.script {
            Some(script) => ("script", script),
            None => ("script", ""),
        },
        PreambleKind::BuiltIn => ("built-in", ""),
    }
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub(super) fn encode(file: &PreamblesFile) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(file)?;
    for (row, entry) in value["preambles"]
        .as_array_mut()
        .ok_or("Invalid serialized catalog")?
        .iter_mut()
        .zip(&file.preambles)
    {
        let fields = row.as_object_mut().ok_or("Invalid serialized preamble")?;
        fields.shift_remove("content");
        fields.shift_remove("script");
        let (kind, text) = source(entry);
        fields.insert("kind".into(), kind.into());
        if let Some(issue) = file.broken.get(&entry.id) {
            fields.insert("enabled".into(), issue.enabled.into());
            fields.insert("sha256".into(), issue.digest.clone().into());
        } else {
            fields.insert("sha256".into(), hash(text).into());
        }
    }
    Ok(serialize_pretty_json_bytes(&value)?)
}

async fn metadata(path: &Path) -> io::Result<Option<std::fs::Metadata>> {
    match fs::symlink_metadata(path).await {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

async fn regular(path: &Path) -> io::Result<bool> {
    match metadata(path).await? {
        None => Ok(false),
        Some(m) if private_file::is_regular_file(&m) => Ok(true),
        _ => Err(io::Error::other(format!(
            "Expected a regular file at {}",
            path.display()
        ))),
    }
}

fn directory_type(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_dir()
}

async fn directory(path: &Path, create: bool) -> io::Result<bool> {
    let mut created = false;
    match metadata(path).await? {
        Some(m) if directory_type(&m) => {}
        Some(_) => {
            return Err(io::Error::other(format!(
                "Expected a directory at {}",
                path.display()
            )));
        }
        None if !create => return Ok(false),
        None => {
            private_file::async_directory_builder().create(path).await?;
            created = true;
        }
    }
    if created {
        OwnerOnly::Directory.restrict_async(path).await?;
        sync_directory(containing_dir(path)).await?;
    }
    Ok(true)
}

async fn folder(path: &Path, id: &str, create: bool) -> io::Result<Option<PathBuf>> {
    let root = path.with_file_name("preambles");
    let dir = root.join(id);
    Ok((directory(&root, create).await? && directory(&dir, create).await?).then_some(dir))
}

async fn remove(path: &Path) -> io::Result<()> {
    if regular(path).await? {
        fs::remove_file(path).await?;
    }
    Ok(())
}

fn warn(error: io::Error) {
    create_logger("preambles").warn(&error.to_string());
}

async fn remove_bodies(path: &Path, id: &str) -> io::Result<()> {
    if let Some(dir) = folder(path, id, false).await? {
        for name in [
            "content.txt",
            "script.py",
            "content.txt.new",
            "script.py.new",
        ] {
            remove(&dir.join(name)).await?;
        }
    }
    Ok(())
}

async fn retire(path: &Path, id: &str) -> io::Result<()> {
    remove_bodies(path, id).await?;
    if let Some(dir) = folder(path, id, false).await? {
        fs::remove_dir(dir).await?;
    }
    Ok(())
}

struct Body {
    current: PathBuf,
    pending: PathBuf,
    other: PathBuf,
}

impl Body {
    fn new(dir: &Path, kind: &str) -> Self {
        let (name, other) = if kind == "script" {
            ("script.py", "content.txt")
        } else {
            ("content.txt", "script.py")
        };
        Self {
            current: dir.join(name),
            pending: dir.join(format!("{name}.new")),
            other: dir.join(other),
        }
    }

    async fn finish(&self) -> io::Result<()> {
        if !regular(&self.pending).await? {
            return Err(io::Error::other("Missing pending preamble"));
        }
        regular(&self.current).await?;
        fs::rename(&self.pending, &self.current).await?;
        sync_directory(containing_dir(&self.current)).await
    }
}

async fn stage(
    path: &Path,
    before: &PreamblesFile,
    after: &PreamblesFile,
    staged: &mut Vec<Body>,
) -> Result<()> {
    for entry in &after.preambles {
        if entry.kind == PreambleKind::BuiltIn {
            continue;
        }
        let old = before.preambles.iter().find(|p| p.id == entry.id);
        let (kind, text) = source(entry);
        if old.map(source) == Some((kind, text))
            && before.broken.contains_key(&entry.id) == after.broken.contains_key(&entry.id)
        {
            continue;
        }
        let dir = folder(path, &entry.id, true)
            .await?
            .ok_or("Missing preamble folder")?;
        let body = Body::new(&dir, kind);
        let current = regular(&body.current).await?;
        if old.is_none() && (current || regular(&body.other).await?) {
            return Err(format!("Preamble files already exist in {}", dir.display()).into());
        }
        if regular(&body.pending).await? && old.is_none() && read(&body.pending).await? != text {
            return Err(format!("Conflicting pending preamble in {}", dir.display()).into());
        }
        let result = JsonFileStore::default()
            .write_bytes(&body.pending, text.as_bytes())
            .await;
        staged.push(body);
        result.map_err(|e| e.cause)?;
    }
    Ok(())
}

pub(super) async fn commit(
    writer: &dyn AtomicBytesWriter,
    path: &Path,
    payload: &[u8],
    before: &PreamblesFile,
    after: &PreamblesFile,
) -> std::result::Result<(), AtomicWriteFailure> {
    let mut staged = Vec::new();
    let result = match stage(path, before, after, &mut staged).await {
        Ok(()) => writer.write_bytes(path, payload).await,
        Err(e) => Err(AtomicWriteFailure::new(false, e.into())),
    };
    if let Err(e) = result {
        if !e.renamed {
            for body in staged {
                remove(&body.pending).await.unwrap_or_else(warn);
            }
        }
        return Err(e);
    }
    for body in staged {
        body.finish()
            .await
            .map_err(|e| AtomicWriteFailure::new(true, e.into()))?;
        remove(&body.other).await.unwrap_or_else(warn);
    }
    for entry in &after.preambles {
        if entry.kind == PreambleKind::BuiltIn {
            remove_bodies(path, &entry.id).await.unwrap_or_else(warn);
        }
    }
    for id in after
        .retired_preamble_ids
        .iter()
        .filter(|id| !before.retired_preamble_ids.contains(id))
    {
        retire(path, id).await.unwrap_or_else(warn);
    }
    Ok(())
}

async fn read(path: &Path) -> io::Result<String> {
    if !regular(path).await? {
        return Err(io::Error::other("Missing preamble file"));
    }
    use tokio::io::AsyncReadExt;
    let limit = garcon_contract::script_library::MAX_LIBRARY_BYTES;
    let mut text = String::new();
    fs::File::open(path)
        .await?
        .take(limit as u64 + 1)
        .read_to_string(&mut text)
        .await?;
    if text.len() > limit {
        return Err(io::Error::other("Preamble file is too large"));
    }
    Ok(text)
}

mod recovery;
pub(super) use recovery::{Broken, inspect, restore};

async fn keep(writer: &dyn AtomicBytesWriter, path: &Path, bytes: &[u8]) -> Result<()> {
    if regular(path).await? {
        if fs::metadata(path).await?.len() != bytes.len() as u64 || fs::read(path).await? != bytes {
            return Err(format!(
                "Cannot convert preambles.json because {} has different contents",
                path.display()
            )
            .into());
        }
        OwnerOnly::File.restrict_async(path).await?;
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .await?
            .sync_all()
            .await?;
        sync_directory(containing_dir(path)).await?;
    } else {
        writer
            .write_bytes(path, bytes)
            .await
            .map_err(|failure| failure.cause)?;
    }
    Ok(())
}

pub(super) async fn convert(
    writer: &dyn AtomicBytesWriter,
    path: &Path,
    version: u8,
    raw: &[u8],
    file: &PreamblesFile,
) -> Result<()> {
    let payload = file.byte_payload()?;
    if payload.len() > PREAMBLES_FILE_MAX_BYTES {
        return Err("Migrated preambles.json would exceed the maximum file size".into());
    }
    keep(
        writer,
        &path.with_file_name(format!("preambles.v{version}.json")),
        raw,
    )
    .await?;
    for entry in &file.preambles {
        let dir = folder(path, &entry.id, true)
            .await?
            .ok_or("Missing preamble folder")?;
        let (kind, text) = source(entry);
        let body = Body::new(&dir, kind);
        if regular(&body.other).await? || regular(&body.pending).await? {
            return Err(format!("Conflicting preamble files in {}", dir.display()).into());
        }
        keep(writer, &body.current, text.as_bytes()).await?;
    }
    writer
        .write_bytes(path, &payload)
        .await
        .map_err(map_catalog_write_error::<PreamblePolicy>)
}
