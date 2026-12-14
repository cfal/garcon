use std::{collections::HashMap, rc::Rc};

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use serde_json::Value;

use super::{
    SavedChatSearch, SettingsStore,
    order_helpers::{apply_window_reorder, validate_window_reorder},
    store::Mutation,
};
use crate::error::StoreResult;

type Result<T> = StoreResult<T>;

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
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::settings::SettingsStoreOptions;

    #[tokio::test]
    async fn bun_and_rust_read_each_others_saved_searches_without_emitting_settings_changes() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("project-settings.json");
                std::fs::write(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-saved-searches-seed.json"))).unwrap();
                let before: Value = garcon_js::json::from_str(r#"{"searches":[{"id":"a","title":null,"query":"tag:first","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"},{"id":"b","title":null,"query":"tag:second","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"},{"id":"c","title":null,"query":"tag:third","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"}]}"#).unwrap();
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
                assert_eq!(
                    tokio::fs::read_to_string(&path).await.unwrap(),
                    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-saved-searches-seed.json"))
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
                    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-saved-searches-seed.json"))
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
                let after: Value = garcon_js::json::from_str(r#"{"searches":[{"id":"a","title":null,"query":"tag:first","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"},{"id":"c","title":"Third first","query":"tag:third","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"},{"id":"b","title":null,"query":"tag:second","showAsSidebarPill":true,"showInSidebarMenu":false,"showInSearchDialog":false,"createdAt":"2026-11-28T00:00:00.000Z","updatedAt":"2026-11-28T00:00:00.000Z"}]}"#).unwrap();
                let actual = serde_json::to_value(store.saved_searches()).unwrap();
                assert_eq!(actual, after["searches"]);
                let reopened = open(root.path()).await;
                assert_eq!(reopened.saved_searches(), store.saved_searches());
                assert_eq!(after["searches"][0]["id"], "a");
                assert_eq!(after["searches"][1]["id"], "c");
                assert_eq!(after["searches"][1]["title"], "Third first");
                assert_eq!(after["searches"][2]["id"], "b");
            })
            .await;
    }

    const FIRST: &str = "2026-03-27T00:00:00.000Z";

    fn search(id: &str, title: Option<&str>, query: &str) -> SavedChatSearch {
        SavedChatSearch {
            id: id.into(),
            title: title.map(str::to_owned),
            query: query.into(),
            show_as_sidebar_pill: true,
            show_in_sidebar_menu: false,
            show_in_search_dialog: true,
            created_at: FIRST.into(),
            updated_at: FIRST.into(),
        }
    }

    async fn open(root: &Path) -> Rc<SettingsStore> {
        SettingsStore::open(root.to_str().unwrap(), SettingsStoreOptions::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn returns_no_saved_searches_by_default() {
        let root = tempfile::tempdir().unwrap();
        assert!(open(root.path()).await.saved_searches().is_empty());
    }

    #[tokio::test]
    async fn adds_updates_and_removes_saved_searches() {
        let root = tempfile::tempdir().unwrap();
        tokio::task::LocalSet::new()
            .run_until(async {
                let store = open(root.path()).await;
                let search = search("search-1", Some("Unread ops"), "status:unread tag:ops");
                store.add_saved_search(search.clone()).await.unwrap();
                assert_eq!(store.saved_searches(), [search]);

                let updated = store
                    .update_saved_search(
                        "search-1".into(),
                        SavedSearchPatch {
                            title: Some(Some("Active ops".into())),
                            query: Some("status:active tag:ops".into()),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    (updated.title.as_deref(), updated.query.as_str()),
                    (Some("Active ops"), "status:active tag:ops")
                );
                assert!(store.remove_saved_search("search-1".into()).await.unwrap());
                assert!(store.saved_searches().is_empty());
                assert!(!store.remove_saved_search("search-1".into()).await.unwrap());
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_duplicate_saved_search_ids() {
        let root = tempfile::tempdir().unwrap();
        tokio::task::LocalSet::new()
            .run_until(async {
                let store = open(root.path()).await;
                let search = SavedChatSearch {
                    show_as_sidebar_pill: false,
                    show_in_sidebar_menu: true,
                    show_in_search_dialog: false,
                    ..search("search-1", None, "status:active")
                };
                store.add_saved_search(search.clone()).await.unwrap();

                let error: Box<dyn std::error::Error> =
                    store.add_saved_search(search).await.unwrap_err().into();
                let domain = error.downcast_ref::<DomainError>().unwrap();
                assert_eq!(
                    (domain.code.as_str(), domain.status),
                    (ErrorCode::SAVED_SEARCH_ALREADY_EXISTS.as_str(), 409)
                );
                assert_eq!(
                    domain.message,
                    "Saved search with ID search-1 already exists"
                );
                assert_eq!(store.saved_searches().len(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn reorders_saved_searches() {
        let root = tempfile::tempdir().unwrap();
        tokio::task::LocalSet::new()
            .run_until(async {
                let store = open(root.path()).await;
                let entry =
                    |id: &str, query: &str, pill: bool, menu: bool, dialog: bool| SavedChatSearch {
                        show_as_sidebar_pill: pill,
                        show_in_sidebar_menu: menu,
                        show_in_search_dialog: dialog,
                        created_at: "t".into(),
                        updated_at: "t".into(),
                        ..search(id, None, query)
                    };
                for entry in [
                    entry("a", "qa", false, true, false),
                    entry("b", "qb", true, false, false),
                    entry("c", "qc", false, false, true),
                ] {
                    store.add_saved_search(entry).await.unwrap();
                }

                assert!(matches!(
                    store
                        .reorder_saved_searches(&json!(["a", "b", "c"]), &json!(["c", "a", "b"]))
                        .await
                        .unwrap(),
                    Ok(())
                ));
                assert_eq!(
                    store
                        .saved_searches()
                        .iter()
                        .map(|entry| entry.id.as_str())
                        .collect::<Vec<_>>(),
                    ["c", "a", "b"]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn sanitizes_malformed_persisted_saved_searches_on_load() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("project-settings.json"),
            serde_json::to_string_pretty(&json!({
                "ui": {}, "paths": {}, "chatNames": {},
                "savedChatSearches": [
                    { "id": " search-1 ", "title": " My search ", "query": " status:unread ",
                        "showAsSidebarPill": true, "showInSidebarMenu": false, "showInSearchDialog": false,
                        "createdAt": " 2026-03-27T00:00:00.000Z ", "updatedAt": " 2026-03-27T00:00:00.000Z " },
                    null,
                    { "id": "", "query": "missing-id", "createdAt": "t", "updatedAt": "t" },
                    { "id": "no-query", "title": null, "query": "", "createdAt": "t", "updatedAt": "t" },
                    { "id": "no-visibility", "title": "", "query": "status:active", "showAsSidebarPill": false,
                        "showInSidebarMenu": false, "showInSearchDialog": false, "createdAt": "t", "updatedAt": "t" },
                ],
            }))
            .unwrap(),
        )
        .unwrap();

        let store = open(root.path()).await;
        assert_eq!(
            store.saved_searches(),
            [SavedChatSearch {
                show_in_search_dialog: false,
                ..search("search-1", Some("My search"), "status:unread")
            }]
        );
    }
}
