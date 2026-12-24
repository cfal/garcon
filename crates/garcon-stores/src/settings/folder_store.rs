use std::rc::Rc;

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;

use super::{ChatFolder, FolderFilter, SettingsStore, store::Mutation};
use crate::error::StoreResult;

#[derive(Default)]
pub struct FolderPatch {
    pub name: Option<String>,
    pub filter: Option<FolderFilter>,
}

impl SettingsStore {
    pub fn folders(&self) -> Vec<ChatFolder> {
        self.snapshot().chat_folders.clone()
    }

    pub async fn add_folder(self: &Rc<Self>, folder: ChatFolder) -> StoreResult<ChatFolder> {
        self.mutate_detached(move |settings| {
            if settings
                .chat_folders
                .iter()
                .any(|entry| entry.id == folder.id)
            {
                return Err(DomainError::new(
                    ErrorCode::FOLDER_ALREADY_EXISTS,
                    format!("Folder with ID {} already exists", folder.id),
                    409,
                    false,
                )
                .into());
            }
            settings.chat_folders.push(folder.clone());
            Ok(Mutation::Save(folder, Vec::new()))
        })
        .await
    }

    pub async fn update_folder(
        self: &Rc<Self>,
        id: String,
        patch: FolderPatch,
    ) -> StoreResult<ChatFolder> {
        self.mutate_detached(move |settings| {
            let folder = settings
                .chat_folders
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| {
                    DomainError::new(
                        ErrorCode::FOLDER_NOT_FOUND,
                        if id.is_empty() {
                            "Folder not found".into()
                        } else {
                            format!("Folder not found: {id}")
                        },
                        404,
                        false,
                    )
                })?;
            if let Some(name) = patch.name {
                folder.name = name;
            }
            if let Some(filter) = patch.filter {
                folder.filter = filter;
            }
            Ok(Mutation::Save(folder.clone(), Vec::new()))
        })
        .await
    }

    pub async fn remove_folder(self: &Rc<Self>, id: String) -> StoreResult<bool> {
        self.mutate_detached(move |settings| {
            let before = settings.chat_folders.len();
            settings.chat_folders.retain(|entry| entry.id != id);
            if settings.chat_folders.len() == before {
                return Ok(Mutation::Unchanged(false));
            }
            Ok(Mutation::Save(true, Vec::new()))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use garcon_interface::domain_error::as_domain_error;
    use serde_json::{Value, json};

    use super::*;

    async fn open(root: &Path) -> Rc<SettingsStore> {
        SettingsStore::open(root.to_str().unwrap(), Default::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn returns_no_folders_by_default() {
        let root = tempfile::tempdir().unwrap();
        assert!(open(root.path()).await.folders().is_empty());
    }

    #[tokio::test]
    async fn adds_updates_and_removes_folders() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = open(root.path()).await;
                let mut folder = ChatFolder {
                    id: "folder-1".into(),
                    name: "Pinned bugs".into(),
                    filter: FolderFilter {
                        text_tokens: vec!["bug".into()],
                        tags: vec!["triage".into()],
                        agents: vec!["codex".into()],
                        models: vec!["gpt-5.4".into()],
                        status: None,
                    },
                    created_at: "2026-03-27T00:00:00.000Z".into(),
                };
                store.add_folder(folder.clone()).await.unwrap();
                assert_eq!(store.folders(), [folder.clone()]);

                folder.name = "Pinned reviews".into();
                folder.filter.text_tokens = vec!["review".into()];
                folder.filter.agents = vec!["claude".into()];
                folder.filter.models.clear();
                let updated = store
                    .update_folder(
                        folder.id.clone(),
                        FolderPatch {
                            name: Some(folder.name.clone()),
                            filter: Some(folder.filter.clone()),
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(updated, folder);
                assert_eq!(open(root.path()).await.folders(), [folder.clone()]);
                assert!(store.remove_folder(folder.id).await.unwrap());
                assert!(store.folders().is_empty());
                assert!(open(root.path()).await.folders().is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_duplicate_folder_ids() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = open(root.path()).await;
                let folder = ChatFolder {
                    id: "folder-1".into(),
                    name: "Pinned bugs".into(),
                    filter: FolderFilter::default(),
                    created_at: "2026-03-27T00:00:00.000Z".into(),
                };
                store.add_folder(folder.clone()).await.unwrap();
                let error = store.add_folder(folder).await.unwrap_err();
                assert_eq!(error.to_string(), "Folder with ID folder-1 already exists");
            })
            .await;
    }

    #[tokio::test]
    async fn sanitizes_malformed_persisted_folders_on_load() {
        let root = tempfile::tempdir().unwrap();
        let data = json!({"chatFolders": [{
            "id": " folder-1 ", "name": " Saved unread ",
            "filter": {"textTokens": [" follow-up ", 7], "tags": [" ops ", null],
                "agents": [" codex "], "models": [" gpt-5 "], "status": " unread "},
            "createdAt": " 2026-03-27T00:00:00.000Z "
        }, null, {"id": "", "name": "Missing id", "filter": {},
            "createdAt": "2026-03-27T00:00:00.000Z"}]});
        std::fs::write(root.path().join("project-settings.json"), data.to_string()).unwrap();

        let store = open(root.path()).await;
        assert_eq!(
            serde_json::to_value(store.folders()).unwrap(),
            json!([{
                "id": "folder-1", "name": "Saved unread",
                "filter": {"textTokens": ["follow-up"], "tags": ["ops"],
                    "agents": ["codex"], "models": ["gpt-5"], "status": "unread"},
                "createdAt": "2026-03-27T00:00:00.000Z"
            }])
        );
    }

    #[tokio::test]
    async fn bun_and_rust_read_each_others_folders_without_settings_notifications() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("project-settings.json");
                std::fs::write(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-folders-seed.json"))).unwrap();
                let before: Value = garcon_js::json::from_str(r#"{"folders":[{"id":"first","name":"Keep","filter":{"textTokens":["review"],"tags":[],"agents":[],"models":[]},"createdAt":"2026-11-28T00:00:00.000Z"},{"id":"second","name":"Remove","filter":{"textTokens":["review"],"tags":[],"agents":[],"models":[]},"createdAt":"2026-11-28T00:00:00.000Z"}]}"#).unwrap();
                let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
                let _off =
                    store.on_change(Rc::new(|change| panic!("unexpected event: {change:?}")));
                assert_eq!(
                    serde_json::to_value(store.folders()).unwrap(),
                    before["folders"]
                );
                let error: Box<dyn std::error::Error> = store
                    .add_folder(store.folders()[0].clone())
                    .await
                    .unwrap_err().into();
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::FOLDER_ALREADY_EXISTS
                );
                assert_eq!(
                    tokio::fs::read_to_string(&path).await.unwrap(),
                    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-folders-seed.json"))
                );
                assert!(store.remove_folder("second".into()).await.unwrap());
                let folder = store
                    .update_folder(
                        "first".into(),
                        FolderPatch {
                            name: Some("Renamed".into()),
                            filter: Some(FolderFilter {
                                agents: vec!["codex".into()],
                                ..Default::default()
                            }),
                        },
                    )
                    .await
                    .unwrap();
                let after: Value = garcon_js::json::from_str(r#"{"folders":[{"id":"first","name":"Renamed","filter":{"textTokens":[],"tags":[],"agents":["codex"],"models":[]},"createdAt":"2026-11-28T00:00:00.000Z"}]}"#).unwrap();
                assert_eq!(after["folders"], serde_json::json!([folder]));
                assert_eq!(after["folders"][0]["name"], "Renamed");
                let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default()).await.unwrap();
                assert_eq!(serde_json::to_value(reopened.folders()).unwrap(), after["folders"]);
            })
            .await;
    }
}
