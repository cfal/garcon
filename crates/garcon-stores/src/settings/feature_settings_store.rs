use garcon_contract::settings::{
    AgentCommandsFeatureSettings, RemoteFeatureSettings, TranscriptSearchFeatureSettings,
};

use super::store::Mutation;
use super::{SettingsChange, SettingsStore};
use crate::error::StoreResult;

#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsFeaturePatch {
    pub transcript_search: Option<TranscriptSearchFeatureSettings>,
    pub agent_commands: Option<AgentCommandsFeatureSettings>,
}

impl SettingsStore {
    pub fn feature_settings(&self) -> RemoteFeatureSettings {
        if let Some(confirmed) = self.confirmed_snapshot() {
            return confirmed.project_features();
        }
        let mut features = self.snapshot().features;
        features.agent_commands.scripts_enabled = false;
        features.agent_commands.script_policy_configured = false;
        features
    }

    pub async fn set_feature_settings(
        &self,
        patch: SettingsFeaturePatch,
    ) -> StoreResult<RemoteFeatureSettings> {
        self.mutate(|settings| {
            if let Some(transcript_search) = patch.transcript_search {
                settings.features.transcript_search = transcript_search;
            }
            if let Some(mut agent_commands) = patch.agent_commands {
                agent_commands.scripts_enabled = settings.features.agent_commands.scripts_enabled;
                agent_commands.script_policy_configured = false;
                settings.features.agent_commands = agent_commands;
            }
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                settings.project_features(),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }
}

impl super::types::ProjectSettings {
    fn project_features(&self) -> RemoteFeatureSettings {
        let mut features = self.features;
        features.agent_commands.script_policy_configured = self.script_policy_configured();
        features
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

    async fn load_features(root: &Path, features: Value) -> (Value, Value) {
        let path = root.join("project-settings.json");
        std::fs::write(&path, json!({"features": features}).to_string()).unwrap();
        let store = open(root).await;
        let disk: Value = garcon_js::json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        (json!(store.feature_settings()), disk["features"].clone())
    }

    fn default_commands() -> Value {
        json!({"enabled": true, "chatIdDiscovery": true, "sendMessage": true, "startAgent": true,
            "resumeAgent": true, "schedule": true, "tickets": true})
    }

    #[tokio::test]
    async fn persists_the_independent_ticket_command_gate() {
        let root = tempfile::tempdir().unwrap();
        let (loaded, disk) =
            load_features(root.path(), json!({"agentCommands":{"tickets":false}})).await;
        assert_eq!(loaded["agentCommands"]["tickets"], false);
        assert_eq!(loaded["agentCommands"]["enabled"], true);
        assert_eq!(disk["agentCommands"]["tickets"], false);
    }

    #[tokio::test]
    async fn removes_unknown_fields_from_persisted_command_settings() {
        let root = tempfile::tempdir().unwrap();
        let mut commands = default_commands();
        commands["removedCommand"] = json!(true);
        let (loaded, disk) = load_features(
            root.path(),
            json!({"transcriptSearch":{"enabled":false},"agentCommands":commands}),
        )
        .await;
        assert_eq!(loaded["agentCommands"], default_commands());
        assert_eq!(disk["agentCommands"], default_commands());
    }

    #[tokio::test]
    async fn normalizes_malformed_feature_settings_and_persists_the_complete_command_object() {
        let root = tempfile::tempdir().unwrap();
        let (loaded, disk) = load_features(root.path(), json!({
            "transcriptSearch":{"enabled":"yes"},"agentCommands":{"enabled":false,"chatIdDiscovery":"no"}
        })).await;
        let mut commands = default_commands();
        commands["enabled"] = json!(false);
        let expected = json!({"transcriptSearch":{"enabled":false},"agentCommands":commands});
        assert_eq!(loaded, expected);
        assert_eq!(disk, expected);
    }

    #[tokio::test]
    async fn migrates_legacy_chat_id_discovery_without_disabling_other_commands() {
        let root = tempfile::tempdir().unwrap();
        let (loaded, disk) = load_features(
            root.path(),
            json!({
                "transcriptSearch":{"enabled":false},"chatIdDiscovery":{"enabled":false}
            }),
        )
        .await;
        let mut commands = default_commands();
        commands["chatIdDiscovery"] = json!(false);
        assert_eq!(loaded["agentCommands"], commands);
        assert_eq!(disk["agentCommands"], commands);
        assert!(disk.get("chatIdDiscovery").is_none());
    }

    async fn assert_feature_change(patch: SettingsFeaturePatch, expected: Value) {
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
        store.set_feature_settings(patch).await.unwrap();
        assert_eq!(json!(store.feature_settings()), expected);
        assert_eq!(store.snapshot().remote_settings_version, 1);
        assert_eq!(&*events.borrow(), &[SettingsChange::RemoteSettings]);
        assert_eq!(json!(open(root.path()).await.feature_settings()), expected);
    }

    #[tokio::test]
    async fn persists_enabled_and_increments_the_remote_settings_version_once() {
        assert_feature_change(
            SettingsFeaturePatch {
                transcript_search: Some(TranscriptSearchFeatureSettings { enabled: true }),
                agent_commands: None,
            },
            json!({"transcriptSearch":{"enabled":true},"agentCommands":default_commands()}),
        )
        .await;
    }

    #[tokio::test]
    async fn generic_feature_updates_cannot_configure_script_policy() {
        let root = tempfile::tempdir().unwrap();
        let store = open(root.path()).await;
        let settings = store
            .set_feature_settings(SettingsFeaturePatch {
                agent_commands: Some(AgentCommandsFeatureSettings {
                    script_policy_configured: true,
                    scripts_enabled: true,
                    tickets: false,
                    ..store.feature_settings().agent_commands
                }),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!settings.agent_commands.script_policy_configured);
        assert!(!settings.agent_commands.scripts_enabled);
        assert!(!settings.agent_commands.tickets);
        assert!(store.script_policy().unwrap().uses_legacy_categories());
    }

    #[tokio::test]
    async fn persists_the_complete_agent_command_settings_and_emits_one_remote_change() {
        let mut commands = default_commands();
        commands["chatIdDiscovery"] = json!(false);
        commands["sendMessage"] = json!(false);
        assert_feature_change(
            SettingsFeaturePatch {
                transcript_search: None,
                agent_commands: Some(AgentCommandsFeatureSettings {
                    enabled: true,
                    scripts_enabled: false,
                    script_policy_configured: false,
                    chat_id_discovery: false,
                    send_message: false,
                    start_agent: true,
                    resume_agent: true,
                    schedule: true,
                    tickets: true,
                }),
            },
            json!({"transcriptSearch":{"enabled":false},"agentCommands":commands}),
        )
        .await;
    }
}
