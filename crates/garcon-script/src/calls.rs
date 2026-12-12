use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_row_contracts::parse_chat_row_title;
use garcon_contract::chat_search::{
    CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchSort,
};
use garcon_contract::executors::is_executor_id;
use garcon_contract::garcon_agent_request::is_agent_reference;
use garcon_contract::garcon_commands::{
    GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS,
};
use garcon_contract::garcon_schedule::parse_garcon_schedule_fields;
use garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES;
use garcon_contract::script::{
    SCRIPT_MAX_DEPTH, SCRIPT_MAX_VALUE_BYTES, ScriptCall, ScriptResumeAgent, ScriptSchedule,
    ScriptSendMessage, ScriptStartAgent, ScriptStopAgent, accepts_script_read,
    accepts_script_search, script_fits_encoded,
};
use garcon_contract::ticket_commands::{
    TicketAction, TicketReadPayload, parse_markup_ticket_mutation_payload,
};
use garcon_contract::ticket_query::{
    parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query,
};
use garcon_contract::ticket_validation::ticket_ref;
use garcon_contract::workspace_reads::{
    LIST_CHATS_MAX_LIMIT, ListChatsRequest, ReadChatRequest, SearchTranscriptsRequest,
};
use mlua::{AnyUserData, Lua, MultiValue, UserData, Value};
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use crate::codec::Converter;

pub(crate) const CALLS: &[&str] = &[
    "chat_id",
    "start_agent",
    "resume_agent",
    "stop_agent",
    "send_message",
    "schedule",
    "children",
    "list_chats",
    "search_transcripts",
    "read_chat",
];

pub(crate) struct Clear;

impl UserData for Clear {}

pub(crate) fn parse_call(lua: &Lua, name: &str, mut args: MultiValue) -> Option<ScriptCall> {
    let call = match name {
        "chat_id" if args.is_empty() => ScriptCall::ChatId,
        "start_agent" if args.len() == 1 => {
            let opts = record(lua, args.pop_front()?, false)?;
            let mut start: ScriptStartAgent = serde_json::from_value(Json::Object(opts)).ok()?;
            if !valid_prompt(&start.prompt)
                || (start.agent_id.is_some() || start.provider_id.is_some())
                    && start.model.is_none()
                || start
                    .executor_id
                    .as_ref()
                    .is_some_and(|id| !is_executor_id(&json!(id)))
                || !valid_reference(start.reference.as_deref())
                || [
                    &start.agent_id,
                    &start.provider_id,
                    &start.model,
                    &start.reasoning_effort,
                ]
                .into_iter()
                .flatten()
                .any(|value| !valid_selection(value))
            {
                return None;
            }
            start.title = parse_chat_row_title(&json!(start.title))
                .ok()?
                .map(str::to_owned);
            ScriptCall::StartAgent(Box::new(start))
        }
        "resume_agent" if (2..=3).contains(&args.len()) => {
            let chat_id = chat_id(args.pop_front()?)?;
            let prompt = string(args.pop_front()?, GARCON_START_PROMPT_MAX_BYTES)?;
            if !valid_prompt(&prompt) {
                return None;
            }
            let opts: ResumeOptions = options(lua, args.pop_front())?;
            if !valid_reference(opts.reference.as_deref()) {
                return None;
            }
            ScriptCall::ResumeAgent(ScriptResumeAgent {
                chat_id,
                prompt,
                notify: opts.notify,
                reference: opts.reference,
            })
        }
        "stop_agent" if (1..=2).contains(&args.len()) => {
            let chat_id = chat_id(args.pop_front()?)?;
            let opts: StopOptions = options(lua, args.pop_front())?;
            ScriptCall::StopAgent(ScriptStopAgent {
                chat_id,
                remove: opts.remove,
            })
        }
        "send_message" if (2..=3).contains(&args.len()) => {
            let targets = args.pop_front()?;
            let recipients = if matches!(targets, Value::String(_)) {
                vec![chat_id(targets)?]
            } else {
                let Json::Array(ids) = Converter::new(lua, 1, 1024).value(&targets, 0).ok()? else {
                    return None;
                };
                serde_json::from_value::<Vec<ChatId>>(Json::Array(ids)).ok()?
            };
            if recipients.is_empty()
                || recipients.len() > MAX_GARCON_MESSAGE_RECIPIENTS
                || recipients
                    .iter()
                    .enumerate()
                    .any(|(i, recipient)| recipients[..i].contains(recipient))
            {
                return None;
            }
            let body = string(args.pop_front()?, GARCON_MESSAGE_BODY_MAX_BYTES)?;
            if body.trim().is_empty() {
                return None;
            }
            let opts: SendOptions = options(lua, args.pop_front())?;
            ScriptCall::SendMessage(ScriptSendMessage {
                recipients,
                body,
                hide_sender: opts.hide_sender,
            })
        }
        "schedule" if args.len() == 1 => {
            let config: ScheduleOptions =
                serde_json::from_value(Json::Object(record(lua, args.pop_front()?, false)?))
                    .ok()?;
            let schedule = parse_garcon_schedule_fields(
                config.after.as_deref(),
                config.at.as_deref(),
                config.every.as_deref(),
                config.end_at.as_deref(),
                config.busy.as_deref(),
                &config.body,
            )?;
            ScriptCall::Schedule(ScriptSchedule {
                first_run: schedule.first_run,
                interval_minutes: schedule.interval_minutes,
                end_at: schedule.end_at_utc,
                busy: schedule.busy_behavior,
                body: schedule.body,
            })
        }
        "children" if args.len() <= 1 => {
            let page: PageOptions = options(lua, args.pop_front())?;
            if !page.valid() {
                return None;
            }
            ScriptCall::Children {
                limit: page.limit,
                offset: page.offset,
            }
        }
        "list_chats" if args.len() <= 1 => {
            let request: ListOptions = options(lua, args.pop_front())?;
            let page = PageOptions {
                limit: request.limit,
                offset: request.offset,
            };
            if !page.valid()
                || request
                    .filter
                    .as_ref()
                    .is_some_and(|filter| filter.len() > 4096)
            {
                return None;
            }
            ScriptCall::ListChats(ListChatsRequest {
                filter: request.filter,
                limit: page.limit,
                offset: page.offset,
            })
        }
        "search_transcripts" if (1..=2).contains(&args.len()) => {
            let query = string(args.pop_front()?, 16 << 10)?;
            let opts: SearchOptions = options(lua, args.pop_front())?;
            let request = SearchTranscriptsRequest {
                query,
                filter: opts.filter,
                sort: ChatSearchSort::Relevance,
                offset: opts.offset,
                limit: opts.limit,
                snippet_limit: opts.snippet_limit,
            };
            ScriptCall::SearchTranscripts(accepts_script_search(&request).then_some(request)?)
        }
        "read_chat" if (1..=2).contains(&args.len()) => {
            let chat_id = chat_id(args.pop_front()?)?;
            let opts: ReadOptions = options(lua, args.pop_front())?;
            if opts.ordinal.is_none() && (opts.before.is_some() || opts.after.is_some()) {
                return None;
            }
            let request = ReadChatRequest {
                chat_id,
                ordinal: opts.ordinal,
                before: opts.before.unwrap_or(0),
                after: opts.after.unwrap_or(0),
                limit: opts.limit,
                included_categories: Vec::new(),
                transcript_view_id: opts.transcript_view_id,
            };
            ScriptCall::ReadChat(accepts_script_read(&request).then_some(request)?)
        }
        _ if args.len() == 1 => {
            let verb = name.strip_prefix("tickets.")?;
            let action = TicketAction::from_wire(&verb.replace('_', "-"))?;
            return ticket_call(lua, action, args.pop_front()?);
        }
        _ => return None,
    };
    script_fits_encoded(&call, SCRIPT_MAX_VALUE_BYTES).then_some(call)
}

fn valid_selection(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn valid_prompt(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= GARCON_START_PROMPT_MAX_BYTES
}

fn valid_reference(value: Option<&str>) -> bool {
    value.is_none_or(is_agent_reference)
}

fn chat_id(value: Value) -> Option<ChatId> {
    ChatId::parse_str(&string(value, 32)?).ok()
}

fn string(value: Value, max_bytes: usize) -> Option<String> {
    let Value::String(string) = value else {
        return None;
    };
    let value = string.to_str().ok()?;
    (value.len() <= max_bytes).then(|| value.to_owned())
}

fn record(lua: &Lua, value: Value, allow_clear: bool) -> Option<Map<String, Json>> {
    let clear = |data: &AnyUserData| {
        if allow_clear && data.is::<Clear>() {
            Ok(Json::Null)
        } else {
            Err("userdata is not data".into())
        }
    };
    match Converter::new(lua, SCRIPT_MAX_DEPTH + 1, SCRIPT_MAX_VALUE_BYTES)
        .with_userdata(&clear)
        .value(&value, 0)
        .ok()?
    {
        Json::Object(record) => Some(record),
        Json::Array(items) if items.is_empty() => Some(Map::new()),
        _ => None,
    }
}

fn options<T: for<'de> Deserialize<'de>>(lua: &Lua, arg: Option<Value>) -> Option<T> {
    let options = match arg {
        None | Some(Value::Nil) => Map::new(),
        Some(value) => record(lua, value, false)?,
    };
    serde_json::from_value(Json::Object(options)).ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeOptions {
    #[serde(default)]
    notify: bool,
    #[serde(rename = "ref")]
    reference: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopOptions {
    #[serde(default)]
    remove: bool,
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
    after: Option<String>,
    at: Option<String>,
    every: Option<String>,
    end_at: Option<String>,
    busy: Option<String>,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageOptions {
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    offset: u64,
}

impl PageOptions {
    fn valid(&self) -> bool {
        (1..=LIST_CHATS_MAX_LIMIT).contains(&self.limit) && i64::try_from(self.offset).is_ok()
    }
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

fn ticket_call(lua: &Lua, action: TicketAction, args: Value) -> Option<ScriptCall> {
    use TicketAction::{Create, History, List, Read, Update};
    let mut data = record(lua, args, action == Update)?;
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
            let call = ScriptCall::TicketWrite {
                reference,
                payload: parse_markup_ticket_mutation_payload(&value).ok()?,
            };
            return script_fits_encoded(&call, SCRIPT_MAX_VALUE_BYTES).then_some(call);
        }
    };
    Some(ScriptCall::TicketRead { reference, payload })
}

fn rename_ticket_fields(
    fields: Map<String, Json>,
    in_patch: bool,
    allow_patch: bool,
) -> Option<Map<String, Json>> {
    fields
        .into_iter()
        .map(|(key, mut value)| {
            if value.is_null() && !(in_patch && matches!(key.as_str(), "assignee" | "parent_id")) {
                return None;
            }
            if allow_patch && key == "patch" && value.as_array().is_some_and(Vec::is_empty) {
                value = Json::Object(Map::new());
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
            Some((new_key, value))
        })
        .collect()
}
