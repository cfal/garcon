use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_row_contracts::parse_chat_row_title;
use garcon_contract::chat_search::{
    CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchSort,
};
use garcon_contract::garcon_commands::GARCON_MESSAGE_BODY_MAX_BYTES;
use garcon_contract::garcon_schedule::parse_garcon_schedule_fields;
use garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES;
use garcon_contract::script::{
    ScriptCall, ScriptChildTarget, ScriptCreateSchedule, ScriptFunction, ScriptGetTurn,
    ScriptReplyParent, ScriptResumeChat, ScriptSchedule, ScriptSendMessage, ScriptStartChat,
    ScriptUpdateSchedule, ScriptWatchTurns,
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

fn argument_count(function: ScriptFunction) -> std::ops::RangeInclusive<usize> {
    use ScriptFunction::*;
    match function {
        ChatId => 0..=0,
        ListChildren
        | ListChats
        | ChatStatus
        | ListAgents
        | ArchiveChat
        | UnarchiveChat
        | PinChat
        | UnpinChat
        | ListSchedules
        | ScheduleHistory
        | ExportChat
        | ExportHandoff
        | Ticket(TicketAction::List) => 0..=1,
        ReplyParent | RetireChild | StartChat | StopChat | DeleteChat | AddRow | ListModels
        | RenameChat | SetChatTags | GetSchedule | CreateSchedule | UpdateSchedule
        | EnableSchedule | DisableSchedule | DeleteSchedule | ForkChat | Ticket(_) => 1..=1,
        WatchTurns | SearchTranscripts | ReadChat => 1..=2,
        GetTurn | ResumeChat | SendMessage => 2..=3,
    }
}

pub(crate) fn parse_call(function: ScriptFunction, mut args: VecDeque<Json>) -> Option<ScriptCall> {
    use ScriptFunction as Function;
    if !argument_count(function).contains(&args.len()) {
        return None;
    }
    let call = match function {
        Function::ChatId => ScriptCall::ChatId,
        Function::ReplyParent => ScriptCall::ReplyParent(ScriptReplyParent {
            body: string(args.pop_front()?, GARCON_MESSAGE_BODY_MAX_BYTES)?,
        }),
        Function::RetireChild => ScriptCall::RetireChild(ScriptChildTarget {
            chat_id: chat_id(args.pop_front()?)?,
        }),
        Function::WatchTurns => {
            let turns = args.pop_front()?;
            if !turns.as_array()?.iter().all(Json::is_object) {
                return None;
            }
            let opts: WatchOptions = options(args.pop_front())?;
            ScriptCall::WatchTurns(ScriptWatchTurns {
                turns: serde_json::from_value(turns).ok()?,
                reference: opts.reference,
                archive: opts.archive,
            })
        }
        Function::GetTurn => {
            let chat_id = chat_id(args.pop_front()?)?;
            let turn_id = args.pop_front()?.as_str()?.to_owned();
            let opts: GetTurnOptions = options(args.pop_front())?;
            ScriptCall::GetTurn(ScriptGetTurn {
                chat_id,
                turn_id,
                offset: opts.offset,
                limit_bytes: opts.limit_bytes,
            })
        }
        Function::StartChat => {
            let opts = record(args.pop_front()?)?;
            let mut start: ScriptStartChat = serde_json::from_value(Json::Object(opts)).ok()?;
            start.title = parse_chat_row_title(&json!(start.title))
                .ok()?
                .map(str::to_owned);
            ScriptCall::StartChat(Box::new(start))
        }
        Function::ResumeChat => {
            let chat_id = chat_id(args.pop_front()?)?;
            let prompt = string(args.pop_front()?, GARCON_START_PROMPT_MAX_BYTES)?;
            let opts: ResumeOptions = options(args.pop_front())?;
            ScriptCall::ResumeChat(ScriptResumeChat {
                chat_id,
                prompt,
                notify: opts.notify,
                allow_steer: opts.allow_steer,
                reference: opts.reference,
            })
        }
        Function::StopChat => ScriptCall::StopChat(ScriptChildTarget {
            chat_id: chat_id(args.pop_front()?)?,
        }),
        Function::DeleteChat => ScriptCall::DeleteChat(ScriptChildTarget {
            chat_id: chat_id(args.pop_front()?)?,
        }),
        Function::SendMessage => {
            let targets = args.pop_front()?;
            let recipients = if matches!(targets, Json::String(_)) {
                vec![chat_id(targets)?]
            } else {
                let Json::Array(ids) = targets else {
                    return None;
                };
                serde_json::from_value::<Vec<ChatId>>(Json::Array(ids)).ok()?
            };
            let body = string(args.pop_front()?, GARCON_MESSAGE_BODY_MAX_BYTES)?;
            let opts: SendOptions = options(args.pop_front())?;
            ScriptCall::SendMessage(ScriptSendMessage {
                recipients,
                body,
                hide_sender: opts.hide_sender,
            })
        }
        Function::ListChildren => {
            let page: PageOptions = options(args.pop_front())?;
            ScriptCall::ListChildren {
                limit: page.limit,
                offset: page.offset,
            }
        }
        Function::ListChats => {
            let request: ListOptions = options(args.pop_front())?;
            ScriptCall::ListChats(ListChatsRequest {
                filter: request.filter,
                limit: request.limit,
                offset: request.offset,
            })
        }
        Function::SearchTranscripts => {
            let query = string(args.pop_front()?, 16 << 10)?;
            let opts: SearchOptions = options(args.pop_front())?;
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
            let chat_id = chat_id(args.pop_front()?)?;
            ScriptCall::ReadChat(interactive_read_chat(chat_id, args.pop_front())?)
        }
        Function::ChatStatus => ScriptCall::ChatStatus(options(args.pop_front())?),
        Function::ListAgents => ScriptCall::ListAgents(options(args.pop_front())?),
        Function::ArchiveChat => ScriptCall::ArchiveChat(options(args.pop_front())?),
        Function::UnarchiveChat => ScriptCall::UnarchiveChat(options(args.pop_front())?),
        Function::PinChat => ScriptCall::PinChat(options(args.pop_front())?),
        Function::UnpinChat => ScriptCall::UnpinChat(options(args.pop_front())?),
        Function::ListSchedules => ScriptCall::ListSchedules(options(args.pop_front())?),
        Function::ScheduleHistory => ScriptCall::ScheduleHistory(options(args.pop_front())?),
        Function::ExportChat => ScriptCall::ExportChat(options(args.pop_front())?),
        Function::ExportHandoff => ScriptCall::ExportHandoff(options(args.pop_front())?),
        Function::AddRow => ScriptCall::AddRow(options(args.pop_front())?),
        Function::ListModels => ScriptCall::ListModels(options(args.pop_front())?),
        Function::RenameChat => ScriptCall::RenameChat(options(args.pop_front())?),
        Function::SetChatTags => ScriptCall::SetChatTags(options(args.pop_front())?),
        Function::GetSchedule => ScriptCall::GetSchedule(options(args.pop_front())?),
        Function::CreateSchedule => {
            let config: ScheduleOptions = options(args.pop_front())?;
            ScriptCall::CreateSchedule(ScriptCreateSchedule {
                expected_revision: config.expected_revision,
                definition: config.definition()?,
            })
        }
        Function::UpdateSchedule => {
            let mut fields = record(args.pop_front()?)?;
            let schedule_id = serde_json::from_value(fields.remove("schedule_id")?).ok()?;
            let config: ScheduleOptions = options(Some(Json::Object(fields)))?;
            ScriptCall::UpdateSchedule(ScriptUpdateSchedule {
                schedule_id,
                expected_revision: config.expected_revision?,
                definition: config.definition()?,
            })
        }
        Function::EnableSchedule => ScriptCall::EnableSchedule(options(args.pop_front())?),
        Function::DisableSchedule => ScriptCall::DisableSchedule(options(args.pop_front())?),
        Function::DeleteSchedule => ScriptCall::DeleteSchedule(options(args.pop_front())?),
        Function::ForkChat => ScriptCall::ForkChat(options(args.pop_front())?),
        Function::Ticket(action) => {
            ticket_call(action, args.pop_front().unwrap_or_else(|| json!({})))?
        }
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

fn options<T: for<'de> Deserialize<'de>>(arg: Option<Json>) -> Option<T> {
    let options = match arg {
        None => Map::new(),
        Some(value) => record(value)?,
    };
    serde_json::from_value(Json::Object(options)).ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchOptions {
    #[serde(rename = "ref")]
    reference: Option<String>,
    #[serde(default)]
    archive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetTurnOptions {
    offset: Option<u32>,
    limit_bytes: Option<u32>,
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

fn interactive_read_chat(chat_id: ChatId, arg: Option<Json>) -> Option<ReadChatRequest> {
    use garcon_contract::transcript_entry_categories::{
        TRANSCRIPT_ENTRY_CATEGORY_ALIASES, canonical_transcript_entry_optional_categories,
        is_transcript_entry_optional_category,
    };
    let Some(arg) = arg else {
        return read_chat_request(chat_id, None);
    };
    let mut fields = record(arg)?;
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
    let opts: ReadOptions = options(arg)?;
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

fn ticket_call(action: TicketAction, args: Json) -> Option<ScriptCall> {
    use TicketAction::{Create, History, List, Read, Update};
    let mut data = record(args)?;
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
