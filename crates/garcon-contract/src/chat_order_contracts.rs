use garcon_js::trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_order_sort::{ChatOrderSortKey, is_chat_order_sort_key};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PersistedChatOrderGroup {
    Pinned,
    Normal,
    Archived,
}

impl PersistedChatOrderGroup {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Normal => "normal",
            Self::Archived => "archived",
        }
    }
}

pub(crate) const PERSISTED_CHAT_ORDER_GROUPS: &[PersistedChatOrderGroup] = &[
    PersistedChatOrderGroup::Pinned,
    PersistedChatOrderGroup::Normal,
    PersistedChatOrderGroup::Archived,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatOrderBoundary {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRelativePosition {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChatOrderPlacement {
    Relative(RelativeChatOrderPlacement),
    Boundary(BoundaryChatOrderPlacement),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RelativeKind {
    Relative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelativeChatOrderPlacement {
    kind: RelativeKind,
    pub reference_chat_id: String,
    pub position: ChatRelativePosition,
}

impl RelativeChatOrderPlacement {
    pub fn new(reference_chat_id: String, position: ChatRelativePosition) -> Self {
        Self {
            kind: RelativeKind::Relative,
            reference_chat_id,
            position,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BoundaryKind {
    Boundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundaryChatOrderPlacement {
    kind: BoundaryKind,
    pub boundary: ChatOrderBoundary,
}

impl BoundaryChatOrderPlacement {
    pub fn new(boundary: ChatOrderBoundary) -> Self {
        Self {
            kind: BoundaryKind::Boundary,
            boundary,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderChatRequest {
    pub chat_id: String,
    pub placement: ChatOrderPlacement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderChatResponse {
    pub success: bool,
    pub chat_id: String,
    pub order_group: PersistedChatOrderGroup,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReorderChatErrorCode {
    ValidationFailed,
    SessionNotFound,
    OrderCrossGroup,
    InternalError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderChatErrorResponse {
    success: bool,
    pub error: String,
    pub error_code: ReorderChatErrorCode,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl ReorderChatErrorResponse {
    pub fn new(
        error: String,
        error_code: ReorderChatErrorCode,
        retryable: bool,
        details: Option<String>,
    ) -> Self {
        Self {
            success: false,
            error,
            error_code,
            retryable,
            details,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SortChatOrderRequest {
    pub sort_key: ChatOrderSortKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SortChatOrderResponse {
    pub success: bool,
    pub sort_key: ChatOrderSortKey,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetChatPinnedRequest {
    pub chat_id: String,
    pub is_pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetChatArchivedRequest {
    pub chat_id: String,
    pub is_archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatOrderStateResponse {
    pub success: bool,
    #[serde(deserialize_with = "deserialize_order_chat_id")]
    pub chat_id: String,
    pub order_group: PersistedChatOrderGroup,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub changed: bool,
}

impl SetChatOrderStateResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success
            && self.is_pinned == (self.order_group == PersistedChatOrderGroup::Pinned)
            && self.is_archived == (self.order_group == PersistedChatOrderGroup::Archived)
    }
}

fn has_only_keys(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|raw| raw.keys().all(|key| keys.contains(&key.as_str())))
}

fn nonempty_string(value: &Value) -> Option<String> {
    let string = trim(value.as_str()?);
    (!string.is_empty()).then(|| string.to_owned())
}

fn deserialize_order_chat_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    crate::trimmed_string::NonEmptyTrimmedString::deserialize(deserializer)
        .map(crate::trimmed_string::NonEmptyTrimmedString::into_string)
}

pub fn parse_reorder_chat_request(value: &Value) -> Option<ReorderChatRequest> {
    if !has_only_keys(value, &["chatId", "placement"]) {
        return None;
    }
    let chat_id = nonempty_string(&value["chatId"])?;
    let placement = &value["placement"];
    let placement = match placement["kind"].as_str()? {
        "boundary" => {
            if !has_only_keys(placement, &["kind", "boundary"]) {
                return None;
            }
            let boundary = match placement["boundary"].as_str()? {
                "top" => ChatOrderBoundary::Top,
                "bottom" => ChatOrderBoundary::Bottom,
                _ => return None,
            };
            ChatOrderPlacement::Boundary(BoundaryChatOrderPlacement::new(boundary))
        }
        "relative" => {
            if !has_only_keys(placement, &["kind", "referenceChatId", "position"]) {
                return None;
            }
            let reference_chat_id = nonempty_string(&placement["referenceChatId"])?;
            if reference_chat_id == chat_id {
                return None;
            }
            let position = match placement["position"].as_str()? {
                "before" => ChatRelativePosition::Before,
                "after" => ChatRelativePosition::After,
                _ => return None,
            };
            ChatOrderPlacement::Relative(RelativeChatOrderPlacement::new(
                reference_chat_id,
                position,
            ))
        }
        _ => return None,
    };
    Some(ReorderChatRequest { chat_id, placement })
}

pub fn parse_sort_chat_order_request(value: &Value) -> Option<SortChatOrderRequest> {
    if !has_only_keys(value, &["sortKey"]) {
        return None;
    }
    let sort_key = is_chat_order_sort_key(&value["sortKey"])?;
    Some(SortChatOrderRequest { sort_key })
}

pub fn parse_set_chat_pinned_request(value: &Value) -> Option<SetChatPinnedRequest> {
    if !has_only_keys(value, &["chatId", "isPinned"]) {
        return None;
    }
    let chat_id = nonempty_string(&value["chatId"])?;
    let is_pinned = value["isPinned"].as_bool()?;
    Some(SetChatPinnedRequest { chat_id, is_pinned })
}

pub fn parse_set_chat_archived_request(value: &Value) -> Option<SetChatArchivedRequest> {
    if !has_only_keys(value, &["chatId", "isArchived"]) {
        return None;
    }
    let chat_id = nonempty_string(&value["chatId"])?;
    let is_archived = value["isArchived"].as_bool()?;
    Some(SetChatArchivedRequest {
        chat_id,
        is_archived,
    })
}
