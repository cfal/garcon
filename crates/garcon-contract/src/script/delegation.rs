use super::{ScriptChatTurn, present, rows::ScriptRowStyle};
use crate::{
    chat_id::ChatId, garcon_agent_request::is_agent_reference,
    user_message_presentation::UserMessagePresentation,
};
use serde::{Deserialize, Serialize};

const PAGE_BYTES: u32 = 10_000;
pub(crate) const MAX_TURNS: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParent {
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
    pub collapsible: Option<bool>,
}

impl ScriptReplyParent {
    fn style(&self) -> Option<ScriptRowStyle> {
        ScriptRowStyle::parse(
            self.r#type.as_deref(),
            self.color.as_deref(),
            self.title.as_deref(),
            self.collapsible.unwrap_or_default(),
        )
    }

    pub fn is_valid(&self) -> bool {
        self.style().is_some()
    }

    pub fn user_message_presentation(&self) -> Option<UserMessagePresentation> {
        let style = self.style()?;
        let styled = self.r#type.is_some() || self.color.is_some() || self.title.is_some();
        Some(UserMessagePresentation::ReplyFrom {
            from_chat_id: None,
            presentation: styled.then_some(style.presentation),
            title: styled.then_some(style.title).flatten(),
            collapsed: style.collapsed,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParentResult {
    pub turn_id: String,
    pub delivery: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptWatchTurns {
    pub turns: Vec<ScriptChatTurn>,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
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
    pub collapsible: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptWatchTurnsResult {
    pub watch_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetTurn {
    pub chat_id: ChatId,
    pub turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetTurnResult {
    pub chat_id: ChatId,
    pub turn_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub incomplete: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_delivery(value: &str) -> bool {
    matches!(value, "started" | "steered")
}

impl ScriptChatTurn {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.turn_id) && self.delivery.as_deref().is_none_or(valid_delivery)
    }
}

impl ScriptReplyParentResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.turn_id) && valid_delivery(&self.delivery)
    }
}

impl ScriptWatchTurnsResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.watch_id)
    }
}

impl ScriptWatchTurns {
    fn style(&self, collapsed: bool) -> Option<ScriptRowStyle> {
        ScriptRowStyle::parse(
            self.r#type.as_deref(),
            self.color.as_deref(),
            self.title.as_deref(),
            collapsed,
        )
    }

    pub fn row_style(&self) -> Option<ScriptRowStyle> {
        if self.r#type.is_none()
            && self.color.is_none()
            && self.title.is_none()
            && self.collapsible.is_none()
        {
            return None;
        }
        self.style(self.collapsible.unwrap_or_default())
    }

    pub(super) fn is_valid(&self) -> bool {
        (1..=MAX_TURNS).contains(&self.turns.len())
            && self.reference.as_deref().is_none_or(is_agent_reference)
            && self.turns.iter().enumerate().all(|(i, turn)| {
                turn.is_valid()
                    && !self.turns[..i]
                        .iter()
                        .any(|prev| prev.chat_id == turn.chat_id && prev.turn_id == turn.turn_id)
            })
            && self.style(false).is_some()
    }
}

impl ScriptGetTurn {
    pub fn page_bytes(&self) -> usize {
        self.limit_bytes.unwrap_or(PAGE_BYTES).min(PAGE_BYTES) as usize
    }

    pub(super) fn is_valid(&self) -> bool {
        valid_id(&self.turn_id)
            && self
                .limit_bytes
                .is_none_or(|n| (1..=PAGE_BYTES).contains(&n))
    }
}

impl ScriptGetTurnResult {
    pub fn matches_request(&self, request: &ScriptGetTurn) -> bool {
        let bytes = self.text.as_deref().unwrap_or_default().len();
        request.is_valid()
            && self.chat_id == request.chat_id
            && self.turn_id == request.turn_id
            && matches!(
                self.status.as_str(),
                "running" | "completed" | "failed" | "interrupted" | "unknown"
            )
            && bytes <= request.page_bytes()
            && self.next_offset.is_none_or(|next| {
                bytes > 0
                    && request.offset.unwrap_or_default().checked_add(bytes as u32) == Some(next)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli_presentation::{CliCustomStyle, CliPresentation},
        user_message_presentation::UserMessagePresentation,
    };

    #[test]
    fn parent_report_styles_follow_add_row_options() {
        let parse = |fields: &[(&str, serde_json::Value)]| {
            let mut value = serde_json::json!({"body": "Ready"});
            for (key, field) in fields {
                value[key] = field.clone();
            }
            serde_json::from_value::<ScriptReplyParent>(value).ok()
        };
        let styled = |presentation, title: Option<&str>, collapsed| {
            Some(UserMessagePresentation::ReplyFrom {
                from_chat_id: None,
                presentation: Some(presentation),
                title: title.map(str::to_owned),
                collapsed,
            })
        };
        let plain = |collapsed| {
            Some(UserMessagePresentation::ReplyFrom {
                from_chat_id: None,
                presentation: None,
                title: None,
                collapsed,
            })
        };
        for (fields, expected) in [
            (vec![], plain(false)),
            (vec![("collapsible", serde_json::json!(true))], plain(true)),
            (
                vec![("collapsible", serde_json::json!(false))],
                plain(false),
            ),
            (
                vec![("title", serde_json::json!(" Report "))],
                styled(CliPresentation::Notice, Some("Report"), false),
            ),
            (
                vec![
                    ("type", serde_json::json!("info")),
                    ("collapsible", serde_json::json!(true)),
                ],
                styled(CliPresentation::Info, None, true),
            ),
            (
                vec![
                    ("type", serde_json::json!("error")),
                    ("title", serde_json::json!("Report")),
                ],
                styled(CliPresentation::Error, Some("Report"), false),
            ),
            (
                vec![
                    ("color", serde_json::json!("ABCDEF,#123456")),
                    ("title", serde_json::json!(" Report ")),
                    ("collapsible", serde_json::json!(true)),
                ],
                styled(
                    CliPresentation::Custom {
                        custom_style: CliCustomStyle {
                            light_accent: "#abcdef".into(),
                            dark_accent: "#123456".into(),
                        },
                    },
                    Some("Report"),
                    true,
                ),
            ),
        ] {
            let reply = parse(&fields).unwrap();
            assert!(reply.is_valid(), "{fields:?}");
            assert_eq!(reply.user_message_presentation(), expected, "{fields:?}");
            assert_eq!(
                serde_json::to_value(&reply).unwrap()["body"],
                serde_json::json!("Ready")
            );
        }
        let plain = parse(&[]).unwrap();
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!({"body": "Ready"})
        );
        for fields in [
            vec![("type", serde_json::json!("custom"))],
            vec![("type", serde_json::json!("warning"))],
            vec![
                ("type", serde_json::json!("custom")),
                ("color", serde_json::json!("abc")),
            ],
            vec![
                ("type", serde_json::json!("info")),
                ("color", serde_json::json!("abcdef")),
            ],
            vec![("title", serde_json::json!(" "))],
            vec![("title", serde_json::json!("a\nb"))],
            vec![("title", serde_json::json!(5))],
            vec![("color", serde_json::json!(5))],
            vec![("collapsible", serde_json::json!("yes"))],
            vec![("markdown", serde_json::json!(true))],
            vec![("chat_id", serde_json::json!("1700000000000001"))],
        ] {
            assert!(
                !parse(&fields).is_some_and(|reply| reply.is_valid()),
                "{fields:?}"
            );
        }
    }

    #[test]
    fn watch_rows_follow_add_row_options_only_when_asked_for() {
        let watch = |fields: &[(&str, serde_json::Value)]| {
            let mut value =
                serde_json::json!({"turns": [{"chat_id": "1700000000000001", "turn_id": "turn"}]});
            for (key, field) in fields {
                value[key] = field.clone();
            }
            serde_json::from_value::<ScriptWatchTurns>(value).ok()
        };
        let row = |presentation, title: Option<&str>, collapsed| {
            Some(ScriptRowStyle {
                presentation,
                title: title.map(str::to_owned),
                collapsed,
            })
        };
        for (fields, expected) in [
            (vec![], None),
            (
                vec![("collapsible", serde_json::json!(true))],
                row(CliPresentation::Notice, None, true),
            ),
            (
                vec![("title", serde_json::json!(" Results "))],
                row(CliPresentation::Notice, Some("Results"), false),
            ),
            (
                vec![("type", serde_json::json!("error"))],
                row(CliPresentation::Error, None, false),
            ),
            (
                vec![("color", serde_json::json!("ABCDEF,#123456"))],
                row(
                    CliPresentation::Custom {
                        custom_style: CliCustomStyle {
                            light_accent: "#abcdef".into(),
                            dark_accent: "#123456".into(),
                        },
                    },
                    None,
                    false,
                ),
            ),
        ] {
            let parsed = watch(&fields).unwrap();
            assert!(parsed.is_valid(), "{fields:?}");
            assert_eq!(parsed.row_style(), expected, "{fields:?}");
        }
        for fields in [
            vec![("type", serde_json::json!("custom"))],
            vec![
                ("type", serde_json::json!("info")),
                ("color", serde_json::json!("abcdef")),
            ],
            vec![("title", serde_json::json!(" "))],
            vec![("title", serde_json::json!(5))],
            vec![("color", serde_json::json!(5))],
            vec![("collapsible", serde_json::json!("yes"))],
            vec![("markdown", serde_json::json!(true))],
        ] {
            assert!(
                !watch(&fields).is_some_and(|parsed| parsed.is_valid()),
                "{fields:?}"
            );
        }
    }

    #[test]
    fn turn_page_clamps_projection_without_accepting_invalid_limits() {
        let mut request = ScriptGetTurn {
            chat_id: ChatId::parse_str("1700000000000001").unwrap(),
            turn_id: "turn".into(),
            offset: None,
            limit_bytes: None,
        };
        for (limit, bytes, valid) in [
            (None, 10_000, true),
            (Some(0), 0, false),
            (Some(1), 1, true),
            (Some(10_000), 10_000, true),
            (Some(10_001), 10_000, false),
        ] {
            request.limit_bytes = limit;
            assert_eq!(request.page_bytes(), bytes);
            assert_eq!(request.is_valid(), valid);
        }
    }
}
