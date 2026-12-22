use std::rc::Rc;

use garcon_contract::{
    error_codes::ErrorCode,
    script_permissions::{
        SetWorkspaceScriptPermissionsRequest, WorkspaceScriptPermissions,
        WorkspaceScriptPolicyEditor, WorkspaceScriptPolicySnapshot,
    },
};
use garcon_interface::domain_error::DomainError;

use super::{SettingsChange, SettingsStore, store::Mutation, types::ProjectSettings};
use crate::error::{StoreError, StoreResult};

impl SettingsStore {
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
            let next = WorkspaceScriptPermissions {
                local_script: request.local_script,
                initial_script: request.initial_script,
                initial_cli: request.initial_cli,
            };
            if settings.script_permissions.clone().unwrap_or_default() == next {
                return Ok(Mutation::Unchanged(project_editor(settings)));
            }
            settings.script_permissions = Some(next);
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

fn project_editor(settings: &ProjectSettings) -> WorkspaceScriptPolicyEditor {
    WorkspaceScriptPolicyEditor {
        policy: project(settings),
    }
}

pub(super) fn script_authority_changed(previous: &ProjectSettings, next: &ProjectSettings) -> bool {
    match (&previous.script_permissions, &next.script_permissions) {
        (None, None) => false,
        (Some(a), Some(b)) => a.local_script != b.local_script,
        (Some(policy), None) | (None, Some(policy)) => {
            policy.local_script
                != garcon_contract::script_permissions::ExecutorScriptRules::privileged()
        }
    }
}

fn project(settings: &ProjectSettings) -> WorkspaceScriptPolicySnapshot {
    let policy = settings.script_permissions.clone().unwrap_or_default();
    WorkspaceScriptPolicySnapshot {
        policy_revision: settings.remote_settings_version.to_string(),
        local_script: policy.local_script,
        initial_script: policy.initial_script,
        initial_cli: policy.initial_cli,
    }
}
