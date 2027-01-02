use super::present;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    chat_id::ChatId,
    chat_row_contracts::AddChatRowRequest,
    cli_presentation::{CliCustomStyle, CliPresentation, normalize_cli_hex_color},
    garcon_agent_request::is_agent_reference,
    user_message_presentation::UserMessagePresentation,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAddRow {
    pub body: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub r#type: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub color: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub markdown: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub collapsible: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAddChatRow {
    pub chat_id: ChatId,
    pub body: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub r#type: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub color: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub markdown: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub collapsible: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub idempotency_key: Option<String>,
}

pub(crate) fn script_presentation(
    r#type: Option<&str>,
    color: Option<&str>,
) -> Option<CliPresentation> {
    match (r#type, color) {
        (None | Some("notice"), None) => Some(CliPresentation::Notice),
        (Some("info"), None) => Some(CliPresentation::Info),
        (Some("error"), None) => Some(CliPresentation::Error),
        (None, Some(colors)) => {
            let (light, dark) = colors.split_once(',').unwrap_or((colors, colors));
            Some(CliPresentation::Custom {
                custom_style: CliCustomStyle {
                    light_accent: normalize_cli_hex_color(light)?,
                    dark_accent: normalize_cli_hex_color(dark)?,
                },
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptRowStyle {
    pub presentation: CliPresentation,
    pub title: Option<String>,
    pub collapsed: bool,
}

impl ScriptRowStyle {
    pub fn parse(
        r#type: Option<&str>,
        color: Option<&str>,
        title: Option<&str>,
        collapsed: bool,
    ) -> Option<Self> {
        Some(Self {
            presentation: script_presentation(r#type, color)?,
            title: crate::chat_row_contracts::parse_chat_row_title(&json!(title))
                .ok()?
                .map(str::to_owned),
            collapsed,
        })
    }

    pub(super) fn user_message(self, styled: bool) -> Option<UserMessagePresentation> {
        if !styled {
            return self.collapsed.then_some(UserMessagePresentation::Collapsed);
        }
        Some(UserMessagePresentation::Styled {
            presentation: self.presentation,
            title: self.title,
            collapsed: self.collapsed,
        })
    }
}

impl ScriptAddRow {
    fn presentation(&self) -> Option<CliPresentation> {
        script_presentation(self.r#type.as_deref(), self.color.as_deref())
    }

    pub fn is_valid(&self) -> bool {
        self.idempotency_key
            .as_deref()
            .is_none_or(is_agent_reference)
            && self.presentation().is_some()
            && crate::chat_row_contracts::parse_chat_row_content(&json!(self.body)).is_ok()
            && crate::chat_row_contracts::parse_chat_row_title(&json!(self.title)).is_ok()
    }

    pub fn row_request(
        &self,
        chat: &ChatId,
        view: &str,
        request_id: &str,
        message_id: &str,
    ) -> Option<AddChatRowRequest> {
        if self
            .idempotency_key
            .as_deref()
            .is_some_and(|value| !is_agent_reference(value))
        {
            return None;
        }
        AddChatRowRequest::decode(&json!({
            "chatId": chat,
            "transcriptViewId": view,
            "clientRequestId": request_id,
            "clientMessageId": message_id,
            "presentation": self.presentation()?,
            "format": if self.markdown.unwrap_or_default() { "markdown" } else { "plain" },
            "disclosure": if self.collapsible.unwrap_or_default() { "collapsed" } else { "expanded" },
            "title": self.title,
            "content": self.body,
        })).ok()
    }
}

impl ScriptAddChatRow {
    pub fn row(&self) -> ScriptAddRow {
        ScriptAddRow {
            body: self.body.clone(),
            r#type: self.r#type.clone(),
            color: self.color.clone(),
            title: self.title.clone(),
            markdown: self.markdown,
            collapsible: self.collapsible,
            idempotency_key: self.idempotency_key.clone(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.row().is_valid()
    }

    pub fn row_request(
        &self,
        view: &str,
        request_id: &str,
        message_id: &str,
    ) -> Option<AddChatRowRequest> {
        self.row()
            .row_request(&self.chat_id, view, request_id, message_id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAddRowResult {
    pub chat_id: String,
    pub transcript_view_id: String,
    pub ordinal: u64,
    pub duplicate: bool,
}

impl ScriptAddRowResult {
    pub fn is_valid(&self) -> bool {
        ChatId::parse_str(&self.chat_id).is_ok()
            && !self.transcript_view_id.trim().is_empty()
            && (1..=9_007_199_254_740_991).contains(&self.ordinal)
            && super::script_fits_encoded(self, super::SCRIPT_MAX_VALUE_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_presentation::{CliBodyDisclosure, CliRowFormat};

    #[test]
    fn row_defaults_and_cli_normalization() {
        let chat = ChatId::parse_str("1785337200123456").unwrap();
        let row: ScriptAddRow = serde_json::from_value(json!({"body":" text "})).unwrap();
        assert_eq!(
            serde_json::to_value(&row).unwrap(),
            json!({"body":" text "})
        );
        let request = row
            .row_request(&chat, "view", "request", "message")
            .unwrap();
        assert_eq!(request.presentation, CliPresentation::Notice);
        assert_eq!(request.content, " text ");
        assert_eq!(request.format, CliRowFormat::Plain);
        assert_eq!(request.disclosure, CliBodyDisclosure::Expanded);
        let row: ScriptAddRow = serde_json::from_value(json!({
            "body": "x",
            "title": " A ",
            "color": "ABCDEF,#123456",
            "markdown": true,
            "collapsible": true,
            "idempotency_key": "step-1"
        }))
        .unwrap();
        assert!(row.is_valid());
        let request = row
            .row_request(&chat, "view", "request", "message")
            .unwrap();
        assert_eq!(request.title.as_deref(), Some("A"));
        assert_eq!(request.format, CliRowFormat::Markdown);
        assert_eq!(request.disclosure, CliBodyDisclosure::Collapsed);
        assert_eq!(
            request.presentation,
            CliPresentation::Custom {
                custom_style: CliCustomStyle {
                    light_accent: "#abcdef".into(),
                    dark_accent: "#123456".into()
                }
            }
        );
    }

    #[test]
    fn a_row_for_another_chat_names_its_target_and_takes_the_same_options() {
        let chat = ChatId::parse_str("1785337200123457").unwrap();
        let row: ScriptAddChatRow = serde_json::from_value(json!({
            "chat_id": chat,
            "body": "x",
            "type": "info",
            "collapsible": true,
            "idempotency_key": "note-2"
        }))
        .unwrap();
        assert!(row.is_valid());
        let request = row.row_request("view", "request", "message").unwrap();
        assert_eq!(request.chat_id, chat);
        assert_eq!(request.presentation, CliPresentation::Info);
        assert_eq!(request.disclosure, CliBodyDisclosure::Collapsed);
        for invalid in [
            json!({"body":"x"}),
            json!({"chat_id":"invalid","body":"x"}),
            json!({"chat_id":chat,"body":"x","idempotency_key":" "}),
        ] {
            assert!(
                !serde_json::from_value::<ScriptAddChatRow>(invalid)
                    .is_ok_and(|row| row.is_valid())
            );
        }
    }

    #[test]
    fn receipt_requires_a_positive_ordinal_and_bounded_view() {
        let mut receipt = ScriptAddRowResult {
            chat_id: "1785337200123456".into(),
            transcript_view_id: "view".into(),
            ordinal: 1,
            duplicate: true,
        };
        assert!(receipt.is_valid());
        receipt.ordinal = 0;
        assert!(!receipt.is_valid());
        receipt.ordinal = 1;
        receipt.transcript_view_id = "x".repeat(65536);
        assert!(!receipt.is_valid());
    }

    #[test]
    fn rejects_invalid_options() {
        for options in [
            json!({"body":" "}),
            json!({"body":"x".repeat(65537)}),
            json!({"body":"x","title":"a\nb"}),
            json!({"body":"x","type":"custom"}),
            json!({"body":"x","type":"info","color":"abcdef"}),
            json!({"body":"x","color":"fff"}),
            json!({"body":"x","chat_id":"1785337200123456"}),
            json!({"body":"x","ref":"step-1"}),
            json!({"body":"x","idempotency_key":" "}),
            json!({"body":"x","extra":true}),
        ] {
            assert!(
                !serde_json::from_value::<ScriptAddRow>(options).is_ok_and(|row| row.is_valid())
            );
        }
    }
}
