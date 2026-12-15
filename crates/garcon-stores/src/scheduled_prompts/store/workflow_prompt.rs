use garcon_contract::{
    chat_modes::PermissionMode,
    scheduled_prompts::{
        ScheduledPrompt, ScheduledPromptBusyBehavior, ScheduledPromptSchedule,
        ScheduledPromptTarget,
    },
    script_permissions::{ScriptPermissionMode, ScriptPermissions},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPromptGrant {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub approved_by: String,
    pub chat_id: String,
    pub view_id: String,
    pub ownership_epoch: String,
    pub executor_id: String,
    pub permission_mode: PermissionMode,
    #[serde(deserialize_with = "stored_script_permissions")]
    pub script_permissions: ScriptPermissions,
    pub policy_revision: String,
    pub api_provider_id: Option<String>,
}

fn stored_script_permissions<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ScriptPermissions, D::Error> {
    let mut profile = serde_json::Value::deserialize(deserializer)?;
    if let Some(rules) = profile.get_mut("rules") {
        garcon_contract::script_permissions::migrate_stored_script_rules(rules);
    }
    serde_json::from_value(profile).map_err(serde::de::Error::custom)
}

impl WorkflowPromptGrant {
    pub(super) fn matches(&self, prompt: &ScheduledPrompt) -> bool {
        matches!(&prompt.target, ScheduledPromptTarget::ExistingChat(target)
            if target.chat_id == self.chat_id && target.busy_behavior == ScheduledPromptBusyBehavior::Skip)
            && matches!(prompt.schedule, ScheduledPromptSchedule::Once(_))
            && self.attempt > 0
            && !self.view_id.is_empty()
            && !self.ownership_epoch.is_empty()
            && !self.executor_id.is_empty()
            && !matches!(
                self.permission_mode,
                PermissionMode::ManualBypass | PermissionMode::BypassPermissions
            )
            && self.script_permissions.mode() == ScriptPermissionMode::Off
    }
}
