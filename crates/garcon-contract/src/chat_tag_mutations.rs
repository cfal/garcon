use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_boards::{ChatBoardColumnId, ChatBoardId};
use crate::command_request_validation::present;
use crate::tags::normalize_tag_strings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceChatTagsRequest {
    pub chat_id: String,
    pub expected_tags: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyChatTagDeltaRequest {
    pub chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ChatTagTransitionTarget {
    Column {
        column_id: ChatBoardColumnId,
        #[serde(skip_serializing_if = "Option::is_none")]
        selected_target_tags: Option<Vec<String>>,
    },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionChatTagsRequest {
    pub chat_id: String,
    pub board_id: ChatBoardId,
    pub source_column_id: ChatBoardColumnId,
    pub target: ChatTagTransitionTarget,
    pub expected_catalog_revision: u64,
    pub expected_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTagsMutationResponse {
    pub success: bool,
    pub chat_id: String,
    pub tags: Vec<String>,
    pub added_tags: Vec<String>,
    pub removed_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoverChatTagsResponse {
    pub success: bool,
    pub chat_id: String,
    #[serde(deserialize_with = "crate::tags::deserialize_canonical_tags")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatTagErrorCodes {
    pub validation_failed: &'static str,
    pub revision_conflict: &'static str,
    pub save_failed: &'static str,
    pub save_unknown: &'static str,
}

pub const CHAT_TAG_ERROR_CODES: ChatTagErrorCodes = ChatTagErrorCodes {
    validation_failed: "CHAT_TAG_VALIDATION_FAILED",
    revision_conflict: "CHAT_TAG_REVISION_CONFLICT",
    save_failed: "CHAT_TAG_SAVE_FAILED",
    save_unknown: "CHAT_TAG_SAVE_UNKNOWN",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChatTagSaveFailedCode {
    ChatTagSaveFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChatTagSaveUnknownCode {
    ChatTagSaveUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum CommandTagMutationOutcome {
    Applied {
        added_tags: Vec<String>,
    },
    NotApplied {
        error_code: ChatTagSaveFailedCode,
        retryable: bool,
    },
    Unknown {
        error_code: ChatTagSaveUnknownCode,
        recovery_required: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TagStatus {
    Applied,
    NotApplied,
    Unknown,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TagOutcomeFields {
    status: TagStatus,
    #[serde(default, deserialize_with = "present")]
    added_tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    error_code: Option<String>,
    #[serde(default, deserialize_with = "present")]
    retryable: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    recovery_required: Option<bool>,
}

pub fn normalize_command_tag_mutation_outcome(value: &Value) -> Option<CommandTagMutationOutcome> {
    let TagOutcomeFields {
        status,
        added_tags,
        error_code,
        retryable,
        recovery_required,
    } = crate::strict_json::decode(value).ok()?;
    match (
        status,
        added_tags,
        error_code.as_deref(),
        retryable,
        recovery_required,
    ) {
        (TagStatus::Applied, Some(added_tags), None, None, None)
            if normalize_tag_strings(added_tags.iter().map(String::as_str)) == added_tags =>
        {
            Some(CommandTagMutationOutcome::Applied { added_tags })
        }
        (TagStatus::NotApplied, None, Some(code), Some(true), None)
            if code == CHAT_TAG_ERROR_CODES.save_failed =>
        {
            Some(CommandTagMutationOutcome::NotApplied {
                error_code: ChatTagSaveFailedCode::ChatTagSaveFailed,
                retryable: true,
            })
        }
        (TagStatus::Unknown, None, Some(code), None, Some(true))
            if code == CHAT_TAG_ERROR_CODES.save_unknown =>
        {
            Some(CommandTagMutationOutcome::Unknown {
                error_code: ChatTagSaveUnknownCode::ChatTagSaveUnknown,
                recovery_required: true,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_canonical_recovery_response() {
        let recovery = json!({"success":true,"chatId":"chat-1","tags":["ready"]});
        let decoded: RecoverChatTagsResponse = serde_json::from_value(recovery.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), recovery);
    }

    #[test]
    fn rejects_unknown_recovery_keys() {
        let recovery = json!({"success":true,"chatId":"chat-1","tags":[],"extra":true});
        assert!(serde_json::from_value::<RecoverChatTagsResponse>(recovery).is_err());
    }

    #[test]
    fn rejects_mixed_tag_outcomes_and_noncanonical_tags() {
        for value in [
            json!({"status":"applied","addedTags":["Ready"]}),
            json!({"status":"applied","addedTags":[],"retryable":null}),
            json!({"status":"applied","addedTags":[],"extra":false}),
            json!({"status":"unknown","errorCode":"CHAT_TAG_SAVE_UNKNOWN","recoveryRequired":false}),
            json!({"status":"not-applied","errorCode":"CHAT_TAG_SAVE_FAILED","retryable":true,"addedTags":[]}),
        ] {
            assert_eq!(normalize_command_tag_mutation_outcome(&value), None);
        }
    }

    #[test]
    fn parses_every_accepted_command_tag_outcome() {
        for value in [
            json!({"status":"applied","addedTags":["ready"]}),
            json!({"status":"not-applied","errorCode":"CHAT_TAG_SAVE_FAILED","retryable":true}),
            json!({"status":"unknown","errorCode":"CHAT_TAG_SAVE_UNKNOWN","recoveryRequired":true}),
        ] {
            assert_eq!(
                serde_json::to_value(normalize_command_tag_mutation_outcome(&value).unwrap())
                    .unwrap(),
                value
            );
        }
    }
}
