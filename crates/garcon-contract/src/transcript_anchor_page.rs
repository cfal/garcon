use serde::{Deserialize, Serialize};

use crate::chat_types::ChatMessage;
use crate::chat_view::TranscriptReadPurpose;
use crate::command_request_validation::{NonBlankString, present};
use crate::js_safe_u64::JsSafeU64;

pub(crate) const TRANSCRIPT_ANCHOR_MAX_BUDGET: u64 = 200;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptAnchorDirection {
    Backward,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptAnchorPageStatus {
    Partial,
    Complete,
    Exhausted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "TranscriptAnchorRequestBody")]
pub struct TranscriptAnchorRequest {
    pub chat_id: String,
    pub direction: TranscriptAnchorDirection,
    pub anchors_remaining: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_ordinal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watermark_ordinal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<TranscriptReadPurpose>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptAnchorRequestBody {
    chat_id: NonBlankString,
    direction: TranscriptAnchorDirection,
    anchors_remaining: JsSafeU64,
    #[serde(default, deserialize_with = "present")]
    transcript_view_id: Option<NonBlankString>,
    #[serde(default, deserialize_with = "present")]
    cursor_ordinal: Option<JsSafeU64>,
    #[serde(default, deserialize_with = "present")]
    watermark_ordinal: Option<JsSafeU64>,
    #[serde(default, deserialize_with = "present")]
    purpose: Option<TranscriptReadPurpose>,
}

impl TryFrom<TranscriptAnchorRequestBody> for TranscriptAnchorRequest {
    type Error = TranscriptAnchorRequestError;

    fn try_from(body: TranscriptAnchorRequestBody) -> Result<Self, Self::Error> {
        let request = Self {
            chat_id: body.chat_id.into_string(),
            direction: body.direction,
            anchors_remaining: body.anchors_remaining.get(),
            transcript_view_id: body.transcript_view_id.map(NonBlankString::into_string),
            cursor_ordinal: body.cursor_ordinal.map(JsSafeU64::get),
            watermark_ordinal: body.watermark_ordinal.map(JsSafeU64::get),
            purpose: body.purpose,
        };
        match request.refusal() {
            Some(reason) => Err(TranscriptAnchorRequestError(reason)),
            None => Ok(request),
        }
    }
}

impl TranscriptAnchorRequest {
    fn refusal(&self) -> Option<&'static str> {
        let backward = self.direction == TranscriptAnchorDirection::Backward;
        if self.anchors_remaining > TRANSCRIPT_ANCHOR_MAX_BUDGET {
            return Some("anchor budget exceeds maximum");
        }
        if self.cursor_ordinal.is_some() && self.transcript_view_id.is_none() {
            return Some("cursor requires a view");
        }
        if backward && self.cursor_ordinal == Some(0) {
            return Some("backward cursor must be positive");
        }
        match (self.watermark_ordinal, self.cursor_ordinal) {
            (Some(_), None) => return Some("watermark requires a view and cursor"),
            (Some(MAX_SAFE_INTEGER), Some(_)) => return Some("watermark exceeds maximum"),
            (Some(watermark), Some(cursor)) if cursor > watermark + u64::from(backward) => {
                return Some("cursor exceeds watermark");
            }
            (None, _) if self.anchors_remaining == 0 => {
                return Some("zero budget requires a continuation");
            }
            _ => {}
        }
        let initial_backward =
            backward && self.cursor_ordinal.is_none() && self.watermark_ordinal.is_none();
        (self.purpose.is_some() && !initial_backward)
            .then_some("activation requires initial backward history")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Invalid combined history request: {0}")]
pub struct TranscriptAnchorRequestError(&'static str);

pub fn is_transcript_anchor(message: &ChatMessage) -> bool {
    matches!(
        message,
        ChatMessage::User(_) | ChatMessage::Assistant(_) | ChatMessage::AssistantProgress(_)
    )
}
