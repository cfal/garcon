use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_contract::project_path_preferences::{RemoveProjectPathRequest, project_path_key};
use garcon_contract::project_pins::reconcile_project_pins;
use garcon_contract::settings::{
    GENERATION_UI_SETTING_KEYS, generation_selection_executor_error,
    parse_executor_project_preferences_patch, parse_project_preferences_entry,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::json::Opaque;
use serde_json::{Map, Value, json};

use super::settings_shared::{normalize_ui_settings, record};
use super::startup_recents::{
    INVALID_EXECUTOR_PROJECT_PREFERENCES, normalize_path_settings, stored_project_paths,
    writable_executor_owners, writable_executor_preferences,
};
use super::store::Mutation;
use super::{SettingsChange, SettingsStore};
use crate::error::StoreResult;

impl SettingsStore {
    pub fn ui_settings(&self) -> Opaque {
        self.snapshot().ui.clone()
    }

    pub async fn set_ui_settings(&self, patch: &Map<String, Value>) -> StoreResult<Opaque> {
        for key in GENERATION_UI_SETTING_KEYS {
            if let Some(error) = patch.get(key).and_then(generation_selection_executor_error) {
                return Err(DomainError::new_validation(error).into());
            }
        }
        self.mutate(|settings| {
            let mut updated = record(&settings.ui);
            updated.extend(patch.clone());
            settings.ui = normalize_ui_settings(&Value::Object(updated)).into();
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                settings.ui.clone(),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }

    pub async fn set_path_settings(&self, patch: &Map<String, Value>) -> StoreResult<Opaque> {
        let executor_patches = patch
            .get("byExecutor")
            .map(|raw| {
                parse_executor_project_preferences_patch(raw)
                    .ok_or(INVALID_EXECUTOR_PROJECT_PREFERENCES)
            })
            .transpose()?;
        self.mutate(|settings| {
            let mut updated = record(&settings.paths);
            updated.extend(patch.clone());
            if let Some(requested) = patch
                .get("pinnedProjectPaths")
                .filter(|value| value.is_array())
            {
                let recents = updated.get("recentProjectPaths").unwrap_or(&Value::Null);
                let pins = reconcile_project_pins(
                    &stored_project_paths(&settings.paths["pinnedProjectPaths"]),
                    &stored_project_paths(requested),
                    &stored_project_paths(recents),
                );
                updated.insert("pinnedProjectPaths".into(), json!(pins.pinned_paths));
                updated.insert("recentProjectPaths".into(), json!(pins.recent_paths));
            }
            if let Some(executor_patches) = executor_patches {
                let mut owners = writable_executor_owners(&settings.paths)?;
                for (id, patch) in executor_patches {
                    let mut preferences = writable_executor_preferences(&owners, &id)?;
                    if let Some(path) = patch.default_path {
                        preferences.default_path = Some(path);
                    }
                    if let Some(requested) = patch.pinned_paths {
                        let pins = reconcile_project_pins(
                            &preferences.pinned_paths,
                            &requested,
                            &preferences.recent_paths,
                        );
                        preferences.pinned_paths = pins.pinned_paths;
                        preferences.recent_paths = pins.recent_paths;
                    }
                    owners.insert(id, json!(preferences));
                }
                updated.insert("byExecutor".into(), Value::Object(owners));
            }
            settings.paths = normalize_path_settings(&Value::Object(updated)).into();
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                settings.paths.clone(),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }

    pub async fn remove_project_path(&self, request: &RemoveProjectPathRequest) -> StoreResult<()> {
        let RemoveProjectPathRequest {
            executor_id,
            project_path,
        } = request;
        self.mutate(|settings| {
            let mut paths = record(&settings.paths);
            let removed = if executor_id == LOCAL_EXECUTOR_ID {
                remove_listed_path(
                    &mut paths,
                    ["pinnedProjectPaths", "recentProjectPaths"],
                    project_path,
                )
            } else {
                paths
                    .get_mut("byExecutor")
                    .and_then(|owners| owners.get_mut(executor_id))
                    .filter(|owner| parse_project_preferences_entry(executor_id, owner).is_some())
                    .and_then(Value::as_object_mut)
                    .is_some_and(|owner| {
                        remove_listed_path(owner, ["pinnedPaths", "recentPaths"], project_path)
                    })
            };
            if !removed {
                return Ok(Mutation::Unchanged(()));
            }
            settings.paths = Value::Object(paths).into();
            settings.remote_settings_version += 1;
            Ok(Mutation::Save((), vec![SettingsChange::RemoteSettings]))
        })
        .await
    }
}

fn remove_listed_path(
    owner: &mut Map<String, Value>,
    fields: [&str; 2],
    project_path: &str,
) -> bool {
    let key = project_path_key(project_path);
    let mut removed = false;
    for field in fields {
        if let Some(Value::Array(paths)) = owner.get_mut(field) {
            let before = paths.len();
            paths.retain(|path| {
                path.as_str()
                    .is_none_or(|path| project_path_key(path) != key)
            });
            removed |= paths.len() != before;
        }
    }
    removed
}

#[cfg(test)]
mod tests;
