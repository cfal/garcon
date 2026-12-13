use garcon_js::clock::{parse_iso_timestamp, to_iso_string};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_id::ChatId;
pub use crate::transcript_entry_categories::TRANSCRIPT_ENTRY_CATEGORY_ALIASES as TRANSCRIPT_EXPORT_CATEGORY_ALIASES;
pub use crate::transcript_entry_categories::TRANSCRIPT_ENTRY_OPTIONAL_CATEGORIES as TRANSCRIPT_EXPORT_CATEGORIES;
use crate::transcript_entry_categories::{
    TranscriptEntryOptionalCategory, canonical_transcript_entry_optional_categories,
    is_transcript_entry_optional_category,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptExportFormat {
    Markdown,
    Xml,
}

pub const TRANSCRIPT_EXPORT_FORMATS: &[TranscriptExportFormat] = &[
    TranscriptExportFormat::Markdown,
    TranscriptExportFormat::Xml,
];
pub type TranscriptExportCategory = TranscriptEntryOptionalCategory;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptExportOmittedCount {
    pub category: TranscriptExportCategory,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "TranscriptExportResponseBody")]
pub struct TranscriptExportResponse {
    pub success: bool,
    pub chat_id: ChatId,
    pub format: TranscriptExportFormat,
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub generated_at: String,
    pub entry_count: u64,
    pub total_entry_count: u64,
    pub exclusions: Vec<TranscriptExportCategory>,
    pub omitted: Vec<TranscriptExportOmittedCount>,
    pub document: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TranscriptExportContractError(String);

impl TranscriptExportContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub const NAME: &str = "TranscriptExportContractError";
}

pub fn is_transcript_export_format(value: &Value) -> Option<TranscriptExportFormat> {
    match value.as_str()? {
        "markdown" => Some(TranscriptExportFormat::Markdown),
        "xml" => Some(TranscriptExportFormat::Xml),
        _ => None,
    }
}

pub fn is_transcript_export_category(value: &Value) -> Option<TranscriptExportCategory> {
    is_transcript_entry_optional_category(value)
}

pub fn canonical_transcript_export_categories(
    categories: impl IntoIterator<Item = TranscriptExportCategory>,
) -> Vec<TranscriptExportCategory> {
    canonical_transcript_entry_optional_categories(categories)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptExportResponseBody {
    success: bool,
    chat_id: ChatId,
    format: TranscriptExportFormat,
    transcript_view_id: String,
    last_ordinal: u64,
    generated_at: String,
    entry_count: u64,
    total_entry_count: u64,
    exclusions: Vec<TranscriptExportCategory>,
    omitted: Vec<TranscriptExportOmittedCount>,
    document: String,
}

impl TryFrom<TranscriptExportResponseBody> for TranscriptExportResponse {
    type Error = TranscriptExportContractError;

    fn try_from(body: TranscriptExportResponseBody) -> Result<Self, Self::Error> {
        use TranscriptExportContractError as Error;
        if !body.success {
            return Err(Error::new("success must be true"));
        }
        if body.transcript_view_id.is_empty() {
            return Err(Error::new("transcriptViewId is invalid"));
        }
        if !is_canonical_timestamp(&body.generated_at) {
            return Err(Error::new("generatedAt is invalid"));
        }
        if body.entry_count > body.total_entry_count {
            return Err(Error::new("entryCount exceeds totalEntryCount"));
        }
        if canonical_transcript_export_categories(body.exclusions.iter().copied())
            != body.exclusions
        {
            return Err(Error::new(
                "exclusions must be unique and in canonical order",
            ));
        }
        if !body
            .omitted
            .iter()
            .map(|entry| entry.category)
            .eq(body.exclusions.iter().copied())
            || body.omitted.iter().map(|entry| entry.count).sum::<u64>()
                != body.total_entry_count - body.entry_count
        {
            return Err(Error::new(
                "omitted counts are inconsistent with exclusions and entry counts",
            ));
        }
        if !body.document.ends_with('\n') {
            return Err(Error::new("document must be a string ending in a newline"));
        }
        Ok(Self {
            success: true,
            chat_id: body.chat_id,
            format: body.format,
            transcript_view_id: body.transcript_view_id,
            last_ordinal: body.last_ordinal,
            generated_at: body.generated_at,
            entry_count: body.entry_count,
            total_entry_count: body.total_entry_count,
            exclusions: body.exclusions,
            omitted: body.omitted,
            document: body.document,
        })
    }
}

pub(crate) fn is_canonical_timestamp(text: &str) -> bool {
    parse_iso_timestamp(text)
        .and_then(|epoch| to_iso_string(epoch).ok())
        .as_deref()
        == Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defines_the_closed_format_category_and_cli_alias_vocabularies() {
        use TranscriptEntryOptionalCategory::{Handoffs, ToolCalls, ToolResults};
        assert_eq!(json!(TRANSCRIPT_EXPORT_FORMATS), json!(["markdown", "xml"]));
        assert_eq!(
            json!(TRANSCRIPT_EXPORT_CATEGORIES),
            json!([
                "tool-calls",
                "tool-results",
                "reasoning",
                "permissions",
                "diagnostics",
                "handoffs"
            ])
        );
        assert_eq!(
            TRANSCRIPT_EXPORT_CATEGORY_ALIASES,
            &[("tools", &[ToolCalls, ToolResults][..])]
        );
        assert_eq!(
            canonical_transcript_export_categories([Handoffs, ToolResults, ToolCalls, ToolResults]),
            [ToolCalls, ToolResults, Handoffs]
        );
    }
}
