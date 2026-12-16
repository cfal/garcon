use std::rc::Rc;

use garcon_contract::{
    error_codes::ErrorCode,
    script_permissions::{
        CliDefaults, ScriptDefaults, ScriptPermissionKey, ScriptPermissionValue,
        SetWorkspaceScriptPermissionsRequest, WorkspaceScriptPermissions,
        WorkspaceScriptPolicySnapshot,
    },
    settings::AgentCommandsFeatureSettings,
};
use garcon_interface::domain_error::DomainError;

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
            let previous = policy(settings);
            let explicit = request.configure_script_policy;
            let next = request.into_policy();
            let was_configured = settings.script_policy_configured();
            let configured = was_configured
                || explicit
                || next.scripts_enabled != previous.scripts_enabled
                || next.script_defaults != previous.script_defaults
                || next.local_script_limits != previous.local_script_limits;
            if configured == was_configured && next == previous {
                return Ok(Mutation::Unchanged(project(settings)));
            }
            settings.script_policy_configured = Some(configured);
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

pub(super) fn script_authority_changed(previous: &ProjectSettings, next: &ProjectSettings) -> bool {
    if previous.features != next.features
        || previous.script_policy_configured() != next.script_policy_configured()
    {
        return true;
    }
    if previous.script_permissions == next.script_permissions {
        return false;
    }
    let before = policy(previous);
    let after = policy(next);
    before.scripts_enabled != after.scripts_enabled
        || before.script_defaults != after.script_defaults
        || before.local_script_limits != after.local_script_limits
}

fn project(settings: &ProjectSettings) -> WorkspaceScriptPolicySnapshot {
    let policy = policy(settings);
    WorkspaceScriptPolicySnapshot {
        master_enabled: settings.features.agent_commands.enabled,
        script_policy_configured: settings.script_policy_configured(),
        scripts_enabled: policy.scripts_enabled,
        script_defaults: policy.script_defaults,
        local_script_limits: policy.local_script_limits,
        cli_defaults: policy.cli_defaults,
        policy_revision: settings.remote_settings_version.to_string(),
    }
}

fn policy(settings: &ProjectSettings) -> WorkspaceScriptPermissions {
    let mut policy = settings.script_permissions.clone().unwrap_or_default();
    if !settings.script_policy_configured() {
        policy.script_defaults =
            initial_script_defaults(settings.features.agent_commands, |_, key| {
                policy.script_defaults.get(key) == ScriptPermissionValue::Deny
            });
    }
    policy
}

const RETIRED_ACTIONS: [(&str, ScriptPermissionKey); 7] = [
    ("sendMessage", ScriptPermissionKey::SendMessage),
    ("startAgent", ScriptPermissionKey::StartChat),
    ("startAgent", ScriptPermissionKey::CopyHistory),
    ("resumeAgent", ScriptPermissionKey::ResumeChat),
    ("resumeAgent", ScriptPermissionKey::StopChat),
    ("resumeAgent", ScriptPermissionKey::DeleteChat),
    ("schedule", ScriptPermissionKey::Schedule),
];

pub(super) fn migrate_action_denials(
    saved: &mut Option<WorkspaceScriptPermissions>,
    commands: AgentCommandsFeatureSettings,
    raw: &serde_json::Value,
) {
    let needs_migration = RETIRED_ACTIONS
        .iter()
        .filter_map(|(field, _)| raw[*field].as_bool())
        .any(|enabled| !enabled || saved.is_some());
    if !needs_migration {
        return;
    }

    let policy = saved.get_or_insert_with(WorkspaceScriptPermissions::default);
    policy.script_defaults =
        initial_script_defaults(commands, |field, key| match raw[field].as_bool() {
            Some(enabled) => !enabled,
            None => policy.script_defaults.get(key) == ScriptPermissionValue::Deny,
        });
}

fn initial_script_defaults(
    commands: AgentCommandsFeatureSettings,
    denied: impl Fn(&str, ScriptPermissionKey) -> bool,
) -> ScriptDefaults {
    use ScriptPermissionKey as Key;
    let actions = RETIRED_ACTIONS
        .into_iter()
        .filter_map(|(field, key)| denied(field, key).then_some(key));
    ScriptDefaults::denied(
        actions
            .chain((!commands.chat_id_discovery).then_some(Key::ChatId))
            .chain((!commands.tickets).then_some(Key::ReadTickets))
            .chain((!commands.tickets).then_some(Key::WriteTickets)),
    )
}

#[cfg(test)]
mod tests {
    use garcon_contract::script_permissions::{CliPermissionKey, CliPermissionValue};
    use serde_json::json;
    use tokio::task::LocalSet;

    use super::*;
    use crate::settings::SettingsFeaturePatch;

    fn request(snapshot: &WorkspaceScriptPolicySnapshot) -> SetWorkspaceScriptPermissionsRequest {
        SetWorkspaceScriptPermissionsRequest {
            policy_revision: snapshot.policy_revision.clone(),
            configure_script_policy: false,
            scripts_enabled: snapshot.scripts_enabled,
            script_defaults: snapshot.script_defaults.clone(),
            local_script_limits: snapshot.local_script_limits,
            cli_defaults: snapshot.cli_defaults.clone(),
        }
    }

    #[tokio::test]
    async fn reloading_master_switch_changes_fences_prior_authority_at_the_same_editor_revision() {
        let root = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        let initial = settings.script_policy().unwrap();
        let generation = settings.script_authority_generation().unwrap();
        for enabled in [false, true] {
            let before = settings.script_authority_generation().unwrap();
            tokio::fs::write(
                root.path().join("project-settings.json"),
                json!({"features":{"agentCommands":{"enabled":enabled}}}).to_string(),
            )
            .await
            .unwrap();
            settings.reload().await.unwrap();
            let current = settings.script_policy().unwrap();
            assert_eq!(current.policy_revision, initial.policy_revision);
            assert_eq!(current.master_enabled, enabled);
            assert_ne!(before, settings.script_authority_generation().unwrap());
        }
        assert_ne!(generation, settings.script_authority_generation().unwrap());
    }

    #[tokio::test]
    async fn retired_denials_survive_cleanup_cli_only_saves_and_restart_without_opt_in() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let file = root.path().join("project-settings.json");
                std::fs::write(
                    &file,
                    json!({"features":{"agentCommands":{
                        "enabled":false,"chatIdDiscovery":false,"tickets":false,
                        "sendMessage":false,"startAgent":false,"resumeAgent":false,"schedule":false,
                        "scriptsEnabled":true
                    }}})
                    .to_string(),
                )
                .unwrap();
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let initial = settings.script_policy().unwrap();
                assert!(!initial.master_enabled);
                assert!(!initial.script_policy_configured);
                assert!(!initial.scripts_enabled);
                use ScriptPermissionKey as Key;
                for key in [
                    Key::SendMessage,
                    Key::StartChat,
                    Key::CopyHistory,
                    Key::ResumeChat,
                    Key::StopChat,
                    Key::DeleteChat,
                    Key::Schedule,
                    Key::ChatId,
                    Key::ReadTickets,
                    Key::WriteTickets,
                ] {
                    assert_eq!(
                        initial.script_defaults.get(key),
                        ScriptPermissionValue::Deny,
                        "{key:?}"
                    );
                }
                let disk: serde_json::Value =
                    garcon_js::json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                assert_eq!(
                    disk["features"]["agentCommands"],
                    json!({
                        "enabled":false,"chatIdDiscovery":false,"tickets":false
                    })
                );
                assert_eq!(disk["scriptPolicyConfigured"], false);
                let reopened = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                assert_eq!(reopened.script_policy().unwrap(), initial);
                let saved = reopened
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        cli_defaults: CliDefaults {
                            rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)]
                                .into(),
                            ..Default::default()
                        },
                        ..request(&initial)
                    })
                    .await
                    .unwrap();
                assert!(!saved.script_policy_configured);
                assert_eq!(saved.script_defaults, initial.script_defaults);
                let again = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                assert_eq!(again.script_policy().unwrap(), saved);
                let adopted = again
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        configure_script_policy: true,
                        ..request(&saved)
                    })
                    .await
                    .unwrap();
                assert!(adopted.script_policy_configured);
                assert_eq!(adopted.script_defaults, initial.script_defaults);
            })
            .await;
    }

    #[tokio::test]
    async fn live_action_flags_override_stale_cli_only_defaults_across_restart() {
        use ScriptPermissionKey as Key;

        let cached = WorkspaceScriptPermissions {
            script_defaults: ScriptDefaults::denied([
                Key::SendMessage,
                Key::StartChat,
                Key::CopyHistory,
                Key::ResumeChat,
                Key::StopChat,
                Key::DeleteChat,
                Key::Schedule,
            ]),
            cli_defaults: CliDefaults {
                rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)].into(),
                ..Default::default()
            },
            ..Default::default()
        };
        for (commands, expected) in [
            (
                json!({"sendMessage":true,"startAgent":true,"resumeAgent":true,"schedule":true}),
                ScriptDefaults::default(),
            ),
            (
                json!({"sendMessage":true,"startAgent":true,"resumeAgent":false}),
                ScriptDefaults::denied([
                    Key::ResumeChat,
                    Key::StopChat,
                    Key::DeleteChat,
                    Key::Schedule,
                ]),
            ),
            (
                json!({"sendMessage":true,"startAgent":true,"schedule":true}),
                ScriptDefaults::denied([Key::ResumeChat, Key::StopChat, Key::DeleteChat]),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join("project-settings.json"),
                json!({
                    "features":{"agentCommands":commands},
                    "scriptPolicyConfigured":false,
                    "scriptPermissions":cached
                })
                .to_string(),
            )
            .unwrap();
            for _ in 0..2 {
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let snapshot = settings.script_policy().unwrap();
                assert!(!snapshot.script_policy_configured);
                assert!(!snapshot.scripts_enabled);
                assert_eq!(snapshot.script_defaults, expected);
                assert_eq!(snapshot.cli_defaults, cached.cli_defaults);
            }
        }
    }

    #[tokio::test]
    async fn enabled_retired_flags_do_not_create_a_script_policy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("project-settings.json");
        std::fs::write(
            &path,
            json!({"features":{"agentCommands":{
                "sendMessage":true,"startAgent":true,"resumeAgent":true,"schedule":true
            }}})
            .to_string(),
        )
        .unwrap();
        for _ in 0..2 {
            let settings = SettingsStore::open(root.path(), Default::default())
                .await
                .unwrap();
            assert!(settings.snapshot().script_permissions.is_none());
            let disk: serde_json::Value =
                garcon_js::json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(disk.get("scriptPermissions").is_none());
            assert!(disk.get("scriptPolicyConfigured").is_none());
        }
    }

    #[tokio::test]
    async fn explicit_script_policy_takes_precedence_over_retired_fields() {
        let root = tempfile::tempdir().unwrap();
        let policy = WorkspaceScriptPermissions::default();
        std::fs::write(
            root.path().join("project-settings.json"),
            json!({
                "features":{"agentCommands":{"startAgent":false,"resumeAgent":false,"schedule":false}},
                "scriptPolicyConfigured":true, "scriptPermissions":policy
            })
            .to_string(),
        )
        .unwrap();
        let settings = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        let snapshot = settings.script_policy().unwrap();
        assert!(snapshot.script_policy_configured);
        assert!(!snapshot.scripts_enabled);
        assert_eq!(snapshot.script_defaults, policy.script_defaults);
    }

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
            assert!(initial.uses_legacy_categories());
            assert_eq!(initial.script_defaults.get(ScriptPermissionKey::WriteTickets), ScriptPermissionValue::Deny);
            assert_eq!(initial.script_defaults.get(ScriptPermissionKey::Schedule), ScriptPermissionValue::Ask);
            let enable = SetWorkspaceScriptPermissionsRequest {
                policy_revision: initial.policy_revision,
                configure_script_policy: false,
                scripts_enabled: true,
                script_defaults: initial.script_defaults,
                local_script_limits: Default::default(),
                cli_defaults: CliDefaults {
                    rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)].into(),
                    ..Default::default()
                },
            };
            let saved = settings.set_script_policy(enable.clone()).await.unwrap();
            assert!(saved.scripts_enabled);
            assert!(!saved.uses_legacy_categories());
            assert!(settings.feature_settings().agent_commands.scripts_enabled);
            assert!(settings.set_script_policy(enable).await.is_err());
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
            let disabled = reopened.set_script_policy(SetWorkspaceScriptPermissionsRequest {
                scripts_enabled: false,
                script_defaults: Default::default(),
                ..request(&confirmed)
            }).await.unwrap();
            assert!(!disabled.scripts_enabled);
            assert!(!disabled.uses_legacy_categories());
        }).await;
    }

    #[tokio::test]
    async fn cli_only_save_preserves_live_legacy_denials_until_exact_script_save() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let settings = SettingsStore::open(path, Default::default()).await.unwrap();
                let initial = settings.script_policy().unwrap();
                let generation = settings.script_authority_generation().unwrap();
                let cli_saved = settings
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        cli_defaults: CliDefaults {
                            rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)]
                                .into(),
                            ..Default::default()
                        },
                        ..request(&initial)
                    })
                    .await
                    .unwrap();
                assert!(cli_saved.uses_legacy_categories());
                assert_eq!(generation, settings.script_authority_generation().unwrap());
                let persisted: serde_json::Value = garcon_js::json::from_slice(
                    &std::fs::read(root.path().join("project-settings.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(persisted["scriptPolicyConfigured"], false);
                assert!(persisted["scriptPermissions"].is_object());
                assert!(
                    !settings
                        .feature_settings()
                        .agent_commands
                        .script_policy_configured
                );
                let settings = SettingsStore::open(path, Default::default()).await.unwrap();
                settings
                    .set_feature_settings(SettingsFeaturePatch {
                        agent_commands: Some(AgentCommandsFeatureSettings {
                            tickets: false,
                            ..settings.feature_settings().agent_commands
                        }),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let legacy = settings.script_policy().unwrap();
                assert!(legacy.uses_legacy_categories());
                assert!(!settings.feature_settings().agent_commands.tickets);
                assert_eq!(
                    legacy
                        .script_defaults
                        .get(ScriptPermissionKey::WriteTickets),
                    ScriptPermissionValue::Deny
                );
                assert_eq!(legacy.cli_defaults, cli_saved.cli_defaults);
                assert!(
                    settings
                        .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                            configure_script_policy: true,
                            ..request(&cli_saved)
                        })
                        .await
                        .is_err()
                );
                assert!(settings.script_policy().unwrap().uses_legacy_categories());

                let configured = settings
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        configure_script_policy: true,
                        ..request(&legacy)
                    })
                    .await
                    .unwrap();
                assert!(!configured.uses_legacy_categories());
                assert!(!configured.scripts_enabled);
                assert_eq!(
                    json!(settings.feature_settings())["agentCommands"]["scriptPolicyConfigured"],
                    true
                );
                assert!(
                    json!(settings.feature_settings())["agentCommands"]
                        .get("scriptsEnabled")
                        .is_none()
                );
                assert_eq!(configured.script_defaults, legacy.script_defaults);
                assert_ne!(configured.policy_revision, legacy.policy_revision);

                let configured = settings
                    .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                        script_defaults: Default::default(),
                        ..request(&configured)
                    })
                    .await
                    .unwrap();
                assert_eq!(configured.script_defaults, ScriptDefaults::default());
                assert!(!configured.uses_legacy_categories());
                let mut raw = serde_json::to_value(settings.snapshot().as_ref()).unwrap();
                raw["scriptPolicyConfigured"] = json!(false);
                raw["features"]["agentCommands"]["scriptPolicyConfigured"] = json!(false);
                raw.as_object_mut().unwrap().remove("scriptPermissions");
                settings.save_settings(&raw).await.unwrap();
                let reopened = SettingsStore::open(path, Default::default()).await.unwrap();
                assert_eq!(reopened.script_policy().unwrap(), configured);
                assert!(
                    reopened
                        .feature_settings()
                        .agent_commands
                        .script_policy_configured
                );
            })
            .await;
    }

    #[tokio::test]
    async fn old_saved_policy_does_not_restore_legacy_authority() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project-settings.json");
        let disk = json!({"scriptPermissions": WorkspaceScriptPermissions::default()});
        tokio::fs::write(file, disk.to_string()).await.unwrap();
        for _ in 0..2 {
            let settings = SettingsStore::open(root.path(), Default::default())
                .await
                .unwrap();
            let snapshot = settings.script_policy().unwrap();
            assert!(!snapshot.scripts_enabled);
            assert!(!snapshot.uses_legacy_categories());
        }
    }

    #[tokio::test]
    async fn invalid_script_permissions_never_replace_confirmed_policy_or_rewrite_settings() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project-settings.json");
        let mut policy = json!(WorkspaceScriptPermissions::default());
        policy["scriptDefaults"] = json!({"send_message":"deny"});
        policy["cliDefaults"]["rules"] = json!({"chat_metadata":"allow"});
        let mut disk = json!({
            "features":{"agentCommands":{"enabled":true}},
            "scriptPermissions":policy,
            "scriptPolicyConfigured":true
        });
        tokio::fs::write(&file, disk.to_string()).await.unwrap();
        let settings = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        let confirmed = settings.script_policy().unwrap();
        let generation = settings.script_authority_generation().unwrap();
        assert_eq!(
            confirmed
                .script_defaults
                .get(ScriptPermissionKey::SendMessage),
            ScriptPermissionValue::Deny
        );
        assert_eq!(
            confirmed.cli_defaults.rules[&CliPermissionKey::ChatMetadata],
            CliPermissionValue::Allow
        );

        policy["scriptDefaults"]["unsupported_rule"] = json!("allow");
        disk["scriptPolicyConfigured"] = json!(false);
        for invalid in [
            policy,
            json!({"scriptDefaults":{"unknown":"allow"}}),
            json!(null),
        ] {
            disk["scriptPermissions"] = invalid;
            let bytes = serde_json::to_vec_pretty(&disk).unwrap();
            tokio::fs::write(&file, &bytes).await.unwrap();
            assert!(settings.reload().await.is_err());
            assert_eq!(settings.script_policy().unwrap(), confirmed);
            assert_eq!(settings.script_authority_generation().unwrap(), generation);
            assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            assert!(settings.save_settings(&disk).await.is_err());
            assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            for _ in 0..2 {
                let Err(error) = SettingsStore::open(root.path(), Default::default()).await else {
                    panic!("invalid scriptPermissions accepted");
                };
                let message = error.to_string();
                assert!(message.contains("scriptPermissions"));
                assert!(!message.contains("unsupported_rule"));
                assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            }
        }
    }
}
