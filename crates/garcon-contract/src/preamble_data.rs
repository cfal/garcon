use serde::{Deserialize, Serialize};

use crate::{chat_id::ChatId, js_safe_u64::JsSafeU64, preambles::PreambleUuid};

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "type",
    content = "text",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum PreambleDataValue {
    Text(String),
    Json(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadPreambleDataRequest {
    pub id: PreambleUuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetPreambleDataRequest {
    pub id: PreambleUuid,
    pub key: String,
    pub value: PreambleDataValue,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub expected: Option<PreambleDataValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletePreambleDataRequest {
    pub id: PreambleUuid,
    pub key: String,
    pub expected: PreambleDataValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClearPreambleDataRequest {
    pub id: PreambleUuid,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub expected_revision: Option<JsSafeU64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleDataEntry {
    pub key: String,
    pub value: PreambleDataValue,
    pub bytes: JsSafeU64,
    pub updated_at: String,
    pub chat_id: Option<ChatId>,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum PreambleDataResponse {
    Ready {
        revision: JsSafeU64,
        total_bytes: JsSafeU64,
        entries: Vec<PreambleDataEntry>,
    },
    Unreadable {
        error: String,
    },
}
