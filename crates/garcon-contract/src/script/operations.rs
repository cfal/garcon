use serde::{Deserialize, Deserializer, Serialize};

use crate::chat_id::ChatId;
use crate::chat_modes::PermissionMode;
use crate::scheduled_prompts::{ScheduleForChatFirstRun, ScheduledPromptBusyBehavior};
use crate::script_permissions::RequestedScriptPermissions;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStartChat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub preambles: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    pub prompt: String,
    #[serde(flatten)]
    pub style: ScriptMessageStyle,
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
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptResumeChat {
    #[serde(flatten)]
    pub settings: ScriptResumeSettings,
    #[serde(default)]
    pub allow_steer: bool,
    pub chat_id: ChatId,
    pub prompt: String,
    #[serde(flatten)]
    pub style: ScriptMessageStyle,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptResumeSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::chat_modes::ThinkingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptMessageStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
}
impl ScriptMessageStyle {
    pub fn parse(&self) -> Option<super::ScriptRowStyle> {
        super::ScriptRowStyle::parse(
            self.r#type.as_deref(),
            self.color.as_deref(),
            self.message_title.as_deref(),
            self.collapsible.unwrap_or_default(),
        )
    }
    pub fn presentation(
        &self,
    ) -> Option<crate::user_message_presentation::UserMessagePresentation> {
        use crate::user_message_presentation::UserMessagePresentation;
        let style = self.parse()?;
        if self.r#type.is_none() && self.color.is_none() && self.message_title.is_none() {
            return style
                .collapsed
                .then_some(UserMessagePresentation::Collapsed);
        }
        Some(UserMessagePresentation::Styled {
            presentation: style.presentation,
            title: style.title,
            collapsed: style.collapsed,
        })
    }
}
