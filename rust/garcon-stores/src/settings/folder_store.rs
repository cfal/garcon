//! Ports `server/controller/settings/folder-store.ts` on the shared settings write lock.

use std::{error::Error, rc::Rc};

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;

use super::{ChatFolder, FolderFilter, SettingsStore, store::Mutation};

#[derive(Default)]
pub struct FolderPatch {
    pub name: Option<String>,
    pub filter: Option<FolderFilter>,
}

impl SettingsStore {
    pub fn folders(&self) -> Vec<ChatFolder> {
        self.snapshot().chat_folders.clone()
    }

    pub async fn add_folder(
        self: &Rc<Self>,
        folder: ChatFolder,
    ) -> Result<ChatFolder, Box<dyn Error>> {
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
    ) -> Result<ChatFolder, Box<dyn Error>> {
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

    pub async fn remove_folder(self: &Rc<Self>, id: String) -> Result<bool, Box<dyn Error>> {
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
    use std::{path::Path, process::Command};

    use garcon_base::domain_error::as_domain_error;
    use serde_json::Value;

    use super::*;

    fn bun(action: &str, path: &Path) -> Value {
        let output = Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/settings-folders.ts"
            ))
            .arg(action)
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        garcon_js::json::from_slice(&output.stdout).unwrap()
    }

    #[tokio::test]
    async fn bun_and_rust_read_each_others_folders_without_settings_notifications() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let before = bun("write", root.path());
                let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
                let _off =
                    store.on_change(Rc::new(|change| panic!("unexpected event: {change:?}")));
                let path = root.path().join("project-settings.json");
                assert_eq!(
                    serde_json::to_value(store.folders()).unwrap(),
                    before["folders"]
                );
                let error = store
                    .add_folder(store.folders()[0].clone())
                    .await
                    .unwrap_err();
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::FOLDER_ALREADY_EXISTS
                );
                assert_eq!(
                    tokio::fs::read_to_string(&path).await.unwrap(),
                    before["disk"].as_str().unwrap()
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
                let after = bun("read", root.path());
                assert_eq!(after["folders"], serde_json::json!([folder]));
                assert_eq!(after["folders"][0]["name"], "Renamed");
                assert_eq!(
                    tokio::fs::read_to_string(path).await.unwrap(),
                    after["disk"].as_str().unwrap()
                );
            })
            .await;
    }
}
