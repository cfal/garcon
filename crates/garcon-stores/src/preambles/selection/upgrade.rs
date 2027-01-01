use std::{io::ErrorKind, path::Path};

use garcon_base::json_file_store::{FileAccess, JsonFileStore, JsonWriteOptions};
use garcon_base::log::{Logger, create_logger};
use garcon_base::path_boundary::realpath;
use garcon_contract::{
    executor_path::{is_canonical_executor_path, to_executor_path},
    executors::{LOCAL_EXECUTOR_ID, effective_executor_id},
    preambles::{Preamble, PreambleScope, split_preamble_selection},
};
use serde_json::Value;

use super::{Result, preamble_lookup};
use crate::preambles::matching::project_matches;

async fn resolved_project(target: &Value) -> String {
    let path = target["projectPath"].as_str().unwrap_or_default();
    if effective_executor_id(target["executorId"].as_str()) == LOCAL_EXECUTOR_ID
        && let Ok(real) = realpath(path).await
        && let Ok(real) = real.into_os_string().into_string()
    {
        return to_executor_path(&real, None);
    }
    if is_canonical_executor_path(path) {
        return path.to_owned();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { path } else { trimmed }.to_owned()
}

pub async fn remove_skipped_selections(workspace: &Path, entries: &[Preamble]) -> Result<()> {
    if entries
        .iter()
        .all(|entry| matches!(entry.definition.scope, PreambleScope::Global))
    {
        return Ok(());
    }
    let lookup = preamble_lookup(entries, entries.len());
    for name in ["chats.json", "scheduled-prompts.json"] {
        let path = workspace.join(name);
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let mut file: Value = garcon_js::json::from_strict_slice(&bytes)
            .map_err(|_| format!("Cannot update selections in {name}: invalid JSON"))?;
        let mut changed = false;
        let mut clean = |row: &mut Value, key: &str, project: &str, owner: &str| {
            let executor = row["executorId"].as_str().map(str::to_owned);
            let Some(ids) = row
                .get_mut(key)
                .and_then(|choice| choice.get_mut("orderedPreambleIds"))
                .and_then(Value::as_array_mut)
            else {
                return;
            };
            let count = ids.len();
            ids.retain(|id| {
                id.as_str()
                    .and_then(split_preamble_selection)
                    .and_then(|(base, _)| lookup(base))
                    .is_none_or(|entry| {
                        if project_matches(entry, project, executor.as_deref()) {
                            return true;
                        }
                        create_logger("preambles").warn(&format!(
                            "Removed {} from {owner} because its project rules do not include {project} on {}.",
                            entry.id,
                            effective_executor_id(executor.as_deref())
                        ));
                        false
                    })
            });
            changed |= ids.len() != count;
        };
        if name == "chats.json" {
            if let Some(sessions) = file.get_mut("sessions").and_then(Value::as_object_mut) {
                for (id, chat) in sessions {
                    if chat["preambleSelection"]["orderedPreambleIds"]
                        .as_array()
                        .is_none_or(Vec::is_empty)
                    {
                        continue;
                    }
                    let project = resolved_project(chat).await;
                    clean(chat, "preambleSelection", &project, &format!("chat {id}"));
                }
            }
        } else if let Some(prompts) = file.get_mut("prompts").and_then(Value::as_array_mut) {
            for prompt in prompts {
                let owner = format!("scheduled prompt {}", prompt["id"]);
                let target = &mut prompt["target"];
                if target["type"] == "new-chat" && target["preambleChoice"]["mode"] == "explicit" {
                    let project = resolved_project(target).await;
                    clean(target, "preambleChoice", &project, &owner);
                }
            }
        }
        if changed {
            JsonFileStore::default()
                .write_json_file_atomic(
                    &path,
                    &file,
                    JsonWriteOptions {
                        access: FileAccess::OwnerOnly,
                        trailing_newline: None,
                    },
                )
                .await?;
        }
    }
    Ok(())
}
