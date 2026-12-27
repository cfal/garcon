use super::*;
use garcon_contract::preambles::ScriptSource;

#[derive(Debug, Clone)]
pub(in crate::preambles::store) struct Broken {
    pub(super) digest: String,
    pub(in crate::preambles::store) preserved: String,
    pub(in crate::preambles::store) text_error: Option<String>,
}

struct Record {
    kind: String,
    digest: String,
}

fn metadata_rows(value: &mut Value) -> Result<Vec<Record>> {
    let rows = value["preambles"]
        .as_array_mut()
        .filter(|rows| rows.len() <= PREAMBLE_MAX_COUNT)
        .ok_or("Invalid preambles")?;
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        if row.get("content").is_some() || row.get("script").is_some() {
            return Err("Unexpected body in preambles.json".into());
        }
        let fields = row.as_object_mut().ok_or("Invalid preamble")?;
        let kind = fields
            .remove("kind")
            .and_then(|v| v.as_str().map(String::from))
            .ok_or("Missing preamble kind")?;
        let digest = fields
            .remove("sha256")
            .and_then(|v| v.as_str().map(String::from))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("Invalid preamble hash")?;
        match kind.as_str() {
            "text" => row["content"] = "unavailable".into(),
            "script" => {
                row["script"] = "unavailable".into();
                row["content"] = "".into();
            }
            _ => return Err("Unknown preamble kind".into()),
        }
        records.push(Record { kind, digest });
    }
    Ok(records)
}

pub(super) enum Resolution {
    Current(io::Result<Loaded>),
    Finish(Loaded),
    HandEdit(io::Result<Loaded>),
}

impl Body {
    pub(super) async fn resolve(&self, digest: &str) -> io::Result<Resolution> {
        let current = read(&self.current).await;
        if current.as_ref().is_ok_and(|file| file.digest == digest) {
            return Ok(Resolution::Current(current));
        }
        match read(&self.pending).await {
            Ok(pending) if pending.digest == digest => Ok(Resolution::Finish(pending)),
            Ok(_) => Ok(Resolution::HandEdit(current)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Resolution::Current(current)),
            Err(e) => Err(e),
        }
    }
}

async fn resolve(
    path: &Path,
    id: &str,
    record: &Record,
    writable: bool,
) -> Result<(Loaded, Option<PathBuf>)> {
    let dir = folder(path, id, false)
        .await?
        .ok_or("Missing preamble folder")?;
    let body = Body::new(&dir, &record.kind);
    if metadata(&body.other).await?.is_some()
        || metadata(&body.other.with_added_extension("new"))
            .await?
            .is_some()
    {
        create_logger("preambles").warn(&format!(
            "Leaving files of the other kind in preamble folder {id}"
        ));
    }
    match body.resolve(&record.digest).await? {
        Resolution::Current(current) => {
            if writable {
                remove(&body.pending).await.unwrap_or_else(warn);
            }
            Ok((current?, None))
        }
        Resolution::Finish(pending) => {
            if writable {
                body.finish().await.unwrap_or_else(warn);
            }
            Ok((pending, None))
        }
        Resolution::HandEdit(current) => Ok((current?, Some(body.pending))),
    }
}

fn disable(file: &mut PreamblesFile, index: usize, record: &Record, reason: String) {
    let entry = &mut file.preambles[index];
    let definition = &mut entry.definition;
    let preserved = std::mem::take(&mut definition.content);
    let text_error = if record.kind == "script" {
        definition.script = Some(ScriptSource::unavailable(reason));
        None
    } else {
        Some(reason)
    };
    file.broken.insert(
        entry.id.clone(),
        Broken {
            digest: record.digest.clone(),
            preserved,
            text_error,
        },
    );
}

fn load_entry(row: &mut Value, record: &Record, text: String) -> Result<Preamble> {
    if record.kind == "script" {
        row["script"] = text.into();
    } else {
        row["content"] = text.into();
    }
    let entry = normalize_stored_preamble(row)
        .ok_or("The preamble file is empty, too long or contains a reserved separator.")?;
    crate::preambles::scripts::validate_definition(&entry.definition)?;
    Ok(entry)
}

pub(in crate::preambles::store) async fn restore(
    path: &Path,
    value: &mut Value,
    writer: &dyn AtomicBytesWriter,
) -> Result<PreamblesFile> {
    let mut records = metadata_rows(value)?;
    let mut file = parse_file(value)?;
    if let Err(error) = sync_directory(containing_dir(path)).await {
        file.freeze(format!(
            "Cannot flush the folder containing {}. {error}",
            path.display()
        ));
    }
    let mut changed = false;
    let mut discard = Vec::new();
    for (index, record) in records.iter_mut().enumerate() {
        let id = &file.preambles[index].id;
        let result = resolve(path, id, record, file.read_only.is_none())
            .await
            .and_then(|(loaded, pending)| {
                if loaded.digest != record.digest {
                    changed = true;
                    record.digest = loaded.digest;
                }
                let entry = load_entry(&mut value["preambles"][index], record, loaded.text?)?;
                discard.extend(pending);
                Ok(entry)
            });
        match result {
            Ok(entry) => file.preambles[index] = entry,
            Err(e) => {
                create_logger("preambles").warn(&format!("Preamble {id} is unavailable. {e}"));
                file.preambles[index].definition.content.clear();
                disable(&mut file, index, record, e.to_string());
            }
        }
    }
    if !matches!(composition_violation(&file.preambles), Ok(None)) {
        for (index, record) in records.iter().enumerate() {
            if file.preambles[index].definition.enabled
                && !matches!(composition_violation(&file.preambles[..=index]), Ok(None))
            {
                disable(
                    &mut file,
                    index,
                    record,
                    "The combined preamble text is too long. Shorten it or turn off other preambles, then restart Garcon."
                        .into(),
                );
            }
        }
    }
    if changed && file.read_only.is_none() {
        if let Err(error) = save_edits(path, writer, &mut file).await {
            file.freeze(format!("Cannot save edits to {}. {error}", path.display()));
        } else {
            for pending in discard {
                remove(&pending).await.unwrap_or_else(warn);
            }
        }
    }
    Ok(file)
}

async fn save_edits(
    path: &Path,
    writer: &dyn AtomicBytesWriter,
    file: &mut PreamblesFile,
) -> Result<()> {
    if file.revision == crate::revisioned_catalog::MAX_REVISION {
        return Err(PreamblePolicy::revision_exhausted_error());
    }
    let mut edited = file.clone();
    edited.revision += 1;
    let bytes = edited.byte_payload()?;
    if bytes.len() > PREAMBLES_FILE_MAX_BYTES {
        return Err("Edited preambles.json would exceed the maximum file size".into());
    }
    let result = writer.write_bytes(path, &bytes).await;
    if result.is_ok() || result.as_ref().is_err_and(|failure| failure.renamed) {
        file.revision = edited.revision;
    }
    result.map_err(map_catalog_write_error::<PreamblePolicy>)
}

pub(in crate::preambles::store) async fn inspect(
    path: &Path,
    file: &PreamblesFile,
) -> HashSet<String> {
    let mut occupied = HashSet::new();
    let root = path.with_file_name("preambles");
    if !matches!(directory(&root, false).await, Ok(true)) {
        return occupied;
    }
    let Ok(mut entries) = fs::read_dir(root).await else {
        return occupied;
    };
    let retired: HashSet<_> = file
        .retired_preamble_ids
        .iter()
        .skip(file.legacy_retired_count.unwrap_or_default())
        .map(String::as_str)
        .collect();
    while let Ok(Some(item)) = entries.next_entry().await {
        let name = item.file_name();
        let id = name.to_string_lossy();
        if retired.contains(id.as_ref()) {
            if file.read_only.is_none() {
                retire(path, &id).await.unwrap_or_else(warn);
            }
        } else if !file.preambles.iter().any(|p| p.id == id) {
            if is_preamble_id(&Value::String(id.to_string()))
                && !matches!(abandoned_writes(&item.path()).await, Ok(Some(_)))
            {
                occupied.insert(id.to_string());
            }
            create_logger("preambles")
                .warn(&format!("Leaving unknown preamble folder {id} untouched"));
        }
    }
    occupied
}

pub(super) async fn abandoned_writes(path: &Path) -> io::Result<Option<Vec<PathBuf>>> {
    if !directory(path, false).await? {
        return Ok(None);
    }
    let mut files = Vec::new();
    let mut entries = fs::read_dir(path).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !owned_file(&name)
            || !(name.ends_with(".tmp") || name.ends_with(".new"))
            || !regular(&entry.path()).await?
        {
            return Ok(None);
        }
        files.push(entry.path());
    }
    Ok(Some(files))
}
