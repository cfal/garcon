use super::{SCRIPT_MAX_VALUE_BYTES, script_fits_encoded};
use crate::{
    chat_id::ChatId, chat_title_contracts::is_chat_title_within_limit, tags::normalize_tag_slug,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRenameChat {
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub chat_id: Option<ChatId>,
    pub title: String,
}

impl ScriptRenameChat {
    pub fn is_valid(&self) -> bool {
        let title = garcon_js::trim(&self.title);
        !title.is_empty()
            && is_chat_title_within_limit(title)
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptArchiveChat {
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub chat_id: Option<ChatId>,
}

impl ScriptArchiveChat {
    pub fn is_valid(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptSetChatTags {
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub chat_id: Option<ChatId>,
    pub tags: Vec<String>,
}

impl ScriptSetChatTags {
    pub fn is_valid(&self) -> bool {
        script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
            && self
                .tags
                .iter()
                .all(|tag| !normalize_tag_slug(tag).is_empty())
    }
}

pub type ScriptUnarchiveChat = ScriptArchiveChat;
pub type ScriptPinChat = ScriptArchiveChat;
pub type ScriptUnpinChat = ScriptArchiveChat;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptMetadataResult {
    pub chat_id: ChatId,
    pub success: bool,
}

pub type ScriptRenameChatResult = ScriptMetadataResult;
pub type ScriptArchiveChatResult = ScriptMetadataResult;
pub type ScriptUnarchiveChatResult = ScriptMetadataResult;
pub type ScriptPinChatResult = ScriptMetadataResult;
pub type ScriptUnpinChatResult = ScriptMetadataResult;
pub type ScriptSetChatTagsResult = ScriptMetadataResult;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_title_contracts::CHAT_TITLE_MAX_BYTES;

    #[test]
    fn optional_target_must_be_a_chat_when_supplied() {
        let input: ScriptPinChat = garcon_js::json::from_str("{}").unwrap();
        assert!(input.chat_id.is_none());
        assert_eq!(serde_json::to_string(&input).unwrap(), "{}");
        for invalid in [
            r#"{"chat_id":null}"#,
            r#"{"chat_id":"invalid"}"#,
            r#"{"chatId":"1796000000000500"}"#,
        ] {
            assert!(garcon_js::json::from_str::<ScriptPinChat>(invalid).is_err());
        }
    }

    #[test]
    fn rename_checks_trimmed_title_byte_limit() {
        let valid = |title| {
            ScriptRenameChat {
                chat_id: None,
                title,
            }
            .is_valid()
        };
        assert!(!valid("  ".into()));
        assert!(valid("é".repeat(CHAT_TITLE_MAX_BYTES / 2)));
        assert!(!valid("é".repeat(CHAT_TITLE_MAX_BYTES / 2 + 1)));
    }

    #[test]
    fn tags_require_explicit_clear() {
        let valid = |tags| {
            ScriptSetChatTags {
                chat_id: None,
                tags,
            }
            .is_valid()
        };
        assert!(valid(vec![]));
        assert!(valid(vec!["Team One".into()]));
        assert!(!valid(vec!["---".into()]));
        assert!(!valid(vec!["a".repeat(SCRIPT_MAX_VALUE_BYTES)]));
        assert!(garcon_js::json::from_str::<ScriptSetChatTags>("{}").is_err());
    }
}
