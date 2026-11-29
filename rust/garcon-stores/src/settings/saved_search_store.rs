//! Ports `server/controller/settings/saved-search-store.ts`.

use std::{collections::HashMap, error::Error, rc::Rc};

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use serde_json::Value;

use super::{
    SavedChatSearch, SettingsStore,
    order_helpers::{apply_window_reorder, validate_window_reorder},
    store::Mutation,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default)]
pub struct SavedSearchPatch {
    pub title: Option<Option<String>>,
    pub query: Option<String>,
    pub show_as_sidebar_pill: Option<bool>,
    pub show_in_sidebar_menu: Option<bool>,
    pub show_in_search_dialog: Option<bool>,
    pub updated_at: Option<String>,
}

impl SettingsStore {
    pub fn saved_searches(&self) -> Vec<SavedChatSearch> {
        self.snapshot().saved_chat_searches.clone()
    }

    pub async fn add_saved_search(
        self: &Rc<Self>,
        search: SavedChatSearch,
    ) -> Result<SavedChatSearch> {
        self.mutate_detached(move |settings| {
            if settings
                .saved_chat_searches
                .iter()
                .any(|entry| entry.id == search.id)
            {
                return Err(DomainError::new(
                    ErrorCode::SAVED_SEARCH_ALREADY_EXISTS,
                    format!("Saved search with ID {} already exists", search.id),
                    409,
                    false,
                )
                .into());
            }
            settings.saved_chat_searches.push(search.clone());
            Ok(Mutation::Save(search, Vec::new()))
        })
        .await
    }

    pub async fn update_saved_search(
        self: &Rc<Self>,
        id: String,
        patch: SavedSearchPatch,
    ) -> Result<SavedChatSearch> {
        self.mutate_detached(move |settings| {
            let search = settings
                .saved_chat_searches
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| {
                    DomainError::new(
                        ErrorCode::SAVED_SEARCH_NOT_FOUND,
                        if id.is_empty() {
                            "Saved search not found".into()
                        } else {
                            format!("Saved search not found: {id}")
                        },
                        404,
                        false,
                    )
                })?;
            if let Some(value) = patch.title {
                search.title = value;
            }
            if let Some(value) = patch.query {
                search.query = value;
            }
            if let Some(value) = patch.show_as_sidebar_pill {
                search.show_as_sidebar_pill = value;
            }
            if let Some(value) = patch.show_in_sidebar_menu {
                search.show_in_sidebar_menu = value;
            }
            if let Some(value) = patch.show_in_search_dialog {
                search.show_in_search_dialog = value;
            }
            if let Some(value) = patch.updated_at {
                search.updated_at = value;
            }
            Ok(Mutation::Save(search.clone(), Vec::new()))
        })
        .await
    }

    pub async fn remove_saved_search(self: &Rc<Self>, id: String) -> Result<bool> {
        self.mutate_detached(move |settings| {
            let before = settings.saved_chat_searches.len();
            settings.saved_chat_searches.retain(|entry| entry.id != id);
            if settings.saved_chat_searches.len() == before {
                return Ok(Mutation::Unchanged(false));
            }
            Ok(Mutation::Save(true, Vec::new()))
        })
        .await
    }

    pub async fn reorder_saved_searches(
        self: &Rc<Self>,
        old_order: &Value,
        new_order: &Value,
    ) -> Result<std::result::Result<(), &'static str>> {
        let (old_order, new_order) = match validate_window_reorder(old_order, new_order) {
            Ok(orders) => orders,
            Err(error) => return Ok(Err(error)),
        };
        self.mutate_detached(move |settings| {
            let current: Vec<_> = settings
                .saved_chat_searches
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            let Some(ordered) = apply_window_reorder(&current, &old_order, new_order) else {
                return Ok(Mutation::Unchanged(Err(
                    "oldOrder is not a contiguous subsequence of the current list",
                )));
            };
            let by_id: HashMap<_, _> = settings
                .saved_chat_searches
                .iter()
                .map(|entry| (entry.id.as_str(), entry))
                .collect();
            settings.saved_chat_searches = ordered
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied().cloned())
                .collect();
            Ok(Mutation::Save(Ok(()), Vec::new()))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, process::Command};

    use serde_json::json;

    use super::*;
    use crate::settings::SettingsStoreOptions;

    fn bun(action: &str, path: &Path) -> Value {
        let result = Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/settings-saved-searches.ts"
            ))
            .arg(action)
            .arg(path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        garcon_js::json::from_slice(&result.stdout).unwrap()
    }

    #[tokio::test]
    async fn bun_and_rust_read_each_others_saved_searches_without_emitting_settings_changes() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let before = bun("write", root.path());
                let store = SettingsStore::open(
                    root.path().to_str().unwrap(),
                    SettingsStoreOptions::default(),
                )
                .await
                .unwrap();
                let stop =
                    store.on_change(Rc::new(|change| panic!("unexpected event: {change:?}")));
                assert_eq!(
                    serde_json::to_value(store.saved_searches()).unwrap(),
                    before["searches"]
                );
                let path = root.path().join("project-settings.json");
                assert_eq!(
                    tokio::fs::read_to_string(&path).await.unwrap(),
                    before["disk"].as_str().unwrap()
                );
                assert_eq!(
                    store
                        .reorder_saved_searches(&json!(["a", "c"]), &json!(["c", "a"]))
                        .await
                        .unwrap(),
                    Err("oldOrder is not a contiguous subsequence of the current list"),
                );
                assert_eq!(
                    tokio::fs::read_to_string(&path).await.unwrap(),
                    before["disk"].as_str().unwrap()
                );
                store
                    .reorder_saved_searches(&json!([" b ", "c", "b", 0]), &json!(["c", "b"]))
                    .await
                    .unwrap()
                    .unwrap();
                store
                    .update_saved_search(
                        "c".into(),
                        SavedSearchPatch {
                            title: Some(Some("Third first".into())),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                drop(stop);
                let after = bun("read", root.path());
                assert_eq!(
                    serde_json::to_value(store.saved_searches()).unwrap(),
                    after["searches"]
                );
                assert_eq!(
                    tokio::fs::read_to_string(path).await.unwrap(),
                    after["disk"].as_str().unwrap()
                );
                assert_eq!(after["searches"][0]["id"], "a");
                assert_eq!(after["searches"][1]["id"], "c");
                assert_eq!(after["searches"][1]["title"], "Third first");
                assert_eq!(after["searches"][2]["id"], "b");
            })
            .await;
    }
}
