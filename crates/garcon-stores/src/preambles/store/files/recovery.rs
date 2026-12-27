use super::*;
use garcon_contract::preambles::ScriptSource;

#[derive(Debug, Clone)]
pub(in crate::preambles::store) struct Broken {
    pub(super) digest: String,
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

async fn resolve(path: &Path, id: &str, record: &Record, writable: bool) -> Result<Loaded> {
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
    let current = read(&body.current).await;
    let matches = current
        .as_ref()
        .is_ok_and(|file| file.digest == record.digest);
    if !matches
        && let Ok(pending) = read(&body.pending).await
        && pending.digest == record.digest
        && pending.text.is_ok()
    {
        if writable {
            body.finish().await.unwrap_or_else(warn);
        }
        return Ok(pending);
    }
    let text = current?;
    if writable {
        remove(&body.pending).await.unwrap_or_else(warn);
    }
    Ok(text)
}

fn disable(file: &mut PreamblesFile, index: usize, record: &Record, reason: String) {
    let entry = &mut file.preambles[index];
    let definition = &mut entry.definition;
    definition.content.clear();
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
        warn(error);
        file.read_only = true;
    }
    let mut changed = false;
    for (index, record) in records.iter_mut().enumerate() {
        let id = &file.preambles[index].id;
        let result = resolve(path, id, record, !file.read_only)
            .await
            .and_then(|loaded| {
                if loaded.digest != record.digest {
                    changed = true;
                    record.digest = loaded.digest;
                }
                load_entry(&mut value["preambles"][index], record, loaded.text?)
            });
        match result {
            Ok(entry) => file.preambles[index] = entry,
            Err(e) => disable(&mut file, index, record, e.to_string()),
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
                    "This preamble exceeds the combined limit or contains a reserved separator."
                        .into(),
                );
            }
        }
    }
    if changed
        && !file.read_only
        && let Err(error) = save_edits(path, writer, &mut file).await
    {
        file.read_only = true;
        create_logger("preambles").warn(&format!("Cannot save edits to preambles.json: {error}"));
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
    file.revision += 1;
    let bytes = file.byte_payload()?;
    if bytes.len() > PREAMBLES_FILE_MAX_BYTES {
        return Err("Edited preambles.json would exceed the maximum file size".into());
    }
    writer
        .write_bytes(path, &bytes)
        .await
        .map_err(map_catalog_write_error::<PreamblePolicy>)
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
            if !file.read_only {
                retire(path, &id).await.unwrap_or_else(warn);
            }
        } else if !file.preambles.iter().any(|p| p.id == id) {
            if is_preamble_id(&Value::String(id.to_string()))
                && occupied_folder(&item.path()).await.unwrap_or(true)
            {
                occupied.insert(id.to_string());
            }
            create_logger("preambles")
                .warn(&format!("Leaving unknown preamble folder {id} untouched"));
        }
    }
    occupied
}

async fn occupied_folder(path: &Path) -> io::Result<bool> {
    if !directory(path, false).await? {
        return Ok(false);
    }
    Ok(fs::read_dir(path).await?.next_entry().await?.is_some())
}
