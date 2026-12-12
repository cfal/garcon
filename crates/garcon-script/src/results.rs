use garcon_contract::chat_search::{ChatSearchResponse, parse_chat_search_response};
use garcon_contract::chat_types::ChatMessage;
use garcon_contract::garcon_ticket_result::{TicketMutationReceipt, TicketResultData};
use garcon_contract::script::{SCRIPT_MAX_DEPTH, ScriptCall, ScriptCallResult};
use garcon_contract::ticket_commands::TicketReadPayload;
use garcon_contract::workspace_reads::{ListChatsPage, ReadChatWindow, SearchTranscriptsRequest};
use mlua::{Lua, Value};
use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::codec::to_lua;

pub(crate) fn answer_value(
    lua: &Lua,
    call: &ScriptCall,
    answer: &ScriptCallResult,
) -> mlua::Result<Value> {
    use ScriptCall as Call;
    use ScriptCallResult as Answer;
    match (call, answer) {
        (Call::StartAgent(_), Answer::StartAgent(turn)) if valid_id(&turn.turn_id) => {
            direct(lua, turn)
        }
        (Call::ResumeAgent(request), Answer::ResumeAgent(turn))
            if request.chat_id == turn.chat_id && valid_id(&turn.turn_id) =>
        {
            direct(lua, turn)
        }
        (Call::StopAgent(request), Answer::StopAgent(stopped))
            if request.chat_id == stopped.chat_id && request.remove == stopped.removed =>
        {
            direct(lua, stopped)
        }
        (Call::SendMessage(request), Answer::SendMessage { recipients })
            if recipients
                .iter()
                .map(|receipt| &receipt.chat_id)
                .eq(&request.recipients) =>
        {
            direct(lua, recipients)
        }
        (Call::Schedule(request), Answer::Schedule(result))
            if valid_id(&result.schedule_id)
                && request.interval_minutes == result.interval_minutes
                && request.end_at == result.end_at
                && request.busy == result.busy =>
        {
            direct(lua, result)
        }
        (Call::Children { limit, offset }, Answer::Children(page))
            if valid_page(page, *limit, *offset) =>
        {
            projected(lua, page)
        }
        (Call::ListChats(request), Answer::ListChats(page))
            if valid_page(page, request.limit, request.offset) =>
        {
            projected(lua, page)
        }
        (Call::SearchTranscripts(request), Answer::SearchTranscripts(page)) => to_lua(
            lua,
            &search_page_data(request, page)?,
            "unexpected null in search result",
        ),
        (Call::ReadChat(request), Answer::ReadChat(window)) if window.matches_request(request) => {
            to_lua(
                lua,
                &read_window_data(window)?,
                "unexpected null in transcript result",
            )
        }
        (Call::TicketWrite { .. }, Answer::TicketWrite(receipt)) => projected(lua, receipt),
        (
            Call::TicketRead {
                payload: TicketReadPayload::List { .. },
                ..
            },
            Answer::TicketList(page),
        ) => projected(lua, page),
        (
            Call::TicketRead {
                payload: TicketReadPayload::Read { query },
                ..
            },
            Answer::TicketRead(detail),
        ) if detail.ticket.id == query.ticket_id => projected(lua, detail),
        (
            Call::TicketRead {
                payload: TicketReadPayload::History { .. },
                ..
            },
            Answer::TicketHistory(page),
        ) => projected(lua, page),
        _ => Err(mlua::Error::runtime("host result does not match its call")),
    }
}

pub fn search_page_data(
    request: &SearchTranscriptsRequest,
    page: &ChatSearchResponse,
) -> mlua::Result<Json> {
    let mut page = serde_json::to_value(page).map_err(mlua::Error::external)?;
    parse_chat_search_response(&request.index_request(), &page).map_err(mlua::Error::external)?;
    if let Some(fields) = page.as_object_mut() {
        fields.remove("mode");
        fields.remove("snippetLimit");
    }
    Ok(project(page))
}

pub fn ticket_result_data(result: &TicketResultData) -> serde_json::Result<Json> {
    projected_data(result)
}

pub fn ticket_mutation_data(receipt: &TicketMutationReceipt) -> serde_json::Result<Json> {
    projected_data(receipt)
}

fn projected_data(value: &impl Serialize) -> serde_json::Result<Json> {
    serde_json::to_value(value).map(project)
}

pub fn read_window_data<Id: Serialize>(window: &ReadChatWindow<Id>) -> mlua::Result<Json> {
    let rows = window
        .messages
        .iter()
        .map(|row| {
            let mut message = serde_json::to_value(&row.message).map_err(mlua::Error::external)?;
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
                return Err(mlua::Error::runtime(
                    "transcript result cannot be represented as script data",
                ));
            }
            let ordinal = serde_json::to_value(row.ordinal).map_err(mlua::Error::external)?;
            Ok(Json::Object(
                [("ordinal".into(), ordinal), ("message".into(), message)]
                    .into_iter()
                    .collect(),
            ))
        })
        .collect::<mlua::Result<Vec<_>>>()?;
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

fn plain_data(value: &Json, depth: usize) -> bool {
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

fn direct(lua: &Lua, value: &impl Serialize) -> mlua::Result<Value> {
    to_lua(
        lua,
        &serde_json::to_value(value).map_err(mlua::Error::external)?,
        "unexpected null in host result",
    )
}

fn projected(lua: &Lua, value: &impl Serialize) -> mlua::Result<Value> {
    let data = projected_data(value).map_err(mlua::Error::external)?;
    to_lua(lua, &data, "unexpected null in host result")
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
