use super::*;
use garcon_contract::preambles::ScriptSource;

#[derive(Debug, Clone)]
pub(in crate::preambles::store) struct Broken {
    pub(super) digest: String,
    pub(super) enabled: bool,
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
            "built-in" => {
                row["content"] = "".into();
                row["kind"] = "built-in".into();
            }
            _ => return Err("Unknown preamble kind".into()),
        }
        records.push(Record { kind, digest });
    }
    Ok(records)
}

async fn resolve(path: &Path, id: &str, record: &Record) -> Result<String> {
    let dir = folder(path, id, false)
        .await?
        .ok_or("Missing preamble folder")?;
    let body = Body::new(&dir, &record.kind);
    let current = read(&body.current).await;
    if current.as_ref().is_ok_and(|t| hash(t) == record.digest) {
        remove(&body.pending).await.unwrap_or_else(warn);
    } else if regular(&body.pending).await? {
        let pending = read(&body.pending).await?;
        if hash(&pending) == record.digest {
            body.finish().await?;
            remove(&body.other).await.unwrap_or_else(warn);
            return Ok(pending);
        }
    }
    let text = current?;
    remove(&body.other).await.unwrap_or_else(warn);
    Ok(text)
}

fn disable(file: &mut PreamblesFile, index: usize, record: &Record, reason: String) {
    let entry = &mut file.preambles[index];
    let definition = &mut entry.definition;
    let enabled = definition.enabled;
    definition.enabled = false;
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
            enabled,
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
    let records = metadata_rows(value)?;
    let mut file = parse_file(value)?;
    let mut edited = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let id = &file.preambles[index].id;
        if record.kind == "built-in" {
            remove_bodies(path, id).await.unwrap_or_else(warn);
            continue;
        }
        let result = resolve(path, id, record).await.and_then(|text| {
            let changed = hash(&text) != record.digest;
            let entry = load_entry(&mut value["preambles"][index], record, text)?;
            Ok((entry, changed))
        });
        match result {
            Ok((mut entry, changed)) => {
                if changed {
                    edited.push((index, entry.definition.enabled));
                    entry.definition.enabled = false;
                }
                file.preambles[index] = entry;
            }
            Err(e) => disable(&mut file, index, record, e.to_string()),
        }
    }
    let mut changed = false;
    for (index, enabled) in edited {
        file.preambles[index].definition.enabled = enabled;
        if matches!(composition_violation(&crate::preambles::bundled::resolve_entries(&file.preambles)), Ok(None)) {
            changed = true;
        } else {
            disable(
                &mut file,
                index,
                &records[index],
                "This edit exceeds the combined preamble limit or contains a reserved separator."
                    .into(),
            );
        }
    }
    if changed {
        if file.revision == crate::revisioned_catalog::MAX_REVISION {
            return Err(PreamblePolicy::revision_exhausted_error());
        }
        file.revision += 1;
        let bytes = file.byte_payload()?;
        writer
            .write_bytes(path, &bytes)
            .await
            .map_err(map_catalog_write_error::<PreamblePolicy>)?;
    }
    Ok(file)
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
        .map(String::as_str)
        .collect();
    while let Ok(Some(item)) = entries.next_entry().await {
        let name = item.file_name();
        let id = name.to_string_lossy();
        if retired.contains(id.as_ref()) {
            retire(path, &id).await.unwrap_or_else(warn);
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
    Ok(regular(&path.join("content.txt")).await? || regular(&path.join("script.py")).await?)
}
