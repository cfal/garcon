use garcon_contract::settings::{RemoteFeatureSettings, TranscriptSearchFeatureSettings};

use super::store::Mutation;
use super::{SettingsChange, SettingsStore};
use crate::error::StoreResult;

impl SettingsStore {
    pub fn feature_settings(&self) -> RemoteFeatureSettings {
        self.snapshot().features
    }

    pub async fn set_transcript_search_enabled(
        &self,
        enabled: bool,
    ) -> StoreResult<RemoteFeatureSettings> {
        self.mutate(|settings| {
            settings.features.transcript_search = TranscriptSearchFeatureSettings { enabled };
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                settings.features,
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::Path, rc::Rc};

    use serde_json::{Value, json};

    use super::*;

    async fn open(root: &Path) -> Rc<SettingsStore> {
        SettingsStore::open(root.to_str().unwrap(), Default::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn strips_retired_features_and_preserves_search_on_reopen() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project-settings.json");
        let mut saved = json!(open(root.path()).await.snapshot().as_ref());
        saved["features"] =
            json!({"automation":{"manualStarts":false},"transcriptSearch":{"enabled":true}});
        tokio::fs::write(&file, saved.to_string()).await.unwrap();
        let store = open(root.path()).await;
        assert!(store.feature_settings().transcript_search.enabled);
        let persisted: Value =
            garcon_js::json::from_slice(&tokio::fs::read(file).await.unwrap()).unwrap();
        assert_eq!(
            persisted["features"],
            json!({"transcriptSearch":{"enabled":true}})
        );
    }

    #[tokio::test]
    async fn persists_enabled_and_increments_the_remote_settings_version_once() {
        let expected = json!({"transcriptSearch":{"enabled":true}});
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path()).await;
        let events = Rc::new(RefCell::new(Vec::new()));
        let _stop = store.on_change({
            let events = Rc::clone(&events);
            Rc::new(move |change| {
                events.borrow_mut().push(change.clone());
                Ok(())
            })
        });
        store.set_transcript_search_enabled(true).await.unwrap();
        assert_eq!(json!(store.feature_settings()), expected);
        assert_eq!(store.snapshot().remote_settings_version, 1);
        assert_eq!(&*events.borrow(), &[SettingsChange::RemoteSettings]);
        assert_eq!(json!(open(root.path()).await.feature_settings()), expected);
    }
}
