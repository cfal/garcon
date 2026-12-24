use serde::{Deserialize, Deserializer, Serialize};

use crate::chat_id::ChatId;
use crate::chat_modes::PermissionMode;
use crate::scheduled_prompts::{ScheduleForChatFirstRun, ScheduledPromptBusyBehavior};
use crate::script_permissions::RequestedScriptPermissions;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStartChat {
    #[serde(default)]
    pub preambles: Vec<String>,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub copy_history: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_permissions: Option<RequestedScriptPermissions>,
    #[serde(default)]
    pub notify: bool,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptResumeChat {
    #[serde(default)]
    pub allow_steer: bool,
    pub chat_id: ChatId,
    pub prompt: String,
    pub notify: bool,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChildTarget {
    pub chat_id: ChatId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptSendMessage {
    pub recipients: Vec<ChatId>,
    pub body: String,
    pub hide_sender: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptSchedule {
    #[serde(deserialize_with = "strict_first_run")]
    pub first_run: ScheduleForChatFirstRun,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_at: Option<String>,
    pub busy: ScheduledPromptBusyBehavior,
    pub body: String,
}

fn strict_first_run<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ScheduleForChatFirstRun, D::Error> {
    #[derive(Deserialize)]
    #[serde(
        tag = "type",
        rename_all = "kebab-case",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )]
    enum FirstRun {
        After { minutes: garcon_js::Number },
        AfterInterval {},
        At { at_utc: String },
    }
    Ok(match FirstRun::deserialize(deserializer)? {
        FirstRun::After { minutes } => ScheduleForChatFirstRun::After { minutes },
        FirstRun::AfterInterval {} => ScheduleForChatFirstRun::AfterInterval,
        FirstRun::At { at_utc } => ScheduleForChatFirstRun::At { at_utc },
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatTurn {
    pub chat_id: ChatId,
    pub turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatReceipt {
    pub chat_id: ChatId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptMessageReceipt {
    pub chat_id: ChatId,
    pub status: ScriptMessageStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduledPrompt {
    pub schedule_id: String,
    pub next_run_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_at: Option<String>,
    pub busy: ScheduledPromptBusyBehavior,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptMessageStatus {
    Delivered,
    Queued,
}
