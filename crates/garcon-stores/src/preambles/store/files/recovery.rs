use super::*;
use crate::preambles::catalog_budget::Violation;
use garcon_contract::preambles::ScriptSource;

struct Record {
    script: bool,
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
        if fields.contains_key("builtIn") {
            return Err("Invalid preamble".into());
        }
        let (script, _) = match fields.remove("kind").as_ref().and_then(Value::as_str) {
            Some("text") => (false, false),
            Some("script") if !fields.contains_key("snippetShortName") => (true, false),
            Some("built-in") => {
                fields.insert("builtIn".into(), true.into());
                (false, true)
            }
            _ => return Err("Invalid preamble kind or snippet name".into()),
        };
        let digest = fields
            .remove("sha256")
            .and_then(|v| v.as_str().map(String::from))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("Invalid preamble hash")?;
        records.push(Record { script, digest });
    }
    Ok(records)
}

pub(super) enum Resolution {
    Current(io::Result<Loaded>),
    Finish(Loaded),
}

impl Body {
    pub(super) async fn resolve(&self, digest: &str) -> io::Result<Resolution> {
        let current = read(&self.current).await;
        if current.as_ref().is_ok_and(|file| file.digest == digest) {
            return Ok(Resolution::Current(current));
        }
        match read(&self.pending).await {
            Ok(pending) if pending.digest == digest => Ok(Resolution::Finish(pending)),
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(Resolution::Current(current)),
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
    let body = Body::new(&dir, if record.script { "script" } else { "text" });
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
        Resolution::Finish(pending) => {
            if writable {
                body.finish().await.unwrap_or_else(warn);
            }
            Ok((pending, None))
        }
        Resolution::Current(current) => Ok((current?, Some(body.pending))),
    }
}

fn disable(file: &mut PreamblesFile, index: usize, record: &Record, reason: String) {
    let entry = &mut file.preambles[index];
    let definition = &mut entry.definition;
    if record.script {
        let source = definition.script.as_deref().unwrap_or_default();
        definition.script = Some(ScriptSource::unavailable(source, reason));
    } else {
        definition.text_error = Some(reason);
    }
    file.broken.insert(entry.id.clone(), record.digest.clone());
}

fn load_entry(row: &mut Value, record: &Record, text: String) -> Result<Preamble> {
    if record.script {
        row["content"] = "".into();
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
        let id = file.preambles[index].id.clone();
        if file.preambles[index].built_in {
            if crate::preambles::bundled::is_shipped_id(&id) {
                file.preambles[index] = crate::preambles::bundled::resolve(&file.preambles[index]);
                if file.read_only.is_none() {
                    remove_bodies(path, &id).await.unwrap_or_else(warn);
                }
            } else {
                file.preambles[index].definition.text_error =
                    Some("This built-in preamble is not part of this version of Garcon.".into());
                file.broken.insert(id.clone(), record.digest.clone());
            }
            continue;
        }
        let result = resolve(path, &id, record, file.read_only.is_none())
            .await
            .and_then(|(loaded, pending)| {
                if loaded.digest != record.digest {
                    changed = true;
                    record.digest = loaded.digest;
                }
                let entry = load_entry(&mut value["preambles"][index], record, loaded.text?)?;
                if entry.definition.script_error().is_none() {
                    discard.extend(pending);
                }
                Ok(entry)
            });
        match result {
            Ok(entry) => file.preambles[index] = entry,
            Err(e) => {
                create_logger("preambles").warn(&format!("Preamble {id} is unavailable. {e}"));
                disable(&mut file, index, record, e.to_string());
            }
        }
    }
    check_composition(&mut file, &records);
    if file.read_only.is_none() {
        if changed && let Err(error) = save_edits(path, writer, &mut file).await {
            file.freeze(format!("Cannot save edits to {}. {error}", path.display()));
        } else {
            for pending in discard {
                remove(&pending).await.unwrap_or_else(warn);
            }
        }
    }
    Ok(file)
}

fn check_composition(file: &mut PreamblesFile, records: &[Record]) {
    if matches!(composition_violation(&file.preambles), Ok(None)) {
        return;
    }
    for (index, record) in records.iter().enumerate() {
        if !file.preambles[index].definition.enabled {
            continue;
        }
        let reason = match composition_violation(&file.preambles[..=index]) {
            Ok(None) => continue,
            Ok(Some(Violation::CombinedLimit { .. })) =>
                "The combined preamble text is too long. Shorten this preamble to use it immediately, or turn off other preambles and restart Garcon.".into(),
            Ok(Some(Violation::FileContextSeparator { .. })) =>
                "The combined preamble text contains a reserved separator. Edit this preamble to remove it.".into(),
            Err(error) => error.to_string(),
        };
        let entry = &mut file.preambles[index];
        entry.definition.text_error = Some(reason);
        file.broken.insert(entry.id.clone(), record.digest.clone());
    }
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
