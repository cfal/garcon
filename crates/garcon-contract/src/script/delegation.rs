use super::{ScriptChatReceipt, present, rows::ScriptRowStyle};
use crate::user_message_presentation::UserMessagePresentation;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParent {
    pub body: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_chat_id: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_name: bool,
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
        self.style()?
            .user_message(self.r#type.is_some() || self.color.is_some() || self.title.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParentResult {
    pub delivery: String,
}

fn valid_delivery(value: &str) -> bool {
    matches!(value, "started" | "steered")
}

impl ScriptChatReceipt {
    pub fn is_valid(&self) -> bool {
        self.delivery.as_deref().is_none_or(valid_delivery)
    }
}

impl ScriptReplyParentResult {
    pub fn is_valid(&self) -> bool {
        valid_delivery(&self.delivery) || self.delivery == "queued"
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
            Some(UserMessagePresentation::Styled {
                presentation,
                title: title.map(str::to_owned),
                collapsed,
            })
        };
        for (fields, expected) in [
            (vec![], None),
            (
                vec![("collapsible", serde_json::json!(true))],
                Some(UserMessagePresentation::Collapsed),
            ),
            (vec![("collapsible", serde_json::json!(false))], None),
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
}
