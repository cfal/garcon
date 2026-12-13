use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{
    garcon_ticket_result::{TicketMutationReceipt, TicketResultData},
    ticket_commands::{TicketMutationPayload, TicketReadPayload, parse_ticket_mutation_payload},
    tickets::{
        TicketActivity, TicketCollectionVersion, TicketDetail, TicketPage, TicketSequencePage,
    },
};

pub const WORKFLOW_TICKET_LIST_ACTION_ID: &str = "workspace:tickets.list";
pub const WORKFLOW_TICKET_READ_ACTION_ID: &str = "workspace:tickets.read";
pub const WORKFLOW_TICKET_HISTORY_ACTION_ID: &str = "workspace:tickets.history";
pub const WORKFLOW_TICKET_WRITE_ACTION_ID: &str = "workspace:tickets.write";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum WorkflowTicketReadResult {
    List(TicketPage),
    Read(Box<TicketDetail>),
    History(TicketSequencePage<TicketActivity>),
}

impl WorkflowTicketReadResult {
    pub fn from_result(result: TicketResultData) -> Option<Self> {
        match result {
            TicketResultData::List(page) => Some(Self::List(page)),
            TicketResultData::Read(detail) => Some(Self::Read(detail)),
            TicketResultData::History(page) => Some(Self::History(page)),
            TicketResultData::Mutation(_) => None,
        }
    }

    pub fn version(&self) -> &TicketCollectionVersion {
        match self {
            Self::List(page) => &page.version,
            Self::Read(detail) => &detail.version,
            Self::History(page) => &page.version,
        }
    }

    pub fn accepts(&self, payload: &TicketReadPayload) -> bool {
        let actual = self.version().collection_revision;
        if !crate::garcon_command_results::is_command_uuid(&self.version().store_id) {
            return false;
        }
        match (payload, self) {
            (TicketReadPayload::List { query }, Self::List(page)) => {
                query
                    .expected_collection_revision
                    .is_none_or(|revision| revision == actual)
                    && query
                        .limit
                        .is_none_or(|limit| page.items.len() as u64 <= limit)
                    && page.items.iter().all(|ticket| {
                        query
                            .before_number
                            .is_none_or(|number| ticket.number < number)
                    })
            }
            (TicketReadPayload::Read { query }, Self::Read(detail)) => {
                query.ticket_id == detail.ticket.id
                    && query
                        .expected_collection_revision
                        .is_none_or(|revision| revision == actual)
                    && query
                        .comment_limit
                        .is_none_or(|limit| detail.comments.items.len() as u64 <= limit)
            }
            (TicketReadPayload::History { query }, Self::History(page)) => {
                query
                    .limit
                    .is_none_or(|limit| page.items.len() as u64 <= limit)
                    && page.items.iter().all(|entry| {
                        entry.base.ticket_id == query.ticket_id
                            && query
                                .before_sequence
                                .is_none_or(|before| entry.base.sequence < before)
                    })
            }
            _ => false,
        }
    }
}

pub(super) fn read_action_id(payload: &TicketReadPayload) -> &'static str {
    match payload {
        TicketReadPayload::List { .. } => WORKFLOW_TICKET_LIST_ACTION_ID,
        TicketReadPayload::Read { .. } => WORKFLOW_TICKET_READ_ACTION_ID,
        TicketReadPayload::History { .. } => WORKFLOW_TICKET_HISTORY_ACTION_ID,
    }
}

pub(super) fn valid_read(payload: &TicketReadPayload) -> bool {
    payload.reparse().is_ok()
}

pub(super) fn mutation<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<TicketMutationPayload, D::Error> {
    let value = Value::deserialize(deserializer)?;
    parse_ticket_mutation_payload(&value).map_err(serde::de::Error::custom)
}

pub(super) fn valid_mutation(payload: &TicketMutationPayload) -> bool {
    serde_json::to_value(payload).is_ok_and(|value| parse_ticket_mutation_payload(&value).is_ok())
}

pub(super) fn accepts_mutation(
    payload: &TicketMutationPayload,
    receipt: &TicketMutationReceipt,
) -> bool {
    let target = match payload {
        TicketMutationPayload::Create { .. } => None,
        TicketMutationPayload::Update(update) => Some(update.target.ticket_id.as_str()),
        TicketMutationPayload::Claim(target)
        | TicketMutationPayload::Release(target)
        | TicketMutationPayload::Reopen(target)
        | TicketMutationPayload::Close { target, .. }
        | TicketMutationPayload::CommentEdit { target, .. }
        | TicketMutationPayload::CommentDelete { target, .. } => Some(target.ticket_id.as_str()),
        TicketMutationPayload::Comment { ticket_id, .. } => Some(ticket_id.as_str()),
        TicketMutationPayload::Link(link) | TicketMutationPayload::Unlink(link) => {
            Some(link.target.ticket_id.as_str())
        }
    };
    target.is_none_or(|target| receipt.ticket_id == target)
        && crate::garcon_command_results::is_command_uuid(&receipt.store_id)
        && !receipt.ticket_id.is_empty()
        && receipt.revision > 0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{script::ScriptCall, ticket_validation::TicketValidationError};

    use super::*;

    #[test]
    fn ticket_reads_keep_parse_success_distinct_from_canonical_script_input() {
        for (action, query) in [
            ("list", json!({})),
            ("read", json!({ "ticketId": "G-1" })),
            ("history", json!({ "ticketId": "G-1" })),
        ] {
            let payload: TicketReadPayload =
                serde_json::from_value(json!({ "action": action, "query": query })).unwrap();
            assert!(valid_read(&payload));
            let normalized = payload.reparse().unwrap();
            assert_ne!(payload, normalized);
            let call = |payload| ScriptCall::TicketRead {
                reference: None,
                payload,
            };
            assert!(!call(payload).is_valid());
            let call = call(normalized);
            assert!(call.is_valid());
            assert_eq!(call.function().lua_name(), action);
            assert_eq!(
                call.function().qualified_lua_name(),
                format!("tickets.{action}")
            );
        }
        let invalid: TicketReadPayload = serde_json::from_value(json!({
            "action": "list", "query": { "beforeNumber": 1 },
        }))
        .unwrap();
        assert!(!valid_read(&invalid));
        assert!(invalid.reparse().unwrap_err().is::<TicketValidationError>());
    }
}
