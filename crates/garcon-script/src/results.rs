use garcon_contract::chat_search::ChatSearchResponse;
use garcon_contract::chat_types::ChatMessage;
use garcon_contract::garcon_ticket_result::TicketMutationReceipt;
use garcon_contract::script::{SCRIPT_MAX_DEPTH, ScriptCall, ScriptCallResult};
use garcon_contract::ticket_commands::TicketReadPayload;
use garcon_contract::workflow_workspace::WorkflowTicketReadResult;
use garcon_contract::workspace_reads::{ListChatsPage, ReadChatWindow};

use serde::Serialize;
use serde_json::{Value as Json, json};

type Conversion<T> = Result<T, &'static str>;

pub(crate) fn answer_value(call: &ScriptCall, answer: &ScriptCallResult) -> Conversion<Json> {
    use ScriptCall as Call;
    use ScriptCallResult as Answer;
    match (call, answer) {
        (Call::StartAgent(_), Answer::StartAgent(turn)) if valid_id(&turn.turn_id) => direct(turn),
        (Call::ResumeAgent(request), Answer::ResumeAgent(turn))
            if request.chat_id == turn.chat_id && valid_id(&turn.turn_id) =>
        {
            direct(turn)
        }
        (Call::StopAgent(request), Answer::StopAgent(stopped))
            if request.chat_id == stopped.chat_id && request.remove == stopped.removed =>
        {
            direct(stopped)
        }
        (Call::SendMessage(request), Answer::SendMessage { recipients })
            if recipients
                .iter()
                .map(|receipt| &receipt.chat_id)
                .eq(&request.recipients) =>
        {
            direct(recipients)
        }
        (Call::Schedule(request), Answer::Schedule(result))
            if valid_id(&result.schedule_id)
                && request.interval_minutes == result.interval_minutes
                && request.end_at == result.end_at
                && request.busy == result.busy =>
        {
            direct(result)
        }
        (Call::Children { limit, offset }, Answer::Children(page))
            if valid_page(page, *limit, *offset) =>
        {
            projected(page)
        }
        (Call::ListChats(request), Answer::ListChats(page))
            if valid_page(page, request.limit, request.offset) =>
        {
            projected(page)
        }
        (Call::SearchTranscripts(request), Answer::SearchTranscripts(page)) => {
            page.validate_for(&request.index_request())
                .map_err(|_| "invalid host result")?;
            search_page_data(page)
        }
        (Call::ReadChat(request), Answer::ReadChat(window)) if window.matches_request(request) => {
            read_window_data(window)
        }
        (Call::TicketWrite { .. }, Answer::TicketWrite(receipt)) => projected(receipt),
        (
            Call::TicketRead {
                payload: TicketReadPayload::List { .. },
                ..
            },
            Answer::TicketList(page),
        ) => projected(page),
        (
            Call::TicketRead {
                payload: TicketReadPayload::Read { query },
                ..
            },
            Answer::TicketRead(detail),
        ) if detail.ticket.id == query.ticket_id => projected(detail),
        (
            Call::TicketRead {
                payload: TicketReadPayload::History { .. },
                ..
            },
            Answer::TicketHistory(page),
        ) => projected(page),
        _ => Err("host result does not match its call"),
    }
}

pub fn search_page_data(page: &ChatSearchResponse) -> Conversion<Json> {
    let mut page = serde_json::to_value(page).map_err(|_| "invalid host result")?;
    if let Some(fields) = page.as_object_mut() {
        fields.remove("mode");
        fields.remove("snippetLimit");
    }
    Ok(project(page))
}

pub fn ticket_result_data(result: &WorkflowTicketReadResult) -> serde_json::Result<Json> {
    match result {
        WorkflowTicketReadResult::List(page) => projected_data(page),
        WorkflowTicketReadResult::Read(detail) => projected_data(detail),
        WorkflowTicketReadResult::History(page) => projected_data(page),
    }
}

pub fn ticket_mutation_data(receipt: &TicketMutationReceipt) -> serde_json::Result<Json> {
    projected_data(receipt)
}

fn projected_data(value: &impl Serialize) -> serde_json::Result<Json> {
    serde_json::to_value(value).map(project)
}

pub fn read_window_data<Id: Serialize>(window: &ReadChatWindow<Id>) -> Conversion<Json> {
    let rows = window
        .messages
        .iter()
        .map(|row| {
            let mut message =
                serde_json::to_value(&row.message).map_err(|_| "invalid host result")?;
            if let Some(fields) = message.as_object_mut() {
                match &row.message {
                    ChatMessage::CommandOutput(output) if output.context.is_none() => {
                        fields.remove("context");
                    }
                    ChatMessage::CommandResult(command) => {
                        if let Some(result) = fields.get_mut("result").and_then(Json::as_object_mut)
                        {
                            if command.result.exit_code.is_none() {
                                result.remove("exitCode");
                            }
                            if command.result.signal.is_none() {
                                result.remove("signal");
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !plain_data(&message, 3) {
                garcon_js::json::drop_value(message);
                return Err("transcript result cannot be represented as script data");
            }
            let ordinal = serde_json::to_value(row.ordinal).map_err(|_| "invalid host result")?;
            Ok(Json::Object(
                [("ordinal".into(), ordinal), ("message".into(), message)]
                    .into_iter()
                    .collect(),
            ))
        })
        .collect::<Conversion<Vec<_>>>()?;
    Ok(json!({
        "chat_id": window.chat_id,
        "transcript_view_id": window.transcript_view_id,
        "messages": rows,
        "truncated": window.truncated,
    }))
}

pub fn message_receipt_data<Id: Serialize>(
    receipts: &[garcon_contract::script_result::ScriptMessageEffect<Id>],
) -> serde_json::Result<Json> {
    serde_json::to_value(receipts).map(project)
}

pub(crate) fn plain_data(value: &Json, depth: usize) -> bool {
    match value {
        Json::Array(items) => {
            depth < SCRIPT_MAX_DEPTH && items.iter().all(|v| plain_data(v, depth + 1))
        }
        Json::Object(fields) => {
            depth < SCRIPT_MAX_DEPTH && fields.values().all(|v| plain_data(v, depth + 1))
        }
        Json::Null => false,
        Json::Number(number) => !number.is_u64() || number.as_i64().is_some(),
        Json::Bool(_) | Json::String(_) => true,
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn valid_page(list: &ListChatsPage, limit: u32, offset: u64) -> bool {
    let page = &list.page;
    let count = list.items.len() as u64;
    let end = offset.saturating_add(count);
    let has_more = end < page.total;
    page.limit == limit
        && page.offset == offset
        && count <= u64::from(limit)
        && count <= page.total.saturating_sub(offset)
        && (!has_more || count > 0)
        && page.has_more == has_more
        && page.next_offset == has_more.then_some(end)
}

fn direct(value: &impl Serialize) -> Conversion<Json> {
    serde_json::to_value(value).map_err(|_| "invalid host result")
}
fn projected(value: &impl Serialize) -> Conversion<Json> {
    projected_data(value).map_err(|_| "invalid host result")
}
fn project(value: Json) -> Json {
    match value {
        Json::Object(map) => Json::Object(
            map.into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (snake_case(&key), project(value)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.into_iter().map(project).collect()),
        other => other,
    }
}

fn snake_case(key: &str) -> String {
    let mut converted = String::with_capacity(key.len());
    for ch in key.chars() {
        if ch.is_ascii_uppercase() {
            converted.push('_');
            converted.push(ch.to_ascii_lowercase());
        } else {
            converted.push(ch);
        }
    }
    converted
}

#[test]
fn workflow_ticket_projection_returns_only_the_untagged_page() -> serde_json::Result<()> {
    use garcon_contract::tickets::{TicketCollectionVersion, TicketPage};

    let result = WorkflowTicketReadResult::List(TicketPage {
        version: TicketCollectionVersion {
            store_id: "synthetic".into(),
            collection_revision: 3,
        },
        items: Vec::new(),
        next_before_number: None,
    });
    assert_eq!(
        ticket_result_data(&result)?,
        json!({"store_id": "synthetic", "collection_revision": 3, "items": []})
    );
    Ok(())
}
