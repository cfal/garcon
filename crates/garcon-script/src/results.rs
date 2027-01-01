use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_search::ChatSearchResponse;
use garcon_contract::chat_types::ChatMessage;
use garcon_contract::garcon_ticket_result::TicketMutationReceipt;
use garcon_contract::script::{
    SCRIPT_MAX_DEPTH, ScriptCall, ScriptCallResult, ScriptChatListPage, ScriptExportChatResult,
    valid_chat_phase,
};
use garcon_contract::ticket_commands::TicketReadPayload;
use garcon_contract::workflow_workspace::WorkflowTicketReadResult;
use garcon_contract::workspace_reads::ReadChatWindow;

use serde::Serialize;
use serde_json::{Value as Json, json};

type Conversion<T> = Result<T, &'static str>;

pub(crate) fn answer_value(call: &ScriptCall, answer: &ScriptCallResult) -> Conversion<Json> {
    use ScriptCall as Call;
    use ScriptCallResult as Answer;
    match (call, answer) {
        (
            Call::SetPreambleData { .. } | Call::DeletePreambleData { .. },
            Answer::PreambleData {},
        ) => Ok(Json::Null),
        (Call::ReplyParent(_), Answer::ReplyParent(result)) if result.is_valid() => direct(result),
        (Call::WatchTurns(_), Answer::WatchTurns(result))
        | (Call::WatchChildTurns(_), Answer::WatchChildTurns(result))
            if result.is_valid() =>
        {
            direct(result)
        }
        (Call::GetTurn(request), Answer::GetTurn(result))
        | (Call::GetChildTurn(request), Answer::GetChildTurn(result))
            if result.matches_request(request) =>
        {
            direct(result)
        }
        (Call::StartChat(_), Answer::StartChat(turn))
        | (Call::StartChildChat(_), Answer::StartChildChat(turn))
            if turn.is_valid() && turn.delivery.is_none() =>
        {
            direct(turn)
        }
        (Call::ResumeChat(request), Answer::ResumeChat(turn))
        | (Call::ResumeChildChat(request), Answer::ResumeChildChat(turn))
            if request.chat_id == turn.chat_id
                && turn.is_valid()
                && (turn.delivery.as_deref() == Some("started")
                    || (request.allow_steer && turn.delivery.as_deref() == Some("steered"))) =>
        {
            direct(turn)
        }
        (Call::ArchiveChildChat(request), Answer::ArchiveChildChat(receipt))
        | (Call::StopChat(request), Answer::StopChat(receipt))
        | (Call::StopChildChat(request), Answer::StopChildChat(receipt))
        | (Call::DeleteChildChat(request), Answer::DeleteChildChat(receipt))
            if request.chat_id == receipt.chat_id =>
        {
            direct(receipt)
        }
        (Call::SendMessage(request), Answer::SendMessage { recipients })
            if recipients
                .iter()
                .map(|receipt| &receipt.chat_id)
                .eq(&request.recipients) =>
        {
            direct(recipients)
        }
        (Call::GetSnippet { .. }, Answer::GetSnippet { entry }) => direct(entry),
        (Call::CheckScript { .. }, Answer::CheckScript { check }) => direct(check),
        (Call::CreateTextSnippet { .. }, Answer::CreateTextSnippet(v))
        | (Call::CreateScriptSnippet { .. }, Answer::CreateScriptSnippet(v))
        | (Call::UpdateSnippet { .. }, Answer::UpdateSnippet(v)) => direct(v),
        (Call::GetSavedWorkflow(r), Answer::GetSavedWorkflow(v))
            if v.workflow.workflow_id == r.workflow_id =>
        {
            direct(v)
        }
        (Call::CreateSavedWorkflow(_), Answer::CreateSavedWorkflow(v)) => direct(v),
        (Call::UpdateSavedWorkflow(r), Answer::UpdateSavedWorkflow(v))
            if v.workflow_id == r.workflow_id =>
        {
            direct(v)
        }
        (Call::DeleteSavedWorkflow(r), Answer::DeleteSavedWorkflow(v))
            if v.workflow_id == r.workflow_id =>
        {
            direct(v)
        }
        (Call::StartChildWorkflow(_), Answer::StartChildWorkflow(receipt)) => direct(receipt),
        (Call::AnswerChildWorkflow { run_id, .. }, Answer::AnswerChildWorkflow(receipt))
        | (Call::RetryChildWorkflow { run_id, .. }, Answer::RetryChildWorkflow(receipt))
        | (Call::StopChildWorkflow { run_id }, Answer::StopChildWorkflow(receipt))
            if run_id == &receipt.run_id =>
        {
            direct(receipt)
        }
        (Call::GetChildWorkflow { run_id, .. }, Answer::GetChildWorkflow(run))
            if run_id == &run.summary.run_id && run.chat_ids.len() <= 100 =>
        {
            if run.redacted {
                Ok(json!({"name":run.summary.name,"status":run.summary.status}))
            } else {
                direct(run)
            }
        }
        (Call::ListChildWorkflows { limit, .. }, Answer::ListChildWorkflows(page))
            if page.items.len() <= *limit as usize =>
        {
            direct(page)
        }
        (Call::ListSavedWorkflows { limit, .. }, Answer::ListSavedWorkflows(page))
            if page.items.len() <= *limit as usize =>
        {
            direct(page)
        }
        (Call::ListChildChats { limit, offset }, Answer::ListChildChats(page))
            if valid_page(page, *limit, *offset) =>
        {
            direct(page)
        }
        (Call::ListChats(request), Answer::ListChats(page))
            if valid_page(page, request.limit, request.offset) =>
        {
            direct(page)
        }
        (Call::SearchTranscripts(request), Answer::SearchTranscripts(page)) => {
            page.validate_for(&request.index_request())
                .map_err(|_| "invalid host result")?;
            search_page_data(page)
        }
        (Call::ReadChat(request), Answer::ReadChat(window)) if window.matches_request(request) => {
            read_window_data(window)
        }
        (Call::AddRow(_), Answer::AddRow(result)) if result.is_valid() => direct(result),
        (Call::AddChatRow(input), Answer::AddChatRow(result))
            if result.is_valid() && input.chat_id.as_str() == result.chat_id =>
        {
            direct(result)
        }
        (Call::AnswerPermission(input), Answer::AnswerPermission(result))
            if input.chat_id == result.chat_id =>
        {
            direct(result)
        }
        (Call::AnswerQuestion(input), Answer::AnswerQuestion(result))
            if input.chat_id == result.chat_id =>
        {
            direct(result)
        }
        (Call::ChatStatus(input), Answer::ChatStatus(result))
            if result.is_valid() && matches_chat(input.chat_id.as_ref(), &result.chat_id) =>
        {
            direct(result)
        }
        (Call::ListAgents(input), Answer::ListAgents(result))
            if result.is_valid()
                && discovery_page(
                    input.limit,
                    input.offset,
                    result.items.len(),
                    result.next_offset,
                    result.total,
                ) =>
        {
            direct(result)
        }
        (Call::ListModels(input), Answer::ListModels(result))
            if result.is_valid()
                && discovery_page(
                    input.limit,
                    input.offset,
                    result.items.len(),
                    result.next_offset,
                    result.total,
                ) =>
        {
            direct(result)
        }
        (Call::ListPreambles(input), Answer::ListPreambles(result))
            if result.is_valid()
                && discovery_page(
                    input.limit,
                    input.offset,
                    result.items.len(),
                    result.next_offset,
                    result.total,
                ) =>
        {
            direct(result)
        }
        (Call::RenameChat(input), Answer::RenameChat(result))
            if matches_chat(input.chat_id.as_ref(), &result.chat_id) =>
        {
            direct(result)
        }
        (Call::ArchiveChat(input), Answer::ArchiveChat(result))
        | (Call::UnarchiveChat(input), Answer::UnarchiveChat(result))
        | (Call::PinChat(input), Answer::PinChat(result))
        | (Call::UnpinChat(input), Answer::UnpinChat(result))
            if matches_chat(input.chat_id.as_ref(), &result.chat_id) =>
        {
            direct(result)
        }
        (Call::SetChatTags(input), Answer::SetChatTags(result))
            if matches_chat(input.chat_id.as_ref(), &result.chat_id) =>
        {
            direct(result)
        }
        (Call::ListSchedules(input), Answer::ListSchedules(result))
            if discovery_page(
                input.limit,
                input.offset,
                result.items.len(),
                result.next_offset,
                result.total,
            ) =>
        {
            direct(result)
        }
        (Call::GetSchedule(input), Answer::GetSchedule(result))
            if input.schedule_id == result.schedule_id && result.is_valid() =>
        {
            direct(result)
        }
        (Call::ScheduleHistory(input), Answer::ScheduleHistory(result))
            if input
                .limit
                .is_none_or(|limit| result.items.len() <= limit as usize)
                && input
                    .schedule_id
                    .as_ref()
                    .is_none_or(|id| result.items.iter().all(|item| &item.schedule_id == id)) =>
        {
            direct(result)
        }
        (Call::CreateSchedule(_), Answer::CreateSchedule(result)) if result.is_valid() => {
            direct(result)
        }
        (Call::UpdateSchedule(input), Answer::UpdateSchedule(result))
            if input.schedule_id == result.schedule_id =>
        {
            direct(result)
        }
        (Call::EnableSchedule(input), Answer::EnableSchedule(result))
        | (Call::DisableSchedule(input), Answer::DisableSchedule(result))
        | (Call::DeleteSchedule(input), Answer::DeleteSchedule(result))
            if input.schedule_id == result.schedule_id =>
        {
            direct(result)
        }
        (Call::ExportChat(input), Answer::ExportFile(result))
            if input.to_file && valid_export_file(input.chat_id.as_ref(), result) =>
        {
            direct(result)
        }
        (Call::ExportChat(input), Answer::ExportChat(result))
            if !input.to_file
                && valid_document_page(input.chat_id.as_ref(), input.limit_bytes, result) =>
        {
            direct(result)
        }
        (Call::ExportHandoff(input), Answer::ExportFile(result))
            if input.to_file && valid_export_file(input.chat_id.as_ref(), result) =>
        {
            direct(result)
        }
        (Call::ExportHandoff(input), Answer::ExportHandoff(result))
            if !input.to_file
                && valid_document_page(input.chat_id.as_ref(), input.limit_bytes, result) =>
        {
            direct(result)
        }
        (Call::ForkChat(input), Answer::ForkChat(result)) if input.chat_id != result.chat_id => {
            direct(result)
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
        ) => projected(page).and_then(ticket_history),
        _ => Err("host result does not match its call"),
    }
}

pub fn search_page_data(page: &ChatSearchResponse) -> Conversion<Json> {
    Ok(project(json!({
        "query": page.query,
        "items": page.results,
        "total": page.page.total,
        "next_offset": page.page.next_offset,
        "index": page.index,
        "removed_stale_result_count": page.removed_stale_result_count,
    })))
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

fn ticket_history(mut page: Json) -> Conversion<Json> {
    let items = page
        .get_mut("items")
        .and_then(Json::as_array_mut)
        .ok_or("invalid host result")?;
    for change in items
        .iter_mut()
        .flat_map(|item| item.get_mut("changes").and_then(Json::as_array_mut))
        .flatten()
    {
        if change.get("field").and_then(Json::as_str) == Some("parentId") {
            change["field"] = Json::String("parent_id".into());
        }
    }
    Ok(page)
}

fn project_message(value: Json, depth: usize, raw: bool) -> Json {
    if depth >= SCRIPT_MAX_DEPTH {
        return value;
    }
    match value {
        Json::Array(items) => items
            .into_iter()
            .filter(|item| !item.is_null())
            .map(|item| project_message(item, depth + 1, raw))
            .collect(),
        Json::Object(fields) => fields
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| {
                let raw_value = raw
                    || matches!(
                        key.as_str(),
                        "agentStates" | "content" | "input" | "permissions" | "reason"
                    );
                (
                    if raw { key } else { snake_case(&key) },
                    project_message(value, depth + 1, raw_value),
                )
            })
            .collect(),
        other => other,
    }
}

fn tool_call(message: Json) -> Json {
    let Json::Object(mut fields) = message else {
        return message;
    };
    let kind = fields.get("type").and_then(Json::as_str);
    let Some(tool) = kind.and_then(|kind| kind.strip_suffix("-tool-use")) else {
        return Json::Object(fields);
    };
    let tool = tool.to_owned();
    fields.remove("type");
    json!({
        "type": "tool-use",
        "timestamp": fields.remove("timestamp"),
        "tool_id": fields.remove("tool_id"),
        "tool": tool,
        "input": fields,
    })
}

pub fn read_window_data<Id: Serialize>(window: &ReadChatWindow<Id>) -> Conversion<Json> {
    let rows = window
        .messages
        .iter()
        .map(|item| {
            let row = &item.entry;
            let message = serde_json::to_value(&row.message).map_err(|_| "invalid host result")?;
            let message = project_message(message, 3, false);
            if !plain_data(&message, 3) {
                garcon_js::json::drop_value(message);
                return Err("transcript result cannot be represented as script data");
            }
            let mut message = tool_call(message);
            if let Some(tool) = message.get_mut("requested_tool") {
                *tool = tool_call(tool.take());
            }
            if let ChatMessage::ToolResult(result) = &row.message
                && let Some(primary) = &result.primary_text_items
                && let Some(items) = result.content.as_value()["items"].as_array()
            {
                let position = |index: usize| {
                    items
                        .iter()
                        .take(index)
                        .filter(|item| !item.is_null())
                        .count()
                };
                message["primary_text_items"] = primary
                    .iter()
                    .map(|&index| json!(position(index)))
                    .collect();
            }
            let ordinal = serde_json::to_value(row.ordinal).map_err(|_| "invalid host result")?;
            let mut entry = json!({"ordinal":ordinal,"message":message});
            if item.text_truncated {
                entry["text_truncated"] = Json::Bool(true);
            }
            Ok(entry)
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

fn valid_export_file(
    target: Option<&ChatId>,
    result: &garcon_contract::script::ScriptExportFile,
) -> bool {
    matches_chat(target, &result.chat_id)
        && !result.path.is_empty()
        && result.total_bytes <= garcon_contract::script::SCRIPT_EXPORT_MAX_BYTES
        && garcon_js::clock::parse_iso_timestamp(&result.expires_at)
            .and_then(|ms| garcon_js::clock::to_iso_string(ms).ok())
            .as_ref()
            == Some(&result.expires_at)
}

fn valid_document_page(
    target: Option<&ChatId>,
    limit: Option<u32>,
    result: &ScriptExportChatResult,
) -> bool {
    matches_chat(target, &result.chat_id)
        && limit.is_none_or(|bytes| result.document.len() <= bytes as usize)
        && result.document.len() as u64 <= result.total_bytes
}

fn matches_chat(target: Option<&ChatId>, actual: &str) -> bool {
    target.is_none_or(|id| id.as_str() == actual)
}

fn discovery_page(
    limit: Option<u32>,
    offset: Option<u32>,
    count: usize,
    next: Option<u32>,
    total: usize,
) -> bool {
    let offset = u64::from(offset.unwrap_or_default());
    let count = count as u64;
    let total = total as u64;
    let end = offset.saturating_add(count);
    let expected_next = if end < total {
        u32::try_from(end).ok()
    } else {
        None
    };
    limit.is_none_or(|limit| count <= u64::from(limit))
        && count <= total.saturating_sub(offset)
        && next == expected_next
        && (next.is_none() || count > 0)
}

fn valid_page(list: &ScriptChatListPage, limit: u32, offset: u64) -> bool {
    let count = list.items.len() as u64;
    let end = offset.saturating_add(count);
    let has_more = end < list.total;
    list.items.iter().all(|item| valid_chat_phase(&item.phase))
        && count <= u64::from(limit)
        && count <= list.total.saturating_sub(offset)
        && (!has_more || count > 0)
        && list.next_offset == has_more.then_some(end)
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
