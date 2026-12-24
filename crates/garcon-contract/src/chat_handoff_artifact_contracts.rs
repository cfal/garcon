use garcon_js::utf16;
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};

use crate::chat_export_contracts::{TRANSCRIPT_EXPORT_CATEGORIES, is_canonical_timestamp};
use crate::chat_id::ChatId;
use crate::handoff_sizing::{
    AgentSwitchContextWindowTokens, HANDOFF_CONTEXT_WINDOW_MAX_TOKENS,
    HANDOFF_CONTEXT_WINDOW_MIN_TOKENS, usable_handoff_token_budget,
};
use crate::transcript_entry_categories::{
    TranscriptEntryCategory, TranscriptEntryOptionalCategory,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHandoffArtifactRequest {
    pub chat_id: ChatId,
    pub context_window_tokens: AgentSwitchContextWindowTokens,
}

pub const CHAT_HANDOFF_ARTIFACT_FOLD: &str = "handoff-v1";
pub const CHAT_HANDOFF_ARTIFACT_GAP_UNIT: &str = "eligible-entry";

pub(crate) type ChatHandoffArtifactExclusionCategory = TranscriptEntryCategory;
pub const CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES: [ChatHandoffArtifactExclusionCategory;
    TRANSCRIPT_EXPORT_CATEGORIES.len() + 1] = {
    let mut categories =
        [TranscriptEntryCategory::Conversation; TRANSCRIPT_EXPORT_CATEGORIES.len() + 1];
    let mut index = 0;
    while index < TRANSCRIPT_EXPORT_CATEGORIES.len() {
        categories[index + 1] =
            TranscriptEntryCategory::Optional(TRANSCRIPT_EXPORT_CATEGORIES[index]);
        index += 1;
    }
    categories
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatHandoffArtifactExcludedEntryCount {
    #[serde(deserialize_with = "exclusion_category")]
    pub category: ChatHandoffArtifactExclusionCategory,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHandoffArtifactResponse {
    pub success: bool,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub generated_at: String,
    pub context_window_tokens: AgentSwitchContextWindowTokens,
    pub usable_token_budget: u64,
    pub estimated_tokens: u64,
    pub fold: &'static str,
    pub gap_unit: &'static str,
    pub source_entry_count: u64,
    pub eligible_entry_count: u64,
    pub excluded_entry_counts: Vec<ChatHandoffArtifactExcludedEntryCount>,
    pub included_entry_count: u64,
    pub budget_omitted_entry_count: u64,
    pub abridged_entry_count: u64,
    pub gap_count: u64,
    pub projection_truncated: bool,
    pub document_code_units: u64,
    pub document: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ChatHandoffArtifactContractError(String);

impl ChatHandoffArtifactContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub const NAME: &str = "ChatHandoffArtifactContractError";
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatHandoffArtifactResponseBody {
    success: bool,
    chat_id: ChatId,
    transcript_view_id: String,
    last_ordinal: u64,
    generated_at: String,
    context_window_tokens: AgentSwitchContextWindowTokens,
    usable_token_budget: u64,
    estimated_tokens: u64,
    fold: String,
    gap_unit: String,
    source_entry_count: u64,
    eligible_entry_count: u64,
    excluded_entry_counts: Vec<ChatHandoffArtifactExcludedEntryCount>,
    included_entry_count: u64,
    budget_omitted_entry_count: u64,
    abridged_entry_count: u64,
    gap_count: u64,
    projection_truncated: bool,
    document_code_units: u64,
    document: String,
}

impl<'de> Deserialize<'de> for ChatHandoffArtifactResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ChatHandoffArtifactResponseBody::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

impl TryFrom<ChatHandoffArtifactResponseBody> for ChatHandoffArtifactResponse {
    type Error = ChatHandoffArtifactContractError;

    fn try_from(body: ChatHandoffArtifactResponseBody) -> Result<Self, Self::Error> {
        use ChatHandoffArtifactContractError as Error;
        if !body.success {
            return Err(Error::new("success must be true"));
        }
        if body.transcript_view_id.is_empty() {
            return Err(Error::new("transcriptViewId is invalid"));
        }
        if !is_canonical_timestamp(&body.generated_at) {
            return Err(Error::new("generatedAt is invalid"));
        }
        if !(HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS)
            .contains(&body.context_window_tokens)
        {
            return Err(Error::new("contextWindowTokens is invalid"));
        }
        if body.usable_token_budget as f64
            != usable_handoff_token_budget(f64::from(body.context_window_tokens))
        {
            return Err(Error::new(
                "usableTokenBudget is inconsistent with contextWindowTokens",
            ));
        }
        if body.estimated_tokens > body.usable_token_budget {
            return Err(Error::new("estimatedTokens exceeds usableTokenBudget"));
        }
        if body.fold != CHAT_HANDOFF_ARTIFACT_FOLD {
            return Err(Error::new("fold is invalid"));
        }
        if body.gap_unit != CHAT_HANDOFF_ARTIFACT_GAP_UNIT {
            return Err(Error::new("gapUnit is invalid"));
        }
        check_excluded_entry_counts(&body.excluded_entry_counts)?;
        if body.eligible_entry_count
            + body
                .excluded_entry_counts
                .iter()
                .map(|entry| entry.count)
                .sum::<u64>()
            != body.source_entry_count
        {
            return Err(Error::new(
                "source, eligible, and excluded entry counts are inconsistent",
            ));
        }
        if body.included_entry_count + body.budget_omitted_entry_count != body.eligible_entry_count
        {
            return Err(Error::new(
                "eligible, included, and budget-omitted entry counts are inconsistent",
            ));
        }
        if body.abridged_entry_count > body.included_entry_count {
            return Err(Error::new("abridgedEntryCount exceeds includedEntryCount"));
        }
        if body.gap_count > body.budget_omitted_entry_count {
            return Err(Error::new(
                "gapCount is inconsistent with budgetOmittedEntryCount",
            ));
        }
        if body.projection_truncated
            != (body.budget_omitted_entry_count > 0 || body.abridged_entry_count > 0)
        {
            return Err(Error::new(
                "projectionTruncated is inconsistent with entry counts",
            ));
        }
        if !body.document.ends_with('\n') {
            return Err(Error::new("document must be a string ending in a newline"));
        }
        if utf16::len(&body.document) as u64 != body.document_code_units {
            return Err(Error::new(
                "documentCodeUnits is inconsistent with document",
            ));
        }
        Ok(Self {
            success: true,
            chat_id: body.chat_id,
            transcript_view_id: body.transcript_view_id,
            last_ordinal: body.last_ordinal,
            generated_at: body.generated_at,
            context_window_tokens: body.context_window_tokens,
            usable_token_budget: body.usable_token_budget,
            estimated_tokens: body.estimated_tokens,
            fold: CHAT_HANDOFF_ARTIFACT_FOLD,
            gap_unit: CHAT_HANDOFF_ARTIFACT_GAP_UNIT,
            source_entry_count: body.source_entry_count,
            eligible_entry_count: body.eligible_entry_count,
            excluded_entry_counts: body.excluded_entry_counts,
            included_entry_count: body.included_entry_count,
            budget_omitted_entry_count: body.budget_omitted_entry_count,
            abridged_entry_count: body.abridged_entry_count,
            gap_count: body.gap_count,
            projection_truncated: body.projection_truncated,
            document_code_units: body.document_code_units,
            document: body.document,
        })
    }
}

fn check_excluded_entry_counts(
    counts: &[ChatHandoffArtifactExcludedEntryCount],
) -> Result<(), ChatHandoffArtifactContractError> {
    if let Some(index) = counts.iter().position(|entry| entry.count == 0) {
        return Err(ChatHandoffArtifactContractError::new(format!(
            "excludedEntryCounts[{index}].count must be positive"
        )));
    }
    let canonical = CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES
        .into_iter()
        .filter(|category| counts.iter().any(|entry| entry.category == *category));
    if !counts.iter().map(|entry| entry.category).eq(canonical) {
        return Err(ChatHandoffArtifactContractError::new(
            "excludedEntryCounts must be unique and in canonical order",
        ));
    }
    Ok(())
}

fn exclusion_category<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ChatHandoffArtifactExclusionCategory, D::Error> {
    let name = String::deserialize(deserializer)?;
    if name == "conversation" {
        return Ok(TranscriptEntryCategory::Conversation);
    }
    TranscriptEntryOptionalCategory::deserialize(IntoDeserializer::<D::Error>::into_deserializer(
        name,
    ))
    .map(TranscriptEntryCategory::Optional)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::strict_json::{self, StrictJsonError};

    fn category(name: Value) -> Result<ChatHandoffArtifactExclusionCategory, StrictJsonError> {
        strict_json::decode::<ChatHandoffArtifactExcludedEntryCount>(
            &json!({ "category": name, "count": 1 }),
        )
        .map(|entry| entry.category)
    }

    #[test]
    fn reads_each_exclusion_category_by_its_wire_name_alone() {
        for expected in CHAT_HANDOFF_ARTIFACT_EXCLUSION_CATEGORIES {
            assert_eq!(category(json!(expected)).unwrap(), expected);
        }
        for refused in [
            json!("tools"),
            json!("Conversation"),
            json!({ "conversation": null }),
            json!(["conversation"]),
            Value::Null,
        ] {
            assert!(category(refused.clone()).is_err(), "{refused}");
        }
    }
}
