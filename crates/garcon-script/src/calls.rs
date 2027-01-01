use garcon_contract::chat_id::ChatId;
use garcon_contract::chat_row_contracts::parse_chat_row_title;
use garcon_contract::chat_search::{
    CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT, ChatSearchSort,
};
use garcon_contract::garcon_schedule::parse_garcon_schedule_fields;
use garcon_contract::script::{
    ScriptCall, ScriptCreateSchedule, ScriptFunction, ScriptSchedule, ScriptStartChat,
    ScriptUpdateSchedule,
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

#[cfg(test)]
mod stub;

pub(crate) fn parse_call(
    function: ScriptFunction,
    mut fields: Map<String, Json>,
    owner: Option<&str>,
) -> Option<ScriptCall> {
    use ScriptFunction as Function;
    if !function.accepts_fields(&fields) {
        return None;
    }
    let call = match function {
        Function::GetPreambleData => return None,
        Function::SetPreambleData => ScriptCall::SetPreambleData {
            id: owner?.into(),
            key: fields.get("key")?.as_str()?.into(),
            value: serde_json::from_value(fields.remove("value")?).ok()?,
        },
        Function::DeletePreambleData => ScriptCall::DeletePreambleData {
            id: owner?.into(),
            key: fields.get("key")?.as_str()?.into(),
        },
        Function::ChatId => ScriptCall::ChatId,
        Function::ReplyParent => ScriptCall::ReplyParent(options(fields)?),
        Function::ArchiveChildChat => ScriptCall::ArchiveChildChat(options(fields)?),
        Function::WatchTurns | Function::WatchChildTurns => {
            if !fields.get("turns")?.as_array()?.iter().all(Json::is_object) {
                return None;
            }
            if function == Function::WatchTurns {
                ScriptCall::WatchTurns(options(fields)?)
            } else {
                ScriptCall::WatchChildTurns(options(fields)?)
            }
        }
        Function::GetTurn | Function::GetChildTurn => {
            let mut turn = fields.remove("turn")?;
            for key in ["chat_id", "turn_id"] {
                fields.insert(key.to_owned(), turn.as_object_mut()?.remove(key)?);
            }
            if function == Function::GetTurn {
                ScriptCall::GetTurn(options(fields)?)
            } else {
                ScriptCall::GetChildTurn(options(fields)?)
            }
        }
        Function::StartChat | Function::StartChildChat => {
            let mut start: ScriptStartChat = options(fields)?;
            start.title = parse_chat_row_title(&json!(start.title))
                .ok()?
                .map(str::to_owned);
            if function == Function::StartChat {
                ScriptCall::StartChat(Box::new(start))
            } else {
                ScriptCall::StartChildChat(Box::new(start))
            }
        }
        Function::ResumeChat => ScriptCall::ResumeChat(options(fields)?),
        Function::ResumeChildChat => ScriptCall::ResumeChildChat(options(fields)?),
        Function::StopChat => ScriptCall::StopChat(options(fields)?),
        Function::StopChildChat => ScriptCall::StopChildChat(options(fields)?),
        Function::DeleteChildChat => ScriptCall::DeleteChildChat(options(fields)?),
        Function::SendMessage => {
            if let Some(target @ Json::String(_)) = fields.get_mut("recipients") {
                *target = Json::Array(vec![target.take()]);
            }
            fields.entry("hide_sender").or_insert(Json::Bool(false));
            ScriptCall::SendMessage(options(fields)?)
        }
        Function::GetSavedWorkflow => ScriptCall::GetSavedWorkflow(options(fields)?),
        Function::CreateSavedWorkflow => ScriptCall::CreateSavedWorkflow(options(fields)?),
        Function::UpdateSavedWorkflow => ScriptCall::UpdateSavedWorkflow(options(fields)?),
        Function::DeleteSavedWorkflow => ScriptCall::DeleteSavedWorkflow(options(fields)?),
        Function::StartChildWorkflow => ScriptCall::StartChildWorkflow(Box::new(options(fields)?)),
        Function::AnswerChildWorkflow => ScriptCall::AnswerChildWorkflow {
            run_id: serde_json::from_value(fields.remove("run_id")?).ok()?,
            question_id: fields.remove("question_id")?.as_str()?.to_owned(),
            choice: fields
                .remove("choice")
                .unwrap_or(json!(""))
                .as_str()?
                .to_owned(),
            fields: serde_json::from_value(fields.remove("fields").unwrap_or(json!({}))).ok()?,
        },
        Function::RetryChildWorkflow => ScriptCall::RetryChildWorkflow {
            run_id: serde_json::from_value(fields.remove("run_id")?).ok()?,
            step_id: fields.remove("step_id")?.as_str()?.to_owned(),
            attempt: serde_json::from_value(fields.remove("attempt")?).ok()?,
        },
        Function::StopChildWorkflow => ScriptCall::StopChildWorkflow {
            run_id: serde_json::from_value(fields.remove("run_id")?).ok()?,
        },
        Function::GetChildWorkflow => ScriptCall::GetChildWorkflow {
            run_id: serde_json::from_value(fields.remove("run_id")?).ok()?,
            offset: serde_json::from_value(fields.remove("offset").unwrap_or(json!(0))).ok()?,
            limit_bytes: serde_json::from_value(
                fields.remove("limit_bytes").unwrap_or(json!(32768)),
            )
            .ok()?,
        },
        Function::ListSavedWorkflows
        | Function::ListChildWorkflows
        | Function::ListChildChats
        | Function::ListChats => {
            fields.entry("limit").or_insert_with(|| json!(50));
            fields.entry("offset").or_insert_with(|| json!(0));
            let request: ListChatsRequest = options(fields)?;
            if function == Function::ListSavedWorkflows {
                ScriptCall::ListSavedWorkflows {
                    limit: request.limit,
                    offset: request.offset,
                }
            } else if function == Function::ListChildWorkflows {
                ScriptCall::ListChildWorkflows {
                    limit: request.limit,
                    offset: request.offset,
                }
            } else if function == Function::ListChildChats {
                ScriptCall::ListChildChats {
                    limit: request.limit,
                    offset: request.offset,
                }
            } else {
                ScriptCall::ListChats(request)
            }
        }
        Function::SearchTranscripts => {
            let opts: SearchOptions = options(fields)?;
            ScriptCall::SearchTranscripts(SearchTranscriptsRequest {
                role: opts.role,
                query: opts.query,
                filter: opts.filter,
                sort: opts.sort.unwrap_or(ChatSearchSort::Relevance),
                offset: opts.offset,
                limit: opts.limit,
                snippet_limit: opts.snippet_limit,
            })
        }
        Function::ReadChat => {
            let chat_id = serde_json::from_value(fields.remove("chat_id")?).ok()?;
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
        Function::AddChatRow => ScriptCall::AddChatRow(options(fields)?),
        Function::ListModels => ScriptCall::ListModels(options(fields)?),
        Function::GetSnippet
        | Function::CheckScript
        | Function::CreateTextSnippet
        | Function::CreateScriptSnippet
        | Function::UpdateSnippet => {
            fields.insert("kind".into(), json!(function));
            options(fields)?
        }
        Function::ListPreambles => ScriptCall::ListPreambles(options(fields)?),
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
                expected_revision: config.expected_revision,
                definition: config.definition()?,
            })
        }
        Function::EnableSchedule => ScriptCall::EnableSchedule(options(fields)?),
        Function::DisableSchedule => ScriptCall::DisableSchedule(options(fields)?),
        Function::DeleteSchedule => ScriptCall::DeleteSchedule(options(fields)?),
        Function::ForkChat => ScriptCall::ForkChat(options(fields)?),
        Function::AnswerPermission => ScriptCall::AnswerPermission(options(fields)?),
        Function::AnswerQuestion => ScriptCall::AnswerQuestion(options(fields)?),
        Function::Ticket(action) => ticket_call(action, fields)?,
    };
    call.is_valid().then_some(call)
}

fn options<T: for<'de> Deserialize<'de>>(options: Map<String, Json>) -> Option<T> {
    serde_json::from_value(Json::Object(options)).ok()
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
struct SearchOptions {
    query: String,
    sort: Option<ChatSearchSort>,
    filter: Option<String>,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_search_limit")]
    limit: u32,
    #[serde(default = "default_snippet_limit")]
    snippet_limit: u32,
    role: Option<garcon_contract::chat_search::ChatSearchRole>,
}

fn default_search_limit() -> u32 {
    CHAT_SEARCH_DEFAULT_PAGE_SIZE as u32
}

fn default_snippet_limit() -> u32 {
    CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT as u32
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOptions {
    text_limit: Option<u32>,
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
    let mut request = read_chat_fields(chat_id, fields)?;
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
        Some(Json::Object(fields)) => fields,
        None => Map::new(),
        Some(_) => return None,
    };
    read_chat_fields(chat_id, fields)
}

fn read_chat_fields<Id>(chat_id: Id, fields: Map<String, Json>) -> Option<ReadChatRequest<Id>> {
    let opts: ReadOptions = options(fields)?;
    if opts.ordinal.is_none() && (opts.before.is_some() || opts.after.is_some()) {
        return None;
    }
    Some(ReadChatRequest {
        text_limit: opts.text_limit,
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
    let idempotency_key = match data.remove("idempotency_key") {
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
                idempotency_key,
                payload: parse_markup_ticket_mutation_payload(&value).ok()?,
            });
        }
    };
    Some(ScriptCall::TicketRead { payload })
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
