use serde::{Deserialize, Serialize};

use crate::{
    chat_export_contracts::{
        TRANSCRIPT_EXPORT_CATEGORIES, TranscriptExportCategory, TranscriptExportFormat,
    },
    chat_id::ChatId,
    handoff_sizing::{HANDOFF_CONTEXT_WINDOW_MAX_TOKENS, HANDOFF_CONTEXT_WINDOW_MIN_TOKENS},
};

pub const SCRIPT_EXPORT_MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportFile {
    pub chat_id: ChatId,
    pub path: String,
    pub total_bytes: u64,
    pub expires_at: String,
}

pub const SCRIPT_DOCUMENT_PAGE_BYTES: u32 = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportChat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<ChatId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<TranscriptExportFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<TranscriptExportCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub to_file: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportHandoff {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<ChatId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub to_file: bool,
}

pub fn script_document_cursor(value: &str) -> Option<(usize, u64)> {
    if value.len() != 96
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    let offset = usize::from_str_radix(&value[..16], 16).ok()?;
    let ordinal = u64::from_str_radix(&value[16..32], 16).ok()?;
    (offset > 0).then_some((offset, ordinal))
}

fn valid_page(cursor: Option<&str>, limit: Option<u32>) -> bool {
    limit.is_none_or(|size| (4..=SCRIPT_DOCUMENT_PAGE_BYTES).contains(&size))
        && cursor.is_none_or(|value| script_document_cursor(value).is_some())
}

impl ScriptExportChat {
    pub fn is_valid(&self) -> bool {
        (self.to_file || valid_page(self.cursor.as_deref(), self.limit_bytes))
            && self.exclude.len() <= TRANSCRIPT_EXPORT_CATEGORIES.len()
            && self
                .exclude
                .iter()
                .enumerate()
                .all(|(i, category)| !self.exclude[..i].contains(category))
    }
}

impl ScriptExportHandoff {
    pub fn is_valid(&self) -> bool {
        (self.to_file || valid_page(self.cursor.as_deref(), self.limit_bytes))
            && self.context_window_size.is_none_or(|size| {
                (HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS)
                    .contains(&size)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptExportChatResult {
    pub chat_id: ChatId,
    pub document: String,
    pub total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

pub type ScriptExportHandoffResult = ScriptExportChatResult;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worst_case_escaped_page_fits_script_value() {
        let page = ScriptExportChatResult {
            chat_id: ChatId::parse_str("1785337200123456").unwrap(),
            document: "\0".repeat(SCRIPT_DOCUMENT_PAGE_BYTES as usize),
            total_bytes: 10001,
            next_cursor: Some("a".repeat(96)),
        };
        assert!(crate::script::script_fits_encoded(
            &page,
            crate::script::SCRIPT_MAX_VALUE_BYTES
        ));
    }

    #[test]
    fn projection_options_are_bounded_after_decode() {
        assert!(ScriptExportChat::default().is_valid());
        assert!(ScriptExportHandoff::default().is_valid());
        assert!(garcon_js::json::from_str::<ScriptExportChat>(r#"{"path":"out"}"#).is_err());
        for input in [
            r#"{"context_window_size":1023}"#,
            r#"{"limit_bytes":3}"#,
            r#"{"limit_bytes":10001}"#,
            r#"{"cursor":"bad"}"#,
        ] {
            assert!(
                !garcon_js::json::from_str::<ScriptExportHandoff>(input)
                    .unwrap()
                    .is_valid()
            );
        }
        assert!(
            !garcon_js::json::from_str::<ScriptExportChat>(
                r#"{"exclude":["reasoning","reasoning"]}"#
            )
            .unwrap()
            .is_valid()
        );
    }
}
