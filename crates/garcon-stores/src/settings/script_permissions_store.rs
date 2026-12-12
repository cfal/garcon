use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    script_permissions::{
        CliDefaults, ScriptDefaults, ScriptPermissionKey, ScriptPermissionValue,
        SetWorkspaceScriptPermissionsRequest, WorkspaceScriptPermissions,
        WorkspaceScriptPolicySnapshot,
    },
    settings::AgentCommandsFeatureSettings,
};

use super::{SettingsChange, SettingsStore, store::Mutation, types::ProjectSettings};
use crate::error::StoreResult;

impl SettingsStore {
    pub fn cli_defaults(&self) -> Option<CliDefaults> {
        self.confirmed_snapshot()
            .map(|settings| policy(&settings).cli_defaults)
    }

    pub fn script_policy(&self) -> Option<WorkspaceScriptPolicySnapshot> {
        self.confirmed_snapshot().map(|settings| project(&settings))
    }

    pub async fn set_script_policy(
        self: &Rc<Self>,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> StoreResult<WorkspaceScriptPolicySnapshot> {
        self.mutate_detached(move |settings| {
            if request.policy_revision != settings.remote_settings_version.to_string() {
                return Err(DomainError::new(
                    ErrorCode::SCRIPT_POLICY_CHANGED,
                    "Workspace script policy changed",
                    409,
                    false,
                )
                .into());
            }
            let next = request.into_policy();
            if settings.script_permissions.as_ref() == Some(&next) {
                return Ok(Mutation::Unchanged(project(settings)));
            }
            settings.script_permissions = Some(next);
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                project(settings),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }
}

fn project(settings: &ProjectSettings) -> WorkspaceScriptPolicySnapshot {
    let policy = policy(settings);
    WorkspaceScriptPolicySnapshot {
        master_enabled: settings.features.agent_commands.enabled,
        scripts_enabled: policy.scripts_enabled,
        script_defaults: policy.script_defaults,
        local_script_limits: policy.local_script_limits,
        cli_defaults: policy.cli_defaults,
        policy_revision: settings.remote_settings_version.to_string(),
    }
}

fn policy(settings: &ProjectSettings) -> WorkspaceScriptPermissions {
    settings
        .script_permissions
        .clone()
        .unwrap_or_else(|| WorkspaceScriptPermissions {
            script_defaults: legacy_script_defaults(settings.features.agent_commands),
            ..Default::default()
        })
}

pub(super) fn legacy_script_defaults(commands: AgentCommandsFeatureSettings) -> ScriptDefaults {
    use ScriptPermissionKey as Key;
    let rules = [
        (Key::ChatId, commands.chat_id_discovery),
        (Key::SendMessage, commands.send_message),
        (Key::StartAgent, commands.start_agent),
        (Key::CopyHistory, commands.start_agent),
        (Key::ResumeAgent, commands.resume_agent),
        (Key::Schedule, commands.schedule),
        (Key::ReadTickets, commands.tickets),
        (Key::WriteTickets, commands.tickets),
    ]
    .into_iter()
    .filter_map(|(key, enabled)| (!enabled).then_some((key, ScriptPermissionValue::Deny)))
    .collect::<std::collections::BTreeMap<_, _>>();
    ScriptDefaults::try_from(rules).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use garcon_contract::script_permissions::{CliPermissionKey, CliPermissionValue};
    use serde_json::json;
    use tokio::task::LocalSet;

    use super::*;
    use crate::settings::SettingsFeaturePatch;

    #[tokio::test]
    async fn legacy_denials_migrate_and_only_cas_can_change_the_new_policy() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().to_str().unwrap();
            std::fs::write(root.path().join("project-settings.json"),
                json!({"features":{"agentCommands":{"tickets": false, "scriptsEnabled": true}}}).to_string()).unwrap();
            let settings = SettingsStore::open(path, Default::default()).await.unwrap();
            let initial = settings.script_policy().unwrap();
            assert!(!initial.scripts_enabled);
            assert_eq!(initial.script_defaults.get(ScriptPermissionKey::WriteTickets), ScriptPermissionValue::Deny);
            assert_eq!(initial.script_defaults.get(ScriptPermissionKey::Schedule), ScriptPermissionValue::Ask);
            let request = SetWorkspaceScriptPermissionsRequest {
                policy_revision: initial.policy_revision,
                scripts_enabled: true,
                script_defaults: initial.script_defaults,
                local_script_limits: Default::default(),
                cli_defaults: CliDefaults {
                    rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)].into(),
                    ..Default::default()
                },
            };
            let saved = settings.set_script_policy(request.clone()).await.unwrap();
            assert!(saved.scripts_enabled);
            assert!(settings.feature_settings().agent_commands.scripts_enabled);
            assert!(settings.set_script_policy(request).await.is_err());
            settings.set_feature_settings(SettingsFeaturePatch {
                agent_commands: Some(AgentCommandsFeatureSettings {
                    scripts_enabled: false,
                    ..settings.feature_settings().agent_commands
                }),
                ..Default::default()
            }).await.unwrap();
            let reopened = SettingsStore::open(path, Default::default()).await.unwrap();
            let confirmed = reopened.script_policy().unwrap();
            assert!(confirmed.scripts_enabled);
            assert_eq!(confirmed.script_defaults, saved.script_defaults);
            assert_eq!(confirmed.cli_defaults, saved.cli_defaults);
        }).await;
    }
}
