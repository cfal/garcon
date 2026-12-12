use serde_json::json;

use crate::{
    chat_row_contracts::parse_chat_row_title,
    executors::is_executor_id,
    garcon_agent_request::is_agent_reference,
    garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
    garcon_schedule::{garcon_schedule_body_is_valid, parse_garcon_schedule_instant},
    garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
    schedule_duration::{SCHEDULE_IN_MAX_DELAY_MINUTES, SCHEDULE_IN_MIN_DELAY_MINUTES},
    scheduled_prompts::{
        SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX, SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN,
        ScheduleForChatFirstRun,
    },
    ticket_commands::{TicketReadPayload, parse_markup_ticket_mutation_payload},
    ticket_query::{parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query},
    ticket_validation::ticket_ref,
    workspace_reads::LIST_CHATS_MAX_LIMIT,
};

use super::{
    SCRIPT_MAX_VALUE_BYTES, ScriptCall, ScriptSchedule, ScriptStartAgent, accepts_script_read,
    accepts_script_search, script_fits_encoded,
};

impl ScriptCall {
    pub fn is_valid(&self) -> bool {
        if !script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES) {
            return false;
        }
        match self {
            Self::ChatId | Self::StopAgent(_) => true,
            Self::StartAgent(start) => valid_start(start),
            Self::ResumeAgent(resume) => {
                valid_text(&resume.prompt, GARCON_START_PROMPT_MAX_BYTES)
                    && resume.reference.as_deref().is_none_or(is_agent_reference)
            }
            Self::SendMessage(message) => {
                (1..=MAX_GARCON_MESSAGE_RECIPIENTS).contains(&message.recipients.len())
                    && message
                        .recipients
                        .iter()
                        .enumerate()
                        .all(|(i, chat)| !message.recipients[..i].contains(chat))
                    && valid_text(&message.body, GARCON_MESSAGE_BODY_MAX_BYTES)
            }
            Self::Schedule(schedule) => valid_schedule(schedule),
            Self::Children { limit, offset } => valid_page(*limit, *offset),
            Self::ListChats(request) => {
                valid_page(request.limit, request.offset)
                    && request
                        .filter
                        .as_ref()
                        .is_none_or(|filter| filter.len() <= 4096)
            }
            Self::SearchTranscripts(request) => accepts_script_search(request),
            Self::ReadChat(request) => accepts_script_read(request),
            Self::TicketWrite { reference, payload } => {
                valid_ticket_reference(reference.as_deref())
                    && serde_json::to_value(payload).is_ok_and(|raw| {
                        parse_markup_ticket_mutation_payload(&raw)
                            .is_ok_and(|parsed| &parsed == payload)
                    })
            }
            Self::TicketRead { reference, payload } => {
                valid_ticket_reference(reference.as_deref()) && valid_ticket_read(payload)
            }
        }
    }
}

fn valid_start(start: &ScriptStartAgent) -> bool {
    valid_text(&start.prompt, GARCON_START_PROMPT_MAX_BYTES)
        && ((start.agent_id.is_none() && start.provider_id.is_none()) || start.model.is_some())
        && start
            .executor_id
            .as_ref()
            .is_none_or(|id| is_executor_id(&json!(id)))
        && start.reference.as_deref().is_none_or(is_agent_reference)
        && [
            &start.agent_id,
            &start.provider_id,
            &start.model,
            &start.reasoning_effort,
        ]
        .into_iter()
        .flatten()
        .all(|value| valid_text(value, 256) && !value.chars().any(char::is_control))
        && start.title.as_deref().is_none_or(|title| {
            parse_chat_row_title(&json!(title)).is_ok_and(|parsed| parsed == Some(title))
        })
}

fn valid_text(text: &str, max_bytes: usize) -> bool {
    text.len() <= max_bytes && !text.trim().is_empty()
}

fn valid_page(limit: u32, offset: u64) -> bool {
    (1..=LIST_CHATS_MAX_LIMIT).contains(&limit) && i64::try_from(offset).is_ok()
}

fn canonical_instant(text: &str) -> bool {
    parse_garcon_schedule_instant(text).as_deref() == Some(text)
}

fn valid_schedule(schedule: &ScriptSchedule) -> bool {
    let recurring = schedule.interval_minutes.is_some();
    let first_run_valid = match &schedule.first_run {
        ScheduleForChatFirstRun::After { minutes } => {
            garcon_js::is_safe_integer(minutes.0)
                && (SCHEDULE_IN_MIN_DELAY_MINUTES as f64..=SCHEDULE_IN_MAX_DELAY_MINUTES as f64)
                    .contains(&minutes.0)
        }
        ScheduleForChatFirstRun::AfterInterval => recurring,
        ScheduleForChatFirstRun::At { at_utc } => {
            canonical_instant(at_utc) && schedule.end_at.as_ref().is_none_or(|end| end >= at_utc)
        }
    };
    first_run_valid
        && schedule.interval_minutes.is_none_or(|minutes| {
            (SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN..=SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX)
                .contains(&minutes)
        })
        && schedule
            .end_at
            .as_deref()
            .is_none_or(|end| recurring && canonical_instant(end))
        && garcon_schedule_body_is_valid(&schedule.body)
}

fn valid_ticket_reference(reference: Option<&str>) -> bool {
    reference.is_none_or(|reference| {
        ticket_ref(&json!(reference)).is_ok_and(|parsed| parsed == reference)
    })
}

fn valid_ticket_read(payload: &TicketReadPayload) -> bool {
    match payload {
        TicketReadPayload::List { query } => serde_json::to_value(query)
            .is_ok_and(|raw| parse_ticket_list_query(&raw).is_ok_and(|parsed| &parsed == query)),
        TicketReadPayload::Read { query } => serde_json::to_value(query)
            .is_ok_and(|raw| parse_ticket_read_query(&raw).is_ok_and(|parsed| &parsed == query)),
        TicketReadPayload::History { query } => serde_json::to_value(query)
            .is_ok_and(|raw| parse_ticket_history_query(&raw).is_ok_and(|parsed| &parsed == query)),
    }
}
