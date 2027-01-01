use super::*;
use garcon_contract::{preambles::PREAMBLE_CONTENT_MAX_LENGTH, snippets::is_snippet_short_name};
use garcon_js::utf16;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Error, ErrorKind};
use tokio::io::AsyncReadExt;

async fn read_catalog(path: &Path) -> std::io::Result<Option<String>> {
    if !files::regular(path).await? {
        return Ok(None);
    }
    let file = fs::File::open(path).await?;
    let mut text = String::new();
    let limit = PREAMBLES_FILE_MAX_BYTES as u64;
    if file.metadata().await?.len() <= limit {
        file.take(limit + 1).read_to_string(&mut text).await?;
        if text.len() <= PREAMBLES_FILE_MAX_BYTES {
            return Ok(Some(text));
        }
    }
    Err(Error::new(
        ErrorKind::InvalidData,
        format!("{} exceeds the maximum file size", path.display()),
    ))
}

fn frozen(path: &Path, error: impl std::fmt::Display) -> PreamblesFile {
    let mut empty = PreamblesFile::default();
    empty.freeze(format!("Cannot convert {}. {error}", path.display()));
    empty
}

pub(super) async fn load(path: &Path, writer: &dyn AtomicBytesWriter) -> Result<PreamblesFile> {
    let raw = match read_catalog(path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::InvalidData => return Err(error.into()),
        Err(error) => return Ok(frozen(path, error)),
    };
    let file = if let Some(raw) = &raw {
        let mut value = parse_stored_json(raw, "preambles.json")?.into_value();
        let version = file_version(&value)?;
        if version == FILE_VERSION {
            return files::restore(path, &mut value, version, writer, None).await;
        }
        if let Some(rows) = value["preambles"].as_array_mut() {
            for row in rows {
                if !is_snippet_short_name(&row["snippetShortName"])
                    && let Some(fields) = row.as_object_mut()
                {
                    fields.remove("snippetShortName");
                }
            }
        }
        let legacy = if version < 3 {
            let mut file = parse_file(&value, version)?;
            escape_literals(&mut file);
            if composition_violation(&file.preambles)?.is_some() {
                return Err(
                    "preambles.json contains an invalid combined preamble composition".into(),
                );
            }
            Some(file)
        } else {
            None
        };
        let backup = path.with_file_name(format!("preambles.v{version}.json"));
        let failure = files::keep(writer, &backup, raw.as_bytes())
            .await
            .err()
            .map(|e| {
                format!(
                    "Cannot convert {}. Cannot save {}. {e}",
                    path.display(),
                    backup.display()
                )
            });
        match legacy {
            Some(mut file) => {
                if let Some(reason) = failure {
                    file.freeze(reason);
                }
                file
            }
            None => files::restore(path, &mut value, version, writer, failure).await?,
        }
    } else {
        PreamblesFile::default()
    };
    let mut current = file.clone();
    if file.version >= 3 {
        escape_literals(&mut current);
        files::check_composition(&mut current);
    }
    if raw.is_some()
        && let Err(error) = crate::preambles::selection::remove_skipped_selections(
            garcon_base::json_file_store::containing_dir(path),
            &current.preambles,
        )
        .await
    {
        let reason = format!("Cannot update snippet selections. {error}");
        for entry in &mut current.preambles {
            if !matches!(entry.definition.scope, PreambleScope::Global) {
                if let Some(source) = &mut entry.definition.script {
                    entry.definition.text_error = None;
                    *source = garcon_contract::preambles::ScriptSource::unavailable(
                        source,
                        reason.clone(),
                    );
                } else {
                    entry.definition.text_error = Some(reason.clone());
                }
            }
        }
        current.freeze(reason);
    }
    if current.read_only.is_none() {
        match convert(path, writer, raw.is_some(), &file, current.clone()).await {
            Ok(converted) => return Ok(converted),
            Err(error) => current.freeze(format!("Cannot convert {}. {error}", path.display())),
        }
    }
    current.assign_names(current.preambles.len());
    Ok(current)
}

fn escape_literals(next: &mut PreamblesFile) {
    let mut failure = None;
    for entry in &mut next.preambles {
        if entry.built_in || entry.definition.script.is_some() {
            continue;
        }
        let text = &mut entry.definition.content;
        let escaped = text
            .replace("{{arguments}}", r"\{{arguments}}")
            .replace("{{project_path}}", r"\{{project_path}}");
        if utf16::len(&escaped) > PREAMBLE_CONTENT_MAX_LENGTH {
            let reason = format!(
                "Escaping literal variables makes {} too long",
                entry.definition.title
            );
            entry.definition.text_error = Some(reason.clone());
            failure = Some(reason);
        } else if *text != escaped {
            *text = escaped;
            next.broken.remove(&entry.id);
        }
    }
    if let Some(reason) = failure {
        next.freeze(reason);
    }
}

async fn convert(
    path: &Path,
    writer: &dyn AtomicBytesWriter,
    existing: bool,
    before: &PreamblesFile,
    mut next: PreamblesFile,
) -> Result<PreamblesFile> {
    let snippets = path.with_file_name("snippets.json");
    match read_catalog(&snippets).await {
        Ok(Some(text)) => import_snippets(&mut next, &text)
            .map_err(|e| format!("Cannot import {}. {e}", snippets.display()))?,
        Ok(None) if !existing => return Ok(next),
        Ok(None) => {}
        Err(error) => return Err(format!("Cannot read {}. {error}", snippets.display()).into()),
    }
    next.assign_names(next.preambles.len());
    next.version = FILE_VERSION;
    files::convert(writer, path, before, &next).await?;
    Ok(next)
}

fn replacement_id(file: &PreamblesFile, row: &Value, name: &str) -> String {
    for attempt in 0u32.. {
        let bytes = Sha256::digest(format!("{}:{name}:{attempt}", row["id"]));
        let id = uuid::Builder::from_random_bytes(std::array::from_fn(|index| bytes[index]))
            .into_uuid()
            .to_string();
        if file.assert_available_id(&id).is_ok() {
            return id;
        }
    }
    unreachable!()
}

fn import_snippets(file: &mut PreamblesFile, text: &str) -> Result<()> {
    let value = parse_stored_json(text, "snippets.json")?.into_value();
    let version = json::as_number(&value["version"]);
    if !matches!(version, Some(1.0 | 2.0)) {
        return Err("Unsupported snippets.json version".into());
    }
    let entries = value["snippets"]
        .as_array()
        .ok_or("Expected a list of snippets")?;
    let mut names: HashSet<_> = file
        .preambles
        .iter()
        .filter_map(|entry| entry.definition.snippet_short_name.clone())
        .collect();
    for row in entries {
        file.assert_create_bounds()?;
        let name = row["shortName"].as_str().ok_or("Missing snippet name")?;
        let id = row["id"]
            .as_str()
            .filter(|id| is_preamble_id(&row["id"]) && file.assert_available_id(id).is_ok())
            .map(str::to_owned)
            .unwrap_or_else(|| replacement_id(file, row, name));
        let mut prompt = json!({
            "id":id, "enabled":false, "title":name, "content":row["template"],
            "scope":{"type":"global"}, "createdAt":row["createdAt"],"updatedAt":row["updatedAt"],
        });
        if version == Some(2.0) {
            prompt["defaultArguments"] = row["defaultArguments"].clone();
        }
        if is_snippet_short_name(&row["shortName"]) && names.insert(name.to_owned()) {
            prompt["snippetShortName"] = name.into();
        }
        file.preambles
            .push(normalize_preamble(&prompt).ok_or_else(|| format!("Invalid snippet {name}"))?);
    }
    Ok(())
}
