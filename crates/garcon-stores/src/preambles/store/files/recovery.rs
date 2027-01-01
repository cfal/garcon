use super::*;
use crate::catalog_timestamp::CatalogTimestamp;
use crate::preambles::catalog_budget::Violation;
use garcon_contract::preambles::ScriptSource;
use garcon_js::{Clock, SystemClock};

struct Record {
    built_in: bool,
    script: bool,
    digest: String,
}

fn metadata_rows(value: &mut Value) -> Result<Vec<Record>> {
    let rows = value["preambles"]
        .as_array_mut()
        .filter(|rows| rows.len() <= PREAMBLE_CATALOG_MAX_COUNT)
        .ok_or("Invalid preambles")?;
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        if row.get("content").is_some() || row.get("script").is_some() {
            return Err("Unexpected body in preambles.json".into());
        }
        let fields = row.as_object_mut().ok_or("Invalid preamble")?;
        let (script, built_in) = match fields.remove("kind").as_ref().and_then(Value::as_str) {
            Some("text") => (false, false),
            Some("script") => (true, false),
            Some("built-in") => (false, true),
            _ => return Err("Invalid preamble kind".into()),
        };
        let digest = fields
            .remove("sha256")
            .and_then(|v| v.as_str().map(String::from))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("Invalid preamble hash")?;
        records.push(Record {
            script,
            built_in,
            digest,
        });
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
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing preamble folder"))?;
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
        definition.default_arguments = None;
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
    let entry = normalize_stored_preamble(row).ok_or("The preamble file is empty or too long.")?;
    crate::preambles::scripts::validate_definition(&entry.definition)?;
    Ok(entry)
}

pub(in crate::preambles::store) async fn restore(
    path: &Path,
    value: &mut Value,
    version: u8,
    writer: &dyn AtomicBytesWriter,
    failure: Option<String>,
) -> Result<PreamblesFile> {
    let mut records = metadata_rows(value)?;
    let mut file = parse_file(value, version)?;
    if let Some(reason) = failure {
        file.freeze(reason);
    } else if let Err(error) = sync_directory(containing_dir(path)).await {
        file.freeze(format!(
            "Cannot flush the folder containing {}. {error}",
            path.display()
        ));
    }
    let mut changed = false;
    let mut discard = Vec::new();
    let now_ms = SystemClock.now_ms();
    for (index, record) in records.iter_mut().enumerate() {
        let id = file.preambles[index].id.clone();
        if record.built_in {
            if crate::preambles::bundled::mark_built_in(&mut file.preambles[index]) {
                if file.read_only.is_none() {
                    remove_files(path, &id, body_file)
                        .await
                        .unwrap_or_else(warn);
                }
            } else {
                file.preambles[index].built_in = true;
                file.preambles[index].definition.text_error =
                    Some("This built-in preamble is not part of this version of Garcon.".into());
                file.broken.insert(id.clone(), record.digest.clone());
            }
            continue;
        }
        let result = resolve(path, &id, record, file.read_only.is_none())
            .await
            .and_then(|(loaded, pending)| {
                let external_edit = loaded.digest != record.digest;
                if external_edit {
                    changed = true;
                    record.digest = loaded.digest;
                }
                let mut entry = load_entry(&mut value["preambles"][index], record, loaded.text?)?;
                if external_edit {
                    entry.updated_at =
                        CatalogTimestamp::new(now_ms)?.monotonic_iso_after(&entry.updated_at)?;
                }
                if entry.definition.script_error().is_none() {
                    discard.extend(pending);
                }
                Ok(entry)
            });
        match result {
            Ok(entry) => file.preambles[index] = entry,
            Err(e) => {
                create_logger("preambles").warn(&format!("Preamble {id} is unavailable. {e}"));
                if version < FILE_VERSION
                    && !record.script
                    && !matches!(&e, StoreError::Io(err) if err.kind() == io::ErrorKind::NotFound)
                {
                    file.freeze(format!("Cannot read prompt {id}. {e}"));
                }
                disable(&mut file, index, record, e.to_string());
            }
        }
    }
    if version < FILE_VERSION {
        if changed {
            if file.revision == crate::revisioned_catalog::MAX_REVISION {
                file.freeze(PreamblePolicy::revision_exhausted_error().to_string());
            } else {
                file.revision += 1;
            }
        }
        return Ok(file);
    }
    check_composition(&mut file);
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

pub(in crate::preambles::store) fn check_composition(file: &mut PreamblesFile) {
    if matches!(composition_violation(&file.preambles), Ok(None)) {
        return;
    }
    for index in 0..file.preambles.len() {
        if !file.preambles[index].definition.enabled {
            continue;
        }
        let reason = match composition_violation(&file.preambles[..=index]) {
            Ok(None) => continue,
            Ok(Some(Violation::InvalidExpansion)) =>
                "The prompt cannot be expanded with these default arguments".into(),
            Ok(Some(Violation::CombinedLimit { .. })) =>
                "The combined preamble text is too long. Shorten this preamble to use it immediately, or turn off other preambles and restart Garcon.".into(),
            Ok(Some(Violation::FileContextSeparator { .. })) =>
                "The combined preamble text contains a reserved separator. Edit this preamble to remove it.".into(),
            Err(error) => error.to_string(),
        };
        let entry = &mut file.preambles[index];
        entry.definition.text_error = Some(reason);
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
    let revision = file.revision + 1;
    let bytes = encode(file, revision)?;
    if bytes.len() > PREAMBLES_FILE_MAX_BYTES {
        return Err("Edited preambles.json would exceed the maximum file size".into());
    }
    let result = writer.write_bytes(path, &bytes).await;
    if result.is_ok() || result.as_ref().is_err_and(|failure| failure.renamed) {
        file.revision = revision;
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
    let (_, retired) = file.retired_ids();
    let retired: HashSet<_> = retired.iter().map(String::as_str).collect();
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
        if !owned_file(garcon_base::json_file_store::temporary_file_base(&name).unwrap_or(&name))
            || !(name.ends_with(".tmp") || name.ends_with(".new"))
            || !regular(&entry.path()).await?
        {
            return Ok(None);
        }
        files.push(entry.path());
    }
    Ok(Some(files))
}
