use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_row_contracts::parse_chat_row_title;
use garcon_contract::chat_search::{
    CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchSort,
};
use garcon_contract::garcon_commands::GARCON_MESSAGE_BODY_MAX_BYTES;
use garcon_contract::garcon_schedule::parse_garcon_schedule_fields;
use garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES;
use garcon_contract::script::{
    ScriptCall, ScriptCreateSchedule, ScriptFunction, ScriptResumeChat, ScriptSchedule,
    ScriptSendMessage, ScriptStartChat, ScriptUpdateSchedule,
};
use garcon_contract::ticket_commands::{
    TicketAction, TicketReadPayload, parse_markup_ticket_mutation_payload,
};
use garcon_contract::ticket_query::{
    parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query,
};
use garcon_contract::ticket_validation::ticket_ref;
use garcon_contract::workspace_reads::{
    ListChatsRequest, ReadChatRequest, SearchTranscriptsRequest,
};
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};
use std::collections::VecDeque;

#[cfg(test)]
mod stub;

pub(crate) fn parse_call(function: ScriptFunction, mut args: VecDeque<Json>) -> Option<ScriptCall> {
    use ScriptFunction as Function;
    if args.len() != 1 {
        return None;
    }
    let mut fields = record(args.pop_front()?)?;
    if !function.accepts_fields(&fields) {
        return None;
    }
    let call = match function {
        Function::ChatId => ScriptCall::ChatId,
        Function::ReplyParent => ScriptCall::ReplyParent(options(fields)?),
        Function::RetireChild => ScriptCall::RetireChild(options(fields)?),
        Function::WatchTurns => {
            if !fields.get("turns")?.as_array()?.iter().all(Json::is_object) {
                return None;
            }
            ScriptCall::WatchTurns(options(fields)?)
        }
        Function::GetTurn => ScriptCall::GetTurn(options(fields)?),
        Function::StartChat => {
            let mut start: ScriptStartChat = options(fields)?;
            start.title = parse_chat_row_title(&json!(start.title))
                .ok()?
                .map(str::to_owned);
            ScriptCall::StartChat(Box::new(start))
        }
        Function::ResumeChat => {
            let chat_id = chat_id(fields.remove("chat_id")?)?;
            let prompt = string(fields.remove("prompt")?, GARCON_START_PROMPT_MAX_BYTES)?;
            let opts: ResumeOptions = options(fields)?;
            ScriptCall::ResumeChat(ScriptResumeChat {
                chat_id,
                prompt,
                notify: opts.notify,
                allow_steer: opts.allow_steer,
                reference: opts.reference,
            })
        }
        Function::StopChat => ScriptCall::StopChat(options(fields)?),
        Function::DeleteChat => ScriptCall::DeleteChat(options(fields)?),
        Function::SendMessage => {
            let targets = fields.remove("recipients")?;
            let recipients = if matches!(targets, Json::String(_)) {
                vec![chat_id(targets)?]
            } else {
                let Json::Array(ids) = targets else {
                    return None;
                };
                serde_json::from_value::<Vec<ChatId>>(Json::Array(ids)).ok()?
            };
            let body = string(fields.remove("body")?, GARCON_MESSAGE_BODY_MAX_BYTES)?;
            let opts: SendOptions = options(fields)?;
            ScriptCall::SendMessage(ScriptSendMessage {
                recipients,
                body,
                hide_sender: opts.hide_sender,
            })
        }
        Function::ListChildren => {
            let page: PageOptions = options(fields)?;
            ScriptCall::ListChildren {
                limit: page.limit,
                offset: page.offset,
            }
        }
        Function::ListChats => {
            let request: ListOptions = options(fields)?;
            ScriptCall::ListChats(ListChatsRequest {
                filter: request.filter,
                limit: request.limit,
                offset: request.offset,
            })
        }
        Function::SearchTranscripts => {
            let query = string(fields.remove("query")?, 16 << 10)?;
            let opts: SearchOptions = options(fields)?;
            let request = SearchTranscriptsRequest {
                query,
                filter: opts.filter,
                sort: opts.sort.unwrap_or(ChatSearchSort::Relevance),
                offset: opts.offset,
                limit: opts.limit,
                snippet_limit: opts.snippet_limit,
            };
            ScriptCall::SearchTranscripts(request)
        }
        Function::ReadChat => {
            let chat_id = chat_id(fields.remove("chat_id")?)?;
            ScriptCall::ReadChat(interactive_read_chat(chat_id, fields)?)
        }
        Function::ChatStatus => ScriptCall::ChatStatus(options(fields)?),
        Function::ListAgents => ScriptCall::ListAgents(options(fields)?),
        Function::ArchiveChat => ScriptCall::ArchiveChat(options(fields)?),
        Function::UnarchiveChat => ScriptCall::UnarchiveChat(options(fields)?),
        Function::PinChat => ScriptCall::PinChat(options(fields)?),
        Function::UnpinChat => ScriptCall::UnpinChat(options(fields)?),
        Function::ListSchedules => ScriptCall::ListSchedules(options(fields)?),
        Function::ScheduleHistory => ScriptCall::ScheduleHistory(options(fields)?),
        Function::ExportChat => ScriptCall::ExportChat(options(fields)?),
        Function::ExportHandoff => ScriptCall::ExportHandoff(options(fields)?),
        Function::AddRow => ScriptCall::AddRow(options(fields)?),
        Function::ListModels => ScriptCall::ListModels(options(fields)?),
        Function::RenameChat => ScriptCall::RenameChat(options(fields)?),
        Function::SetChatTags => ScriptCall::SetChatTags(options(fields)?),
        Function::GetSchedule => ScriptCall::GetSchedule(options(fields)?),
        Function::CreateSchedule => {
            let config: ScheduleOptions = options(fields)?;
            ScriptCall::CreateSchedule(ScriptCreateSchedule {
                expected_revision: config.expected_revision,
                definition: config.definition()?,
            })
        }
        Function::UpdateSchedule => {
            let schedule_id = serde_json::from_value(fields.remove("schedule_id")?).ok()?;
            let config: ScheduleOptions = options(fields)?;
            ScriptCall::UpdateSchedule(ScriptUpdateSchedule {
                schedule_id,
                expected_revision: config.expected_revision?,
                definition: config.definition()?,
            })
        }
        Function::EnableSchedule => ScriptCall::EnableSchedule(options(fields)?),
        Function::DisableSchedule => ScriptCall::DisableSchedule(options(fields)?),
        Function::DeleteSchedule => ScriptCall::DeleteSchedule(options(fields)?),
        Function::ForkChat => ScriptCall::ForkChat(options(fields)?),
        Function::Ticket(action) => ticket_call(action, fields)?,
    };
    call.is_valid().then_some(call)
}

fn chat_id(value: Json) -> Option<ChatId> {
    ChatId::parse_str(&string(value, 32)?).ok()
}

fn string(value: Json, max_bytes: usize) -> Option<String> {
    let Json::String(string) = value else {
        return None;
    };
    (string.len() <= max_bytes).then_some(string)
}

fn record(value: Json) -> Option<Map<String, Json>> {
    if let Json::Object(fields) = value {
        Some(fields)
    } else {
        None
    }
}

fn options<T: for<'de> Deserialize<'de>>(options: Map<String, Json>) -> Option<T> {
    serde_json::from_value(Json::Object(options)).ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeOptions {
    #[serde(default)]
    allow_steer: bool,
    #[serde(default)]
    notify: bool,
    #[serde(rename = "ref")]
    reference: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendOptions {
    #[serde(default)]
    hide_sender: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleOptions {
    expected_revision: Option<u64>,
    after: Option<String>,
    at: Option<String>,
    every: Option<String>,
    end_at: Option<String>,
    busy: Option<String>,
    #[serde(default)]
    body: String,
}

impl ScheduleOptions {
    fn definition(&self) -> Option<ScriptSchedule> {
        let schedule = parse_garcon_schedule_fields(
            self.after.as_deref(),
            self.at.as_deref(),
            self.every.as_deref(),
            self.end_at.as_deref(),
            self.busy.as_deref(),
            &self.body,
        )?;
        Some(ScriptSchedule {
            first_run: schedule.first_run,
            interval_minutes: schedule.interval_minutes,
            end_at: schedule.end_at_utc,
            busy: schedule.busy_behavior,
            body: schedule.body,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageOptions {
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    offset: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListOptions {
    filter: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    offset: u64,
}

fn default_limit() -> u32 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchOptions {
    sort: Option<ChatSearchSort>,
    filter: Option<String>,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_search_limit")]
    limit: u32,
    #[serde(default = "default_snippet_limit")]
    snippet_limit: u32,
}

fn default_search_limit() -> u32 {
    CHAT_SEARCH_DEFAULT_PAGE_SIZE as u32
}

fn default_snippet_limit() -> u32 {
    CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u32
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOptions {
    ordinal: Option<u64>,
    before: Option<u32>,
    after: Option<u32>,
    limit: Option<u32>,
    transcript_view_id: Option<String>,
}

fn interactive_read_chat(
    chat_id: ChatId,
    mut fields: Map<String, Json>,
) -> Option<ReadChatRequest> {
    use garcon_contract::transcript_entry_categories::{
        TRANSCRIPT_ENTRY_CATEGORY_ALIASES, canonical_transcript_entry_optional_categories,
        is_transcript_entry_optional_category,
    };
    let include = fields.remove("include");
    let mut request = read_chat_request(chat_id, Some(Json::Object(fields)))?;
    if let Some(include) = include {
        let mut categories = Vec::new();
        for category in include.as_array()? {
            let name = category.as_str()?;
            if let Some((_, expanded)) = TRANSCRIPT_ENTRY_CATEGORY_ALIASES
                .iter()
                .find(|(alias, _)| *alias == name)
            {
                categories.extend_from_slice(expanded);
            } else {
                categories.push(is_transcript_entry_optional_category(category)?);
            }
        }
        request.included_categories = canonical_transcript_entry_optional_categories(categories);
    }
    Some(request)
}

pub fn read_chat_request<Id>(chat_id: Id, arg: Option<Json>) -> Option<ReadChatRequest<Id>> {
    let fields = match arg {
        Some(value) => record(value)?,
        None => Map::new(),
    };
    let opts: ReadOptions = options(fields)?;
    if opts.ordinal.is_none() && (opts.before.is_some() || opts.after.is_some()) {
        return None;
    }
    Some(ReadChatRequest {
        chat_id,
        ordinal: opts.ordinal,
        before: opts.before.unwrap_or(0),
        after: opts.after.unwrap_or(0),
        limit: opts.limit,
        included_categories: Vec::new(),
        transcript_view_id: opts.transcript_view_id,
    })
}

fn ticket_call(action: TicketAction, mut data: Map<String, Json>) -> Option<ScriptCall> {
    use TicketAction::{Create, History, List, Read, Update};
    let reference = match data.remove("ref") {
        Some(value) => Some(ticket_ref(&value).ok()?.to_owned()),
        None => None,
    };
    let mut data = rename_ticket_fields(data, false, action == Update)?;
    let payload = match action {
        List => TicketReadPayload::List {
            query: parse_ticket_list_query(&Json::Object(data)).ok()?,
        },
        Read => TicketReadPayload::Read {
            query: parse_ticket_read_query(&Json::Object(data)).ok()?,
        },
        History => TicketReadPayload::History {
            query: parse_ticket_history_query(&Json::Object(data)).ok()?,
        },
        _ => {
            if data.contains_key("action") {
                return None;
            }
            let value = if action == Create {
                json!({"action": action, "input": data})
            } else {
                data.insert("action".into(), json!(action));
                Json::Object(data)
            };
            return Some(ScriptCall::TicketWrite {
                reference,
                payload: parse_markup_ticket_mutation_payload(&value).ok()?,
            });
        }
    };
    Some(ScriptCall::TicketRead { reference, payload })
}

pub fn ticket_argument_fields(
    fields: Map<String, Json>,
    allow_patch: bool,
) -> Option<Map<String, Json>> {
    rename_ticket_fields(fields, false, allow_patch)
}

fn rename_ticket_fields(
    fields: Map<String, Json>,
    in_patch: bool,
    allow_patch: bool,
) -> Option<Map<String, Json>> {
    let mut result = Map::new();
    for (key, mut value) in fields {
        if value.is_null() && !(in_patch && matches!(key.as_str(), "assignee" | "parent_id")) {
            return None;
        }
        if let Json::Object(fields) = value {
            value = Json::Object(rename_ticket_fields(
                fields,
                allow_patch && key == "patch",
                false,
            )?);
        }
        if key.bytes().any(|byte| byte.is_ascii_uppercase()) {
            return None;
        }
        let mut parts = key.split('_');
        let first = parts.next()?;
        if first.is_empty() {
            return None;
        }
        let mut new_key = first.to_owned();
        for part in parts {
            let mut bytes = part.chars();
            new_key.push(bytes.next()?.to_ascii_uppercase());
            new_key.extend(bytes);
        }
        if result.insert(new_key, value).is_some() {
            return None;
        }
    }
    Some(result)
}
