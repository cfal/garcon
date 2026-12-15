use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    chat_command_contracts::PartialChatRelationships, chat_id::ChatId, js_safe_u64::JsSafeU64,
    strict_json,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatLineageKind {
    Fork,
    Handoff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLineage {
    pub source_chat_id: ChatId,
    pub kind: ChatLineageKind,
    pub transcript_view_id: String,
    pub ordinal: u64,
}

pub fn chat_lineages_equal(left: Option<&ChatLineage>, right: Option<&ChatLineage>) -> bool {
    left == right
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LineageFields {
    source_chat_id: ChatId,
    kind: ChatLineageKind,
    transcript_view_id: String,
    ordinal: JsSafeU64,
}

impl LineageFields {
    pub(crate) fn into_lineage(self) -> Option<ChatLineage> {
        if self.transcript_view_id.is_empty() {
            return None;
        }
        Some(ChatLineage {
            source_chat_id: self.source_chat_id,
            kind: self.kind,
            transcript_view_id: self.transcript_view_id,
            ordinal: self.ordinal.get(),
        })
    }
}

pub fn parse_chat_lineage(value: &Value) -> Option<ChatLineage> {
    strict_json::decode::<LineageFields>(value)
        .ok()?
        .into_lineage()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationshipFields {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    parent_chat_id: Option<ChatId>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    lineage: Option<LineageFields>,
}

impl PartialChatRelationships {
    pub fn decode_for_chat(value: &Value, chat_id: &str) -> Option<Self> {
        if value.get("parentChat").is_some() {
            return None;
        }
        let RelationshipFields {
            parent_chat_id,
            lineage,
        } = strict_json::decode(value).ok()?;
        if parent_chat_id.as_deref() == Some(chat_id)
            || lineage
                .as_ref()
                .is_some_and(|item| item.source_chat_id.as_str() == chat_id)
        {
            return None;
        }
        let lineage = match lineage {
            Some(fields) => Some(fields.into_lineage()?),
            None => None,
        };
        Some(Self {
            parent_chat_id: parent_chat_id.into(),
            lineage: lineage.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_identity_kind_and_the_complete_watermark_with_nullable_values() {
        let raw = json!({"sourceChatId":"1783725900000200","kind":"fork","transcriptViewId":"source-view","ordinal":1});
        let lineage = parse_chat_lineage(&raw);
        assert!(chat_lineages_equal(None, None));
        assert!(chat_lineages_equal(
            lineage.as_ref(),
            lineage.clone().as_ref()
        ));
        for (key, change) in [
            ("sourceChatId", json!("1783725900000201")),
            ("kind", json!("handoff")),
            ("transcriptViewId", json!("other-view")),
            ("ordinal", json!(2)),
        ] {
            let mut changed = raw.clone();
            changed[key] = change;
            assert!(!chat_lineages_equal(
                lineage.as_ref(),
                parse_chat_lineage(&changed).as_ref()
            ));
        }
    }

    #[test]
    fn rejects_incomplete_mixed_legacy_and_malformed_references() {
        let raw = json!({"sourceChatId":"1783725900000200","kind":"fork","transcriptViewId":"source-view","ordinal":1});
        assert!(parse_chat_lineage(&raw).is_some());
        for (key, invalid) in [
            ("sourceChatId", json!("invalid")),
            ("kind", json!("merge")),
            ("transcriptViewId", json!("")),
            ("ordinal", json!(-1)),
            ("ordinal", json!(1.5)),
            ("ordinal", json!(9_007_199_254_740_992u64)),
            ("extra", json!(true)),
        ] {
            let mut changed = raw.clone();
            changed[key] = invalid;
            assert_eq!(parse_chat_lineage(&changed), None);
        }
    }
}
