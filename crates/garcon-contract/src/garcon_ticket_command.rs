//! Garcon ticket commands, shared with `contract/garcon-ticket-command.ts`.

use garcon_js::json::{
    from_str, parse_replacing_unpaired_surrogate_values, parse_with_unpaired_surrogate_sources,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::garcon_command_envelope::{is_space, parse_garcon_command_envelope, positive_decimal};
use crate::ticket_commands::{
    MarkupTicketMutationPayload, TICKET_ACTIONS, TicketAction, TicketReadPayload,
    parse_markup_ticket_mutation_payload,
};
use crate::ticket_query::{
    parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query,
};
use crate::ticket_validation::{ticket_id, ticket_integer, ticket_record, ticket_ref};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum TicketCommandType {
    Ticket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GarconTicketMutationCommand {
    #[serde(rename = "type")]
    command_type: TicketCommandType,
    #[serde(rename = "ref")]
    pub reference: String,
    pub payload: MarkupTicketMutationPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GarconTicketReadCommand {
    #[serde(rename = "type")]
    command_type: TicketCommandType,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub payload: TicketReadPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum GarconTicketCommand {
    Mutation(GarconTicketMutationCommand),
    Read(GarconTicketReadCommand),
}

pub fn is_ticket_read_action(action: &Value) -> bool {
    matches!(action.as_str(), Some("list" | "read" | "history"))
}

pub fn is_ticket_read_command(command: &Value) -> bool {
    is_ticket_read_action(&command["payload"]["action"])
}

fn attributes(action: TicketAction) -> &'static [&'static str] {
    use TicketAction::*;
    match action {
        Create | List => &["ref"],
        Read | History | Comment => &["ref", "ticket-id"],
        CommentEdit | CommentDelete => &["ref", "ticket-id", "comment-id", "expected-revision"],
        _ => &["ref", "ticket-id", "expected-revision"],
    }
}

pub fn parse_garcon_ticket_command(content: &str) -> Option<GarconTicketCommand> {
    let suffix = content.strip_prefix("<garcon-ticket-")?;
    let action = TICKET_ACTIONS.iter().find_map(|name| {
        let next = suffix.strip_prefix(*name)?.chars().next()?;
        if is_space(next) || matches!(next, '/' | '>') {
            TicketAction::from_wire(name)
        } else {
            None
        }
    })?;
    let name = format!("garcon-ticket-{}", action.as_str());
    let envelope = parse_garcon_command_envelope(content, &name, attributes(action))?;
    let attr = |name| envelope.attributes.get(name).map(String::as_str);
    let reference = if let Some(reference) = attr("ref") {
        Some(ticket_ref(&json!(reference)).ok()?.to_owned())
    } else {
        None
    };
    use TicketAction::*;
    let target = if matches!(action, Create | List) {
        None
    } else {
        Some(ticket_id(&json!(attr("ticket-id"))).ok()?.to_owned())
    };
    let read = matches!(action, List | Read | History);
    let body = &envelope.body;
    let body_json = || {
        if body.is_empty() {
            Some(json!({}))
        } else if action == List {
            let (value, sources) = parse_with_unpaired_surrogate_sources(
                body,
                [
                    &["project"],
                    &["label"],
                    &["query"],
                    &["assignee", "ownerKey"],
                ],
            )
            .ok()?;
            sources.iter().all(Option::is_none).then_some(value)
        } else if read {
            from_str::<Value>(body).ok()
        } else {
            // Mutation text validators must see the ill-formed input as invalid.
            parse_replacing_unpaired_surrogate_values(body, false).ok()
        }
    };
    if read {
        let payload = match action {
            List => TicketReadPayload::List {
                query: parse_ticket_list_query(&body_json()?).ok()?,
            },
            Read => {
                let mut value = body_json()?;
                ticket_record(
                    &value,
                    &[
                        "includeDescription",
                        "commentLimit",
                        "beforeCommentSequence",
                        "expectedCollectionRevision",
                    ],
                )
                .ok()?;
                value["ticketId"] = json!(target);
                TicketReadPayload::Read {
                    query: parse_ticket_read_query(&value).ok()?,
                }
            }
            History => {
                let mut value = body_json()?;
                ticket_record(&value, &["limit", "beforeSequence"]).ok()?;
                value["ticketId"] = json!(target);
                TicketReadPayload::History {
                    query: parse_ticket_history_query(&value).ok()?,
                }
            }
            // INFALLIBLE: the enclosing branch only admits list, read, and history.
            _ => unreachable!("not a read action"),
        };
        return Some(GarconTicketCommand::Read(GarconTicketReadCommand {
            command_type: TicketCommandType::Ticket,
            reference,
            payload,
        }));
    }
    let reference = reference?;
    let self_closing_only = matches!(action, Claim | Release | Reopen | CommentDelete);
    if self_closing_only && !envelope.self_closing
        || !self_closing_only && action != Close && (envelope.self_closing || body.is_empty())
    {
        return None;
    }
    let raw = match action {
        Create => json!({"action":action,"input":body_json()?}),
        Comment => json!({"action":action,"ticketId":target,"body":body}),
        _ => {
            let revision = positive_decimal(attr("expected-revision")?)?;
            let revision = ticket_integer(&json!(revision), "expectedRevision", None, None).ok()?;
            let mut raw = json!({"action":action,"ticketId":target,"expectedRevision":revision});
            match action {
                Update => raw["patch"] = body_json()?,
                Link | Unlink | Close => {
                    let data = body_json()?;
                    let keys: &[&str] = if action == Close {
                        &["resolution", "comment"]
                    } else {
                        &["targetId", "targetRevision", "kind"]
                    };
                    let data = ticket_record(&data, keys).ok()?;
                    raw.as_object_mut()?.extend(data.clone());
                }
                CommentEdit | CommentDelete => {
                    raw["commentId"] = json!(attr("comment-id"));
                    if action == CommentEdit {
                        raw["body"] = json!(body);
                    }
                }
                _ => {}
            }
            raw
        }
    };
    let payload = parse_markup_ticket_mutation_payload(&raw).ok()?;
    Some(GarconTicketCommand::Mutation(GarconTicketMutationCommand {
        command_type: TicketCommandType::Ticket,
        reference,
        payload,
    }))
}
#[cfg(test)]
mod tests {
    use crate::{
        chat_types::parse_chat_message,
        garcon_commands::{GarconCommandTransform, extract_garcon_commands},
    };
    use serde_json::json;

    fn transform(kind: &str, content: &str) -> Option<GarconCommandTransform> {
        let message = parse_chat_message(
            &json!({"type": kind, "timestamp": "2026-01-01T00:00:00.000Z", "content": content}),
        )
        .unwrap()
        .unwrap();
        extract_garcon_commands(&message)
    }

    #[test]
    fn extracts_edge_commands_once_leaving_fenced_nested_and_user_text_inert() {
        let create = r#"<garcon-ticket-create ref="create">{"title":"Synthetic ticket"}</garcon-ticket-create>"#;
        let read = r#"<garcon-ticket-read ticket-id="G-1" />"#;
        let result =
            transform("assistant-message", &format!("{create}\nSummary.\n{read}")).unwrap();
        let commands = json!(result.commands);
        assert_eq!(commands[0]["payload"]["action"], "create");
        assert_eq!(commands[1]["payload"]["action"], "read");
        assert_eq!(result.commands.len(), 2);
        assert_eq!(result.message.unwrap().content, "Summary.");
        for input in [
            format!("```xml\n{create}\n```"),
            format!("Example {read} in text."),
            format!(
                r#"<garcon-ticket-comment ref="nested" ticket-id="G-1">{create}</garcon-ticket-comment>"#
            ),
        ] {
            assert!(
                transform("assistant-message", &input)
                    .is_none_or(|result| result.commands.is_empty())
            );
        }
        assert!(transform("user-message", create).is_none());
        let malformed = transform(
            "assistant-message",
            "<garcon-ticket-create>{}</garcon-ticket-create>",
        )
        .unwrap();
        assert!(malformed.commands.is_empty());
        assert_eq!(
            json!(malformed.issues),
            json!([{"command": "ticket-create", "reason": "malformed", "edge": "leading"}])
        );
        assert!(transform("assistant-message", "<garcon-ticket-read-result />").is_none());
    }
}
