use super::*;
use garcon_base::{
    json_file_store::{AtomicWriteFailure, containing_dir, sync_directory},
    log::{Logger, create_logger},
    private_file::{self, OwnerOnly},
};
use sha2::{Digest, Sha256};
use std::{io, path::PathBuf};

fn source(entry: &Preamble) -> (&'static str, &str) {
    if entry.built_in {
        return ("built-in", "");
    }
    match &entry.definition.script {
        Some(script) => ("script", script),
        None => ("text", &entry.definition.content),
    }
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl PreamblesFile {
    fn stored_hash(&self, entry: &Preamble) -> String {
        self.broken
            .get(&entry.id)
            .cloned()
            .unwrap_or_else(|| hash(source(entry).1))
    }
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
        fields.shift_remove("builtIn");
        let (kind, _) = source(entry);
        fields.insert("kind".into(), kind.into());
        fields.insert("sha256".into(), file.stored_hash(entry).into());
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

async fn directory(path: &Path, create: bool) -> io::Result<bool> {
    match metadata(path).await? {
        Some(m) if private_file::is_directory(&m) => {}
        Some(_) => {
            return Err(io::Error::other(format!(
                "Expected a directory at {}",
                path.display()
            )));
        }
        None if !create => return Ok(false),
        None => match private_file::async_directory_builder().create(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !matches!(metadata(path).await?, Some(meta) if private_file::is_directory(&meta))
                {
                    return Err(io::Error::other(format!(
                        "Expected a directory at {}",
                        path.display()
                    )));
                }
            }
            Err(error) => return Err(error),
        },
    }
    if create {
        OwnerOnly::Directory.restrict_async(path).await?;
        sync_directory(containing_dir(path)).await?;
    }
    Ok(true)
}

pub(super) fn folder_path(path: &Path, id: &str) -> PathBuf {
    path.with_file_name("preambles").join(id)
}

pub(super) async fn folder(path: &Path, id: &str, create: bool) -> io::Result<Option<PathBuf>> {
    let root = path.with_file_name("preambles");
    let dir = folder_path(path, id);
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

fn owned_file(name: &str) -> bool {
    let names = [
        "content.txt",
        "script.py",
        "content.txt.new",
        "script.py.new",
        "data.json",
    ];
    if names.contains(&name) {
        return true;
    }
    garcon_base::json_file_store::temporary_file_base(name)
        .is_some_and(|base| names.contains(&base))
}

fn owned_body_file(name: &str) -> bool {
    if name == "data.json"
        || garcon_base::json_file_store::temporary_file_base(name) == Some("data.json")
    {
        return false;
    }
    owned_file(name)
}

async fn remove_files(path: &Path, id: &str, bodies_only: bool) -> io::Result<()> {
    if let Some(dir) = folder(path, id, false).await? {
        let mut entries = fs::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let owned = if bodies_only {
                owned_body_file(&name.to_string_lossy())
            } else {
                owned_file(&name.to_string_lossy())
            };
            if owned {
                remove(&entry.path()).await.unwrap_or_else(warn);
            }
        }
    }
    Ok(())
}

async fn remove_bodies(path: &Path, id: &str) -> io::Result<()> {
    remove_files(path, id, true).await
}

pub(super) async fn retire(path: &Path, id: &str) -> io::Result<()> {
    remove_files(path, id, false).await?;
    if let Some(dir) = folder(path, id, false).await? {
        fs::remove_dir(&dir).await?;
        sync_directory(containing_dir(&dir)).await?;
    }
    Ok(())
}

pub(super) async fn sync_root(path: &Path) -> io::Result<()> {
    let root = path.with_file_name("preambles");
    if directory(&root, false).await? {
        sync_directory(&root).await?;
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
    staged: &mut Vec<(Body, bool)>,
) -> Result<()> {
    for entry in &after.preambles {
        if entry.built_in {
            continue;
        }
        let old = before.preambles.iter().find(|p| p.id == entry.id);
        let (kind, text) = source(entry);
        if old.map(source) == Some((kind, text)) {
            continue;
        }
        let dir = folder(path, &entry.id, true)
            .await?
            .ok_or("Missing preamble folder")?;
        let body = Body::new(&dir, kind);
        let current = regular(&body.current).await?;
        let changing_kind = old.is_some_and(|entry| source(entry).0 != kind);
        if changing_kind {
            if current || regular(&body.pending).await? {
                return Err(
                    format!("A file already exists for {kind} in {}", dir.display()).into(),
                );
            }
        } else if let Some(previous) = old {
            if regular(&body.pending).await? {
                let digest = before.stored_hash(previous);
                if let recovery::Resolution::Finish(_) = body.resolve(&digest).await? {
                    body.finish().await?;
                }
            }
        } else {
            let abandoned = recovery::abandoned_writes(&dir)
                .await?
                .ok_or_else(|| format!("Preamble folder {} is not empty", dir.display()))?;
            for file in abandoned {
                remove(&file).await?;
            }
        }
        let result = JsonFileStore::default()
            .write_bytes(&body.pending, text.as_bytes())
            .await;
        staged.push((body, changing_kind));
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
            for (body, _) in staged {
                remove(&body.pending).await.unwrap_or_else(warn);
            }
        }
        return Err(e);
    }
    for (body, changing_kind) in staged {
        body.finish()
            .await
            .map_err(|e| AtomicWriteFailure::new(true, e.into()))?;
        if changing_kind {
            remove(&body.other).await.unwrap_or_else(warn);
            remove(&body.other.with_added_extension("new"))
                .await
                .unwrap_or_else(warn);
        }
    }
    let built_in_before: HashSet<_> = before
        .preambles
        .iter()
        .filter(|entry| entry.built_in)
        .map(|entry| &entry.id)
        .collect();
    for entry in &after.preambles {
        if entry.built_in && !built_in_before.contains(&entry.id) {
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

struct Loaded {
    digest: String,
    text: io::Result<String>,
}

async fn read(path: &Path) -> io::Result<Loaded> {
    use garcon_contract::script_library::MAX_LIBRARY_BYTES;
    use tokio::io::AsyncReadExt;
    if !regular(path).await? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Missing preamble file",
        ));
    }
    let file = fs::File::open(path).await?;
    let meta = file.metadata().await?;
    let mut bytes = Vec::new();
    file.take(MAX_LIBRARY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_LIBRARY_BYTES {
        return Ok(Loaded {
            digest: hash(&format!("oversized:{}:{:?}", meta.len(), meta.modified()?)),
            text: Err(io::Error::other("Preamble file is too large")),
        });
    }
    Ok(Loaded {
        digest: format!("{:x}", Sha256::digest(&bytes)),
        text: String::from_utf8(bytes).map_err(|_| io::Error::other("Preamble file is not UTF-8")),
    })
}

mod recovery;
pub(super) use recovery::{inspect, restore};

async fn keep(writer: &dyn AtomicBytesWriter, path: &Path, bytes: &[u8]) -> Result<()> {
    if regular(path).await?
        && (fs::metadata(path).await?.len() != bytes.len() as u64 || fs::read(path).await? != bytes)
    {
        return Err(format!(
            "Cannot convert preambles.json because {} has different contents",
            path.display()
        )
        .into());
    }
    writer
        .write_bytes(path, bytes)
        .await
        .map_err(|failure| failure.cause)?;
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
