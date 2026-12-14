use serde::{Deserialize, Serialize};

use crate::{
    chat_order_sort::ChatOrderSortKey, command_request_validation::present,
    trimmed_string::NonEmptyTrimmedString,
};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ReorderBody")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatPinnedRequest {
    #[serde(deserialize_with = "deserialize_order_chat_id")]
    pub chat_id: String,
    pub is_pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatArchivedRequest {
    #[serde(deserialize_with = "deserialize_order_chat_id")]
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

fn deserialize_order_chat_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    NonEmptyTrimmedString::deserialize(deserializer).map(NonEmptyTrimmedString::into_string)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReorderBody {
    chat_id: NonEmptyTrimmedString,
    placement: PlacementBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum PlacementKind {
    Boundary,
    Relative,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlacementBody {
    kind: PlacementKind,
    #[serde(default, deserialize_with = "present")]
    boundary: Option<ChatOrderBoundary>,
    #[serde(default, deserialize_with = "present")]
    reference_chat_id: Option<NonEmptyTrimmedString>,
    #[serde(default, deserialize_with = "present")]
    position: Option<ChatRelativePosition>,
}

impl TryFrom<ReorderBody> for ReorderChatRequest {
    type Error = &'static str;

    fn try_from(body: ReorderBody) -> Result<Self, Self::Error> {
        let chat_id = body.chat_id.into_string();
        let placement = match body.placement {
            PlacementBody {
                kind: PlacementKind::Boundary,
                boundary: Some(boundary),
                reference_chat_id: None,
                position: None,
            } => ChatOrderPlacement::Boundary(BoundaryChatOrderPlacement::new(boundary)),
            PlacementBody {
                kind: PlacementKind::Relative,
                boundary: None,
                reference_chat_id: Some(reference),
                position: Some(position),
            } if reference.as_str() != chat_id => ChatOrderPlacement::Relative(
                RelativeChatOrderPlacement::new(reference.into_string(), position),
            ),
            _ => return Err("Invalid chat reorder request"),
        };
        Ok(Self { chat_id, placement })
    }
}
