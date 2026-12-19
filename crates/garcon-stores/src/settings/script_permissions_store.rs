use std::rc::Rc;

use garcon_contract::{
    error_codes::ErrorCode,
    script_permissions::{
        CliDefaults, ScriptDefaults, ScriptPermissionKey, ScriptPermissionProfileChange,
        ScriptPermissionValue, SetScriptPermissionProfileRequest,
        SetWorkspaceScriptPermissionsRequest, WorkspaceScriptPermissions,
        WorkspaceScriptPolicyEditor, WorkspaceScriptPolicySnapshot, validate_script_profiles,
    },
    settings::AgentCommandsFeatureSettings,
};
use garcon_interface::domain_error::DomainError;

use super::{SettingsChange, SettingsStore, store::Mutation, types::ProjectSettings};
use crate::error::{StoreError, StoreResult};

impl SettingsStore {
    pub(crate) fn retain_cli_defaults(
        &self,
        reviewed: Option<&CliDefaults>,
    ) -> StoreResult<(CliDefaults, Rc<()>)> {
        let current = self
            .settled_confirmed_snapshot()
            .ok_or_else(script_policy_changed)?;
        let defaults = policy(&current).cli_defaults;
        if reviewed.is_some_and(|reviewed| !defaults.equivalent(reviewed)) {
            return Err(script_policy_changed());
        }
        Ok((defaults, self.cli_defaults_leases.clone()))
    }

    pub(super) fn check_cli_defaults_change(&self, next: &ProjectSettings) -> StoreResult<()> {
        if Rc::strong_count(&self.cli_defaults_leases) > 1
            && !policy(&self.snapshot())
                .cli_defaults
                .equivalent(&policy(next).cli_defaults)
        {
            return Err(script_policy_changed());
        }
        Ok(())
    }

    pub fn cli_defaults(&self) -> Option<CliDefaults> {
        self.confirmed_snapshot()
            .map(|settings| policy(&settings).cli_defaults)
    }

    pub fn script_policy(&self) -> Option<WorkspaceScriptPolicySnapshot> {
        self.confirmed_snapshot().map(|settings| project(&settings))
    }

    pub fn script_policy_editor(&self) -> Option<WorkspaceScriptPolicyEditor> {
        self.settled_confirmed_snapshot()
            .map(|settings| project_editor(&settings))
    }

    pub async fn set_script_policy(
        self: &Rc<Self>,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> StoreResult<WorkspaceScriptPolicySnapshot> {
        self.set_script_policy_editor(request)
            .await
            .map(|editor| editor.policy)
    }

    pub async fn set_script_policy_editor(
        self: &Rc<Self>,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> StoreResult<WorkspaceScriptPolicyEditor> {
        self.mutate_detached(move |settings| {
            if request.policy_revision != settings.remote_settings_version.to_string() {
                return Err(script_policy_changed());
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
                return Ok(Mutation::Unchanged(project_editor(settings)));
            }
            settings.script_policy_configured = Some(configured);
            settings.script_permissions = Some(next);
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                project_editor(settings),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }

    pub async fn set_script_permission_profile(
        self: &Rc<Self>,
        request: SetScriptPermissionProfileRequest,
    ) -> StoreResult<WorkspaceScriptPolicyEditor> {
        self.mutate_detached(move |settings| {
            if request.policy_revision != settings.remote_settings_version.to_string() {
                return Err(script_policy_changed());
            }
            let profiles = &mut settings.script_permission_profiles;
            match request.change {
                ScriptPermissionProfileChange::Create(profile) => profiles.push(profile),
                ScriptPermissionProfileChange::Update(profile) => {
                    let Some(existing) = profiles
                        .iter_mut()
                        .find(|existing| existing.id == profile.id)
                    else {
                        return Err(invalid_profile());
                    };
                    *existing = profile;
                }
                ScriptPermissionProfileChange::Delete(id) => {
                    let Some(index) = profiles.iter().position(|existing| existing.id == id) else {
                        return Err(invalid_profile());
                    };
                    profiles.remove(index);
                }
            }
            if !validate_script_profiles(profiles) {
                return Err(invalid_profile());
            }
            settings.remote_settings_version += 1;
            Ok(Mutation::Save(
                project_editor(settings),
                vec![SettingsChange::RemoteSettings],
            ))
        })
        .await
    }
}

fn script_policy_changed() -> StoreError {
    DomainError::new(
        ErrorCode::SCRIPT_POLICY_CHANGED,
        "Workspace script policy changed",
        409,
        false,
    )
    .into()
}

fn invalid_profile() -> StoreError {
    DomainError::new_validation("Invalid script permission profile").into()
}

fn project_editor(settings: &ProjectSettings) -> WorkspaceScriptPolicyEditor {
    WorkspaceScriptPolicyEditor::new(
        project(settings),
        settings.script_permission_profiles.clone(),
    )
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
        policy.script_defaults = legacy_script_defaults(settings.features.agent_commands);
    }
    policy
}

pub(super) fn legacy_script_defaults(commands: AgentCommandsFeatureSettings) -> ScriptDefaults {
    use ScriptPermissionKey as Key;
    let rules = [
        (Key::ChatId, commands.chat_id_discovery),
        (Key::SendMessage, commands.send_message),
        (Key::StartChat, commands.start_agent),
        (Key::CopyHistory, commands.start_agent),
        (Key::ResumeChat, commands.resume_agent),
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
    use std::cell::RefCell;

    use garcon_contract::script_permissions::{
        CliPermissionKey, CliPermissionValue, ScriptPermissionProfile,
    };
    use garcon_interface::domain_error::as_domain_error;
    use serde_json::{Value, json};
    use tokio::task::LocalSet;

    use super::*;
    use crate::settings::SettingsFeaturePatch;

    fn profile_id(index: u64) -> String {
        format!("00000000-0000-4000-8000-{index:012x}")
    }

    fn rules_json(overrides: &[(ScriptPermissionKey, ScriptPermissionValue)]) -> Value {
        let mut rules = serde_json::Map::new();
        for key in ScriptPermissionKey::ALL {
            let value = overrides
                .iter()
                .find(|(candidate, _)| *candidate == key)
                .map_or(ScriptPermissionValue::Allow, |(_, value)| *value);
            let value = if value == ScriptPermissionValue::Ask && !key.supports_ask() {
                ScriptPermissionValue::Deny
            } else {
                value
            };
            rules.insert(
                serde_json::to_value(key)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned(),
                json!(value),
            );
        }
        Value::Object(rules)
    }

    fn profile_value(id: &str, name: &str, rules: Value) -> Value {
        json!({"id": id, "name": name, "rules": rules})
    }

    fn profile(id: &str, name: &str) -> ScriptPermissionProfile {
        serde_json::from_value(profile_value(id, name, rules_json(&[]))).unwrap()
    }

    fn create_request(
        revision: &str,
        profile: ScriptPermissionProfile,
    ) -> SetScriptPermissionProfileRequest {
        SetScriptPermissionProfileRequest {
            policy_revision: revision.into(),
            change: ScriptPermissionProfileChange::Create(profile),
        }
    }

    fn update_request(
        revision: &str,
        profile: ScriptPermissionProfile,
    ) -> SetScriptPermissionProfileRequest {
        SetScriptPermissionProfileRequest {
            policy_revision: revision.into(),
            change: ScriptPermissionProfileChange::Update(profile),
        }
    }

    fn delete_request(revision: &str, id: &str) -> SetScriptPermissionProfileRequest {
        SetScriptPermissionProfileRequest {
            policy_revision: revision.into(),
            change: ScriptPermissionProfileChange::Delete(id.into()),
        }
    }

    fn assert_domain_error(
        result: StoreResult<WorkspaceScriptPolicyEditor>,
        code: ErrorCode,
        status: u16,
        message: &str,
    ) {
        let error: Box<dyn std::error::Error> = result.err().unwrap().into();
        let domain = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(domain.code, code);
        assert_eq!(domain.status, status);
        assert_eq!(domain.message, message);
    }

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
                assert!(settings.feature_settings().agent_commands.schedule);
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

    #[tokio::test]
    async fn profile_crud_persists_trimmed_custom_profiles_without_rotating_authority() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().to_str().unwrap();
                let file = root.path().join("project-settings.json");
                let settings = SettingsStore::open(path, Default::default()).await.unwrap();
                let events = Rc::new(RefCell::new(Vec::new()));
                let _stop = settings.on_change({
                    let events = Rc::clone(&events);
                    Rc::new(move |change| {
                        events.borrow_mut().push(change.clone());
                        Ok(())
                    })
                });
                let initial = settings.script_policy_editor().unwrap();
                assert!(initial.profiles.is_empty());
                assert_eq!(
                    initial
                        .built_in_profiles
                        .iter()
                        .map(|profile| profile.id.as_str())
                        .collect::<Vec<_>>(),
                    ["read-only", "user", "delegator", "admin"]
                );
                assert_eq!(
                    serde_json::to_value(&initial.resolved_script_defaults).unwrap(),
                    rules_json(
                        &ScriptPermissionKey::ALL
                            .map(|key| (key, initial.policy.script_defaults.get(key)))
                    )
                );
                let generation = settings.script_authority_generation().unwrap();
                let policy = initial.policy.clone();
                let features = settings.feature_settings();
                let created = settings
                    .set_script_permission_profile(create_request(
                        &initial.policy.policy_revision,
                        profile(&profile_id(1), "  Support  "),
                    ))
                    .await
                    .unwrap();
                assert_eq!(created.policy.policy_revision, "1");
                assert_eq!(created.profiles.len(), 1);
                assert_eq!(created.profiles[0].id, profile_id(1));
                assert_eq!(created.profiles[0].name, "Support");
                assert_eq!(created.built_in_profiles, initial.built_in_profiles);
                assert_eq!(created.policy.master_enabled, policy.master_enabled);
                assert_eq!(
                    created.policy.script_policy_configured,
                    policy.script_policy_configured
                );
                assert_eq!(created.policy.scripts_enabled, policy.scripts_enabled);
                assert_eq!(created.policy.script_defaults, policy.script_defaults);
                assert_eq!(
                    created.policy.local_script_limits,
                    policy.local_script_limits
                );
                assert_eq!(created.policy.cli_defaults, policy.cli_defaults);
                assert_eq!(settings.script_authority_generation().unwrap(), generation);
                assert_eq!(settings.feature_settings(), features);
                assert_eq!(settings.script_policy().unwrap(), created.policy);
                assert_eq!(&*events.borrow(), &[SettingsChange::RemoteSettings]);
                let disk: Value =
                    garcon_js::json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                assert_eq!(
                    disk["scriptPermissionProfiles"].as_array().unwrap().len(),
                    1
                );
                assert_eq!(
                    disk["scriptPermissionProfiles"][0]["id"],
                    json!(profile_id(1))
                );
                assert_eq!(disk["scriptPermissionProfiles"][0]["name"], "Support");
                assert!(disk.get("scriptPermissions").is_none());
                assert!(disk.get("scriptPolicyConfigured").is_none());

                let reopened = SettingsStore::open(path, Default::default()).await.unwrap();
                let confirmed = reopened.script_policy_editor().unwrap();
                assert_eq!(confirmed.profiles, created.profiles);
                assert_eq!(confirmed.policy.policy_revision, "1");
                let reopened_generation = reopened.script_authority_generation().unwrap();
                let updated = reopened
                    .set_script_permission_profile(update_request(
                        &confirmed.policy.policy_revision,
                        profile(&profile_id(1), "Support Team"),
                    ))
                    .await
                    .unwrap();
                assert_eq!(updated.policy.policy_revision, "2");
                assert_eq!(updated.profiles.len(), 1);
                assert_eq!(updated.profiles[0].name, "Support Team");
                assert_eq!(
                    reopened.script_authority_generation().unwrap(),
                    reopened_generation
                );
                let disk: Value =
                    garcon_js::json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                assert_eq!(disk["scriptPermissionProfiles"][0]["name"], "Support Team");

                let reopened = SettingsStore::open(path, Default::default()).await.unwrap();
                let confirmed = reopened.script_policy_editor().unwrap();
                assert_eq!(confirmed.profiles, updated.profiles);
                let deleted = reopened
                    .set_script_permission_profile(delete_request(
                        &confirmed.policy.policy_revision,
                        &profile_id(1),
                    ))
                    .await
                    .unwrap();
                assert_eq!(deleted.policy.policy_revision, "3");
                assert!(deleted.profiles.is_empty());
                let disk: Value =
                    garcon_js::json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                assert!(disk.get("scriptPermissionProfiles").is_none());
            })
            .await;
    }

    #[tokio::test]
    async fn profile_changes_leave_applied_workspace_policy_and_configuration_unchanged() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let initial = settings.script_policy_editor().unwrap();
                let defaults = ScriptDefaults::try_from(
                    [(
                        ScriptPermissionKey::SendMessage,
                        ScriptPermissionValue::Deny,
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                )
                .unwrap();
                let applied = settings
                    .set_script_policy_editor(SetWorkspaceScriptPermissionsRequest {
                        policy_revision: initial.policy.policy_revision,
                        configure_script_policy: true,
                        scripts_enabled: true,
                        script_defaults: defaults.clone(),
                        local_script_limits: Default::default(),
                        cli_defaults: Default::default(),
                    })
                    .await
                    .unwrap();
                assert_eq!(applied.policy.script_defaults, defaults);
                assert_eq!(applied.policy.policy_revision, "1");
                assert!(!applied.policy.uses_legacy_categories());
                assert!(applied.profiles.is_empty());
                let generation = settings.script_authority_generation().unwrap();
                let features = settings.feature_settings();
                let unchanged = applied.policy.clone();
                let created = settings
                    .set_script_permission_profile(create_request(
                        &applied.policy.policy_revision,
                        profile(&profile_id(1), "Support"),
                    ))
                    .await
                    .unwrap();
                let updated = settings
                    .set_script_permission_profile(update_request(
                        &created.policy.policy_revision,
                        profile(&profile_id(1), "Support Team"),
                    ))
                    .await
                    .unwrap();
                let deleted = settings
                    .set_script_permission_profile(delete_request(
                        &updated.policy.policy_revision,
                        &profile_id(1),
                    ))
                    .await
                    .unwrap();
                assert!(deleted.profiles.is_empty());
                assert_eq!(deleted.policy.policy_revision, "4");
                for policy in [&created.policy, &updated.policy, &deleted.policy] {
                    assert_eq!(policy.master_enabled, unchanged.master_enabled);
                    assert_eq!(
                        policy.script_policy_configured,
                        unchanged.script_policy_configured
                    );
                    assert_eq!(policy.scripts_enabled, unchanged.scripts_enabled);
                    assert_eq!(policy.script_defaults, unchanged.script_defaults);
                    assert_eq!(policy.local_script_limits, unchanged.local_script_limits);
                    assert_eq!(policy.cli_defaults, unchanged.cli_defaults);
                    assert!(!policy.uses_legacy_categories());
                }
                assert_eq!(settings.script_authority_generation().unwrap(), generation);
                assert_eq!(settings.feature_settings(), features);
                let confirmed = settings.script_policy_editor().unwrap();
                let unchanged_editor = settings
                    .set_script_policy_editor(request(&confirmed.policy))
                    .await
                    .unwrap();
                assert_eq!(unchanged_editor.policy, confirmed.policy);
                assert_eq!(unchanged_editor.profiles, confirmed.profiles);
                assert_eq!(
                    settings
                        .set_script_policy(request(&confirmed.policy))
                        .await
                        .unwrap(),
                    confirmed.policy
                );
            })
            .await;
    }

    #[tokio::test]
    async fn stale_profile_changes_fail_closed_without_writing() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let file = root.path().join("project-settings.json");
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let events = Rc::new(RefCell::new(Vec::new()));
                let _stop = settings.on_change({
                    let events = Rc::clone(&events);
                    Rc::new(move |change| {
                        events.borrow_mut().push(change.clone());
                        Ok(())
                    })
                });
                let created = settings
                    .set_script_permission_profile(create_request(
                        "0",
                        profile(&profile_id(1), "Support"),
                    ))
                    .await
                    .unwrap();
                let before = tokio::fs::read(&file).await.unwrap();
                let generation = settings.script_authority_generation().unwrap();
                events.borrow_mut().clear();
                for request in [
                    create_request("0", profile(&profile_id(2), "Other")),
                    update_request("0", profile(&profile_id(1), "Renamed")),
                    delete_request("0", &profile_id(1)),
                    create_request("stale", profile(&profile_id(2), "Other")),
                ] {
                    assert_domain_error(
                        settings.set_script_permission_profile(request).await,
                        ErrorCode::SCRIPT_POLICY_CHANGED,
                        409,
                        "Workspace script policy changed",
                    );
                }
                let after = settings.script_policy_editor().unwrap();
                assert_eq!(after.policy, created.policy);
                assert_eq!(after.profiles, created.profiles);
                assert_eq!(settings.script_authority_generation().unwrap(), generation);
                assert!(events.borrow().is_empty());
                assert_eq!(tokio::fs::read(&file).await.unwrap(), before);
            })
            .await;
    }

    #[tokio::test]
    async fn invalid_profile_changes_are_rejected_without_advancing_revision() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let file = root.path().join("project-settings.json");
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let mut revision = settings
                    .script_policy_editor()
                    .unwrap()
                    .policy
                    .policy_revision;
                for index in 1..=32 {
                    let editor = settings
                        .set_script_permission_profile(create_request(
                            &revision,
                            profile(&profile_id(index), &format!("Profile {index}")),
                        ))
                        .await
                        .unwrap();
                    revision = editor.policy.policy_revision;
                }
                let full = settings.script_policy_editor().unwrap();
                assert_eq!(full.profiles.len(), 32);
                let bytes = tokio::fs::read(&file).await.unwrap();
                let invalid = "Invalid script permission profile";
                assert_domain_error(
                    settings
                        .set_script_permission_profile(create_request(
                            &revision,
                            profile(&profile_id(33), "Overflow"),
                        ))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(create_request(
                            &revision,
                            profile(&profile_id(1), "Duplicate ID"),
                        ))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(create_request(
                            &revision,
                            profile(&profile_id(33), "  profile 1  "),
                        ))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                let mut invalid_id = profile(&profile_id(33), "Invalid ID");
                invalid_id.id = "custom".into();
                assert_domain_error(
                    settings
                        .set_script_permission_profile(create_request(&revision, invalid_id))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                let mut built_in = profile(&profile_id(33), "Built In");
                built_in.id = "read-only".into();
                assert_domain_error(
                    settings
                        .set_script_permission_profile(create_request(&revision, built_in))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(update_request(
                            &revision,
                            profile(&profile_id(99), "Missing"),
                        ))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(update_request(
                            &revision,
                            profile(&profile_id(1), "profile 2"),
                        ))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(delete_request(&revision, &profile_id(99)))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_domain_error(
                    settings
                        .set_script_permission_profile(delete_request(&revision, "user"))
                        .await,
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    invalid,
                );
                assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
                let after = settings.script_policy_editor().unwrap();
                assert_eq!(after.policy, full.policy);
                assert_eq!(after.profiles, full.profiles);
                assert_eq!(after.built_in_profiles, full.built_in_profiles);
                let renamed = settings
                    .set_script_permission_profile(update_request(
                        &revision,
                        profile(&profile_id(1), "Renamed"),
                    ))
                    .await
                    .unwrap();
                assert_eq!(renamed.profiles[0].name, "Renamed");
                assert_eq!(renamed.policy.policy_revision, "33");
            })
            .await;
    }

    #[tokio::test]
    async fn invalid_persisted_profiles_fail_closed_without_rewriting_settings() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project-settings.json");
        let mut disk = json!({
            "features":{"agentCommands":{"enabled":true}},
            "scriptPermissionProfiles":[
                profile_value(&profile_id(1), "Support", rules_json(&[]))
            ],
        });
        tokio::fs::write(&file, disk.to_string()).await.unwrap();
        let settings = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        let confirmed = settings.script_policy_editor().unwrap();
        assert_eq!(confirmed.profiles.len(), 1);
        assert_eq!(confirmed.profiles[0].name, "Support");
        let generation = settings.script_authority_generation().unwrap();
        let mut missing_rule = rules_json(&[]);
        missing_rule.as_object_mut().unwrap().remove("chat_id");
        let mut unknown_rule = rules_json(&[]);
        unknown_rule
            .as_object_mut()
            .unwrap()
            .insert("unknown_rule".into(), json!("allow"));
        let mut unsupported_ask = rules_json(&[]);
        unsupported_ask
            .as_object_mut()
            .unwrap()
            .insert("chat_id".into(), json!("ask"));
        let mut inherited = rules_json(&[]);
        inherited
            .as_object_mut()
            .unwrap()
            .insert("send_message".into(), json!("global"));
        let over_cap: Vec<_> = (1..=33)
            .map(|index| {
                profile_value(
                    &profile_id(index),
                    &format!("Profile {index}"),
                    rules_json(&[]),
                )
            })
            .collect();
        let invalid_cases = [
            json!("invalid"),
            json!(null),
            json!([{"id":"not-a-uuid","name":"Bad","rules":rules_json(&[])}]),
            json!([profile_value(&profile_id(1), "Bad", missing_rule)]),
            json!([profile_value(&profile_id(1), "Bad", unknown_rule)]),
            json!([profile_value(&profile_id(1), "Bad", unsupported_ask)]),
            json!([profile_value(&profile_id(1), "Bad", inherited)]),
            json!([
                profile_value(&profile_id(1), "Support", rules_json(&[])),
                profile_value(&profile_id(1), "Other", rules_json(&[])),
            ]),
            json!([
                profile_value(&profile_id(1), "Support", rules_json(&[])),
                profile_value(&profile_id(2), " support ", rules_json(&[])),
            ]),
            json!([profile_value(&profile_id(1), "Admin", rules_json(&[]))]),
            json!([profile_value("read-only", "Support", rules_json(&[]))]),
            json!([profile_value(&profile_id(1), "", rules_json(&[]))]),
            json!([profile_value(
                &profile_id(1),
                &"x".repeat(65),
                rules_json(&[])
            )]),
            json!([profile_value(
                &profile_id(1),
                "Sup\u{7f}port",
                rules_json(&[])
            )]),
            json!(over_cap),
        ];
        for invalid in invalid_cases {
            disk["scriptPermissionProfiles"] = invalid;
            let bytes = serde_json::to_vec_pretty(&disk).unwrap();
            tokio::fs::write(&file, &bytes).await.unwrap();
            assert!(settings.reload().await.is_err());
            let current = settings.script_policy_editor().unwrap();
            assert_eq!(current.policy, confirmed.policy);
            assert_eq!(current.profiles, confirmed.profiles);
            assert_eq!(current.built_in_profiles, confirmed.built_in_profiles);
            assert_eq!(settings.script_authority_generation().unwrap(), generation);
            assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            assert!(settings.save_settings(&disk).await.is_err());
            assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            for _ in 0..2 {
                let Err(error) = SettingsStore::open(root.path(), Default::default()).await else {
                    panic!("invalid scriptPermissionProfiles accepted");
                };
                assert_eq!(
                    error.to_string(),
                    "Invalid scriptPermissionProfiles in project-settings.json. Check profile identifiers, names and rules before retrying."
                );
                assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
            }
        }
        tokio::fs::write(
            &file,
            json!({
                "features":{"agentCommands":{"enabled":true}},
                "scriptPermissionProfiles":[
                    profile_value(&profile_id(1), "Support", rules_json(&[]))
                ],
            })
            .to_string(),
        )
        .await
        .unwrap();
        let reopened = SettingsStore::open(root.path(), Default::default())
            .await
            .unwrap();
        assert_eq!(
            reopened.script_policy_editor().unwrap().profiles,
            confirmed.profiles
        );
    }

    #[tokio::test]
    async fn generic_settings_writes_preserve_script_permission_profiles() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let file = root.path().join("project-settings.json");
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let first = settings
                    .set_script_permission_profile(create_request(
                        "0",
                        profile(&profile_id(1), "Support"),
                    ))
                    .await
                    .unwrap();
                let second = settings
                    .set_script_permission_profile(create_request(
                        &first.policy.policy_revision,
                        profile(&profile_id(2), "Triage"),
                    ))
                    .await
                    .unwrap();
                assert_eq!(second.profiles.len(), 2);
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
                let after_features = settings.script_policy_editor().unwrap();
                assert_eq!(after_features.profiles, second.profiles);
                assert_eq!(after_features.policy.policy_revision, "3");
                let policy_saved = settings
                    .set_script_policy_editor(SetWorkspaceScriptPermissionsRequest {
                        cli_defaults: CliDefaults {
                            rules: [(CliPermissionKey::ChatMetadata, CliPermissionValue::Allow)]
                                .into(),
                            ..Default::default()
                        },
                        ..request(&after_features.policy)
                    })
                    .await
                    .unwrap();
                assert_eq!(policy_saved.profiles, second.profiles);
                assert_eq!(policy_saved.policy.policy_revision, "4");

                let mut raw = serde_json::to_value(settings.snapshot().as_ref()).unwrap();
                raw["scriptPermissionProfiles"] = json!([profile_value(
                    &profile_id(9),
                    "Replacement",
                    rules_json(&[])
                )]);
                raw["scriptPermissions"] = json!(WorkspaceScriptPermissions {
                    scripts_enabled: true,
                    ..Default::default()
                });
                raw["scriptPolicyConfigured"] = json!(false);
                raw["features"]["agentCommands"]["scriptsEnabled"] = json!(true);
                settings.save_settings(&raw).await.unwrap();
                let preserved = settings.script_policy_editor().unwrap();
                assert_eq!(preserved.profiles, second.profiles);
                assert_eq!(
                    preserved.policy.scripts_enabled,
                    policy_saved.policy.scripts_enabled
                );
                assert_eq!(
                    preserved.policy.script_policy_configured,
                    policy_saved.policy.script_policy_configured
                );
                assert_eq!(
                    preserved.policy.script_defaults,
                    policy_saved.policy.script_defaults
                );
                assert_eq!(
                    preserved.policy.cli_defaults,
                    policy_saved.policy.cli_defaults
                );

                raw.as_object_mut()
                    .unwrap()
                    .remove("scriptPermissionProfiles");
                settings.save_settings(&raw).await.unwrap();
                assert_eq!(
                    settings.script_policy_editor().unwrap().profiles,
                    second.profiles
                );
                let bytes = tokio::fs::read(&file).await.unwrap();
                raw["scriptPermissionProfiles"] = json!("invalid");
                assert!(settings.save_settings(&raw).await.is_err());
                assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes);
                assert_eq!(
                    settings.script_policy_editor().unwrap().profiles,
                    second.profiles
                );
            })
            .await;
    }

    #[tokio::test]
    async fn old_settings_load_empty_profiles_and_editor_projection_stays_separate() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let file = root.path().join("project-settings.json");
                let settings = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                let editor = settings.script_policy_editor().unwrap();
                assert!(editor.profiles.is_empty());
                assert_eq!(
                    editor
                        .built_in_profiles
                        .iter()
                        .map(|profile| profile.id.as_str())
                        .collect::<Vec<_>>(),
                    ["read-only", "user", "delegator", "admin"]
                );
                assert_eq!(
                    serde_json::to_value(&editor.resolved_script_defaults).unwrap(),
                    rules_json(
                        &ScriptPermissionKey::ALL
                            .map(|key| (key, editor.policy.script_defaults.get(key)))
                    )
                );
                let lightweight = serde_json::to_value(settings.script_policy().unwrap()).unwrap();
                assert_eq!(
                    lightweight
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>(),
                    [
                        "masterEnabled",
                        "scriptPolicyConfigured",
                        "scriptsEnabled",
                        "scriptDefaults",
                        "localScriptLimits",
                        "cliDefaults",
                        "policyRevision",
                    ]
                );
                let projected = serde_json::to_value(&editor).unwrap();
                assert!(projected.get("policy").is_none());
                assert_eq!(projected["masterEnabled"], lightweight["masterEnabled"]);
                assert_eq!(projected["policyRevision"], "0");
                assert_eq!(projected["builtInProfiles"].as_array().unwrap().len(), 4);
                assert_eq!(projected["profiles"], json!([]));
                assert_eq!(
                    projected["resolvedScriptDefaults"]
                        .as_object()
                        .unwrap()
                        .len(),
                    29
                );

                tokio::fs::write(&file, json!({"scriptPermissionProfiles": []}).to_string())
                    .await
                    .unwrap();
                let normalized = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                assert!(
                    normalized
                        .script_policy_editor()
                        .unwrap()
                        .profiles
                        .is_empty()
                );
                assert!(normalized.script_policy().unwrap().uses_legacy_categories());
                let disk: Value =
                    garcon_js::json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
                assert!(disk.get("scriptPermissionProfiles").is_none());

                tokio::fs::write(
                    &file,
                    json!({"features":{"agentCommands":{"tickets":false}}}).to_string(),
                )
                .await
                .unwrap();
                let legacy = SettingsStore::open(root.path(), Default::default())
                    .await
                    .unwrap();
                assert!(legacy.script_policy_editor().unwrap().profiles.is_empty());
                assert!(legacy.script_policy().unwrap().uses_legacy_categories());
                assert_eq!(
                    legacy
                        .script_policy()
                        .unwrap()
                        .script_defaults
                        .get(ScriptPermissionKey::WriteTickets),
                    ScriptPermissionValue::Deny
                );
                let disk: Value =
                    garcon_js::json::from_slice(&tokio::fs::read(&file).await.unwrap()).unwrap();
                assert!(disk.get("scriptPermissionProfiles").is_none());
            })
            .await;
    }
}
