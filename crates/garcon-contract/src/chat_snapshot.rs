use garcon_js::OptionalNullable;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::api_providers::ApiProtocol;
use crate::async_user_questions::InvalidAsyncQuestionReply;
use crate::chat_activity::ChatActivityStatus;
use crate::chat_execution_control::{
    ChatExecutionControlState, parse_chat_execution_control_state,
};
use crate::chat_export_contracts::is_canonical_timestamp;
use crate::chat_id::ChatId;
use crate::chat_modes::{PermissionMode, ThinkingMode};
use crate::chat_transient_feed::{ChatTransientFeedSnapshot, parse_chat_transient_feed_snapshot};
use crate::chat_types::ChatProcessingPhase;
use crate::chat_view::{
    TranscriptPage, TranscriptPageRelations, is_relationally_valid_bounded_transcript_page,
    is_relationally_valid_newest_transcript_page, parse_transcript_messages,
    valid_history_error_code,
};
use crate::executors::{ExecutorId, is_executor_id_text};
use crate::strict_json;
use crate::tags::deserialize_canonical_tags;

pub const CHAT_SNAPSHOT_DEFAULT_MESSAGE_LIMIT: u64 = 10;
pub const CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT: u64 = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSnapshotChat {
    pub id: ChatId,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    #[serde(default, deserialize_with = "executor_id")]
    pub executor_id: OptionalNullable<ExecutorId>,
    #[serde(deserialize_with = "nonempty")]
    pub title: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub activity_status: Option<ChatActivityStatus>,
    #[serde(deserialize_with = "nonempty")]
    pub agent_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub agent_ownership_epoch: String,
    #[serde(deserialize_with = "nonempty")]
    pub carry_over_revision: String,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub model: Option<String>,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub api_provider_id: Option<String>,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub model_endpoint_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub model_protocol: Option<ApiProtocol>,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    #[serde(deserialize_with = "nonempty")]
    pub project_path: String,
    #[serde(deserialize_with = "deserialize_canonical_tags")]
    pub tags: Vec<String>,
    pub can_reload_from_native_history: bool,
    pub activity: ChatSnapshotActivity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSnapshotActivity {
    #[serde(deserialize_with = "nullable_timestamp")]
    pub created_at: Option<String>,
    #[serde(deserialize_with = "nullable_timestamp")]
    pub last_activity_at: Option<String>,
}

pub(crate) type AvailableChatSnapshotTranscript = TranscriptPage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnavailableChatSnapshotTranscript {
    pub error_code: String,
    pub retryable: bool,
    #[serde(deserialize_with = "nonempty")]
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "availability", rename_all = "kebab-case")]
pub enum ChatSnapshotTranscript {
    Available(AvailableChatSnapshotTranscript),
    Unavailable(UnavailableChatSnapshotTranscript),
    NotRequested,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSnapshotResponse {
    pub observed_at: String,
    pub message_limit: u64,
    pub chat: ChatSnapshotChat,
    pub processing_phase: Option<ChatProcessingPhase>,
    pub control: ChatExecutionControlState,
    pub transient_feed: ChatTransientFeedSnapshot,
    pub transcript: ChatSnapshotTranscript,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatSnapshotContractError {
    #[error("{0}")]
    Field(String),
    #[error(transparent)]
    Message(#[from] InvalidAsyncQuestionReply),
}

impl ChatSnapshotContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Field(message.into())
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Field(_) => "ChatSnapshotContractError",
            Self::Message(_) => "TypeError",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotHeader {
    #[serde(deserialize_with = "timestamp")]
    observed_at: String,
    message_limit: u64,
    chat: ChatSnapshotChat,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    processing_phase: Option<ChatProcessingPhase>,
}

impl ChatSnapshotResponse {
    pub fn decode(value: &Value) -> Result<Self, ChatSnapshotContractError> {
        let SnapshotHeader {
            observed_at,
            message_limit,
            chat,
            processing_phase,
        } = strict_json::decode(value).map_err(|error| match error.path() {
            Some("chat.tags") => fail("chat.tags must be normalized, unique, and sorted"),
            Some(field) => invalid(field),
            None => invalid("chat snapshot"),
        })?;
        if message_limit > CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT {
            return Err(fail("messageLimit exceeds its maximum"));
        }
        let control = parse_chat_execution_control_state(&value["control"])
            .ok_or_else(|| fail("control is invalid"))?;
        let transient_feed = parse_chat_transient_feed_snapshot(&value["transientFeed"])?
            .ok_or_else(|| fail("transientFeed is invalid"))?;
        if transient_feed.chat_id != chat.id.as_str() {
            return Err(fail("transientFeed belongs to another chat"));
        }
        let transcript = parse_transcript(&value["transcript"], message_limit)?;
        if let ChatSnapshotTranscript::Available(page) = &transcript
            && page.transcript_view_id != transient_feed.transcript_view_id
        {
            return Err(fail("transientFeed and transcript views differ"));
        }
        Ok(Self {
            observed_at,
            message_limit,
            chat,
            processing_phase,
            control,
            transient_feed,
            transcript,
        })
    }
}

fn executor_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<OptionalNullable<ExecutorId>, D::Error> {
    let id = OptionalNullable::<ExecutorId>::deserialize(deserializer)?;
    if id.as_deref().is_some_and(|id| !is_executor_id_text(id)) {
        return Err(D::Error::custom("invalid executor id"));
    }
    Ok(id)
}

fn nonempty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.is_empty() {
        return Err(D::Error::custom("expected nonempty string"));
    }
    Ok(text)
}

fn nullable_nonempty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?;
    if text.as_ref().is_some_and(String::is_empty) {
        return Err(D::Error::custom("expected nonempty string or null"));
    }
    Ok(text)
}

fn timestamp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    check_timestamp(String::deserialize(deserializer)?)
}

fn nullable_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(check_timestamp)
        .transpose()
}

fn check_timestamp<E: serde::de::Error>(text: String) -> Result<String, E> {
    if !is_canonical_timestamp(&text) {
        return Err(E::custom("invalid timestamp"));
    }
    Ok(text)
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Availability {
    NotRequested,
    Available,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageMetadata {
    #[serde(deserialize_with = "nonempty")]
    transcript_view_id: String,
    last_ordinal: u64,
    page_oldest_ordinal: u64,
    page_newest_ordinal: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    next_before_ordinal: Option<u64>,
    has_more: bool,
}

fn transcript_field(error: strict_json::StrictJsonError) -> ChatSnapshotContractError {
    match error.path() {
        Some(field) => invalid(&format!("transcript.{field}")),
        None => invalid("transcript"),
    }
}

fn parse_transcript(
    value: &Value,
    message_limit: u64,
) -> Result<ChatSnapshotTranscript, ChatSnapshotContractError> {
    let availability = strict_json::decode(&value["availability"])
        .map_err(|_| invalid("transcript.availability"))?;
    match (message_limit, availability) {
        (0, Availability::NotRequested) => return Ok(ChatSnapshotTranscript::NotRequested),
        (0, _) => {
            return Err(fail(
                "transcript must be not-requested when messageLimit is zero",
            ));
        }
        (_, Availability::NotRequested) => {
            return Err(fail(
                "transcript cannot be not-requested when messages were requested",
            ));
        }
        (_, Availability::Unavailable) => {
            let section: UnavailableChatSnapshotTranscript =
                strict_json::decode(value).map_err(transcript_field)?;
            if !valid_history_error_code(&section.error_code) {
                return Err(invalid("transcript.errorCode"));
            }
            return Ok(ChatSnapshotTranscript::Unavailable(section));
        }
        (_, Availability::Available) => {}
    }
    let messages = parse_transcript_messages(&value["messages"])?
        .filter(|messages| messages.len() as u64 <= message_limit)
        .ok_or_else(|| invalid("transcript.messages"))?;
    let PageMetadata {
        transcript_view_id,
        last_ordinal,
        page_oldest_ordinal,
        page_newest_ordinal,
        next_before_ordinal,
        has_more,
    } = strict_json::decode(value).map_err(transcript_field)?;
    if next_before_ordinal.is_some_and(|cursor| cursor <= 1) {
        return Err(fail(
            "transcript.nextBeforeOrdinal must be greater than one",
        ));
    }
    let relations = TranscriptPageRelations {
        messages: &messages,
        last_ordinal: last_ordinal as f64,
        page_oldest_ordinal: page_oldest_ordinal as f64,
        page_newest_ordinal: page_newest_ordinal as f64,
        next_before_ordinal: next_before_ordinal.map(|cursor| cursor as f64),
        has_more,
    };
    if !is_relationally_valid_newest_transcript_page(relations)
        || !is_relationally_valid_bounded_transcript_page(relations, message_limit as f64)
    {
        return Err(fail("transcript ordinal metadata is inconsistent"));
    }
    Ok(ChatSnapshotTranscript::Available(TranscriptPage {
        transcript_view_id,
        messages,
        last_ordinal,
        page_oldest_ordinal,
        page_newest_ordinal,
        next_before_ordinal,
        has_more,
    }))
}

fn invalid(field: &str) -> ChatSnapshotContractError {
    fail(format!("{field} is invalid"))
}

fn fail(message: impl Into<String>) -> ChatSnapshotContractError {
    ChatSnapshotContractError::new(message)
}
