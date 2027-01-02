use serde_json::json;

use crate::{
    chat_row_contracts::parse_chat_row_title,
    executors::is_executor_id_text,
    garcon_agent_request::is_agent_reference,
    garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
    garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
    preambles::parse_preamble_references,
    ticket_commands::parse_markup_ticket_mutation_payload,
    ticket_validation::ticket_ref,
    workspace_reads::LIST_CHATS_MAX_LIMIT,
};

use super::{
    SCRIPT_MAX_VALUE_BYTES, ScriptCall, ScriptStartChat, accepts_script_read,
    accepts_script_search, script_fits_encoded,
};

impl ScriptCall {
    pub fn is_valid(&self) -> bool {
        if !script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES) {
            return false;
        }
        match self {
            Self::SetPreambleData { id, key, value } => {
                crate::script_library::valid_library_id(id)
                    && super::valid_data_key(key)
                    && script_fits_encoded(value, 32 << 10)
                    && value.depth_is_valid(0)
            }
            Self::DeletePreambleData { id, key } => {
                crate::script_library::valid_library_id(id) && super::valid_data_key(key)
            }
            Self::GetSnippet { .. }
            | Self::CheckScript { .. }
            | Self::CreateTextSnippet { .. }
            | Self::CreateScriptSnippet { .. }
            | Self::UpdateSnippet { .. }
            | Self::ChatId
            | Self::ArchiveChildChat(_)
            | Self::StopChat(_)
            | Self::StopChildChat(_)
            | Self::DeleteChildChat(_)
            | Self::ChatStatus(_)
            | Self::ForkChat(_) => true,
            Self::AnswerPermission(input) => !input.request_id.is_empty(),
            Self::AnswerQuestion(input) => !input.request_id.is_empty(),
            Self::ReplyParent(input) => {
                valid_text(&input.body, GARCON_MESSAGE_BODY_MAX_BYTES) && input.is_valid()
            }
            Self::WatchTurns(input) | Self::WatchChildTurns(input) => input.is_valid(),
            Self::GetTurn(input) | Self::GetChildTurn(input) => input.is_valid(),
            Self::StartChat(start) => start.reference.is_none() && valid_start(start),
            Self::StartChildChat(start) => valid_start(start),
            Self::ResumeChat(resume) | Self::ResumeChildChat(resume) => {
                resume.style.parse().is_some()
                    && (!resume.allow_steer || resume.settings == Default::default())
                    && [
                        &resume.settings.agent_id,
                        &resume.settings.provider_id,
                        &resume.settings.endpoint_id,
                        &resume.settings.model,
                    ]
                    .into_iter()
                    .flatten()
                    .all(|value| valid_text(value, 256) && !value.chars().any(char::is_control))
                    && valid_text(&resume.prompt, GARCON_START_PROMPT_MAX_BYTES)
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
            Self::GetSavedWorkflow(s) => valid_text(&s.workflow_id, 4096),
            Self::CreateSavedWorkflow(s) => valid_text(&s.source, super::SCRIPT_MAX_SOURCE_BYTES),
            Self::UpdateSavedWorkflow(s) => {
                valid_text(&s.workflow_id, 4096)
                    && valid_text(&s.source, super::SCRIPT_MAX_SOURCE_BYTES)
                    && s.expected_revision != Some(0)
            }
            Self::DeleteSavedWorkflow(s) => {
                valid_text(&s.workflow_id, 4096) && s.expected_revision != Some(0)
            }
            Self::StartChildWorkflow(s) => {
                s.workflow.is_some() != s.source.is_some()
                    && (s.model.is_some() || s.agent_id.is_none() && s.provider_id.is_none())
                    && s.workflow.as_deref().is_none_or(|v| valid_text(v, 4096))
                    && s.source
                        .as_deref()
                        .is_none_or(|v| valid_text(v, super::SCRIPT_MAX_SOURCE_BYTES))
                    && s.project_path
                        .as_deref()
                        .is_none_or(|v| valid_text(v, 4096))
                    && s.executor_id.as_deref().is_none_or(is_executor_id_text)
                    && s.reference.as_deref().is_none_or(is_agent_reference)
                    && s.title.as_deref().is_none_or(|v| {
                        parse_chat_row_title(&json!(v)).is_ok_and(|parsed| parsed == Some(v))
                    })
                    && s.max_launches != Some(0)
                    && super::object_depth_is_valid(&s.inputs)
                    && [
                        &s.agent_id,
                        &s.provider_id,
                        &s.endpoint_id,
                        &s.model,
                        &s.reasoning_effort,
                    ]
                    .into_iter()
                    .flatten()
                    .all(|v| valid_text(v, 256) && !v.chars().any(char::is_control))
            }
            Self::GetChildWorkflow { limit_bytes, .. } => (1..=65536).contains(limit_bytes),
            Self::AnswerChildWorkflow { question_id, .. } => !question_id.is_empty(),
            Self::RetryChildWorkflow {
                step_id, attempt, ..
            } => !step_id.is_empty() && *attempt > 0,
            Self::StopChildWorkflow { .. } => true,
            Self::ListSavedWorkflows { limit, offset }
            | Self::ListChildWorkflows { limit, offset }
            | Self::ListChildChats { limit, offset } => valid_page(*limit, *offset),
            Self::ListChats(request) => {
                valid_page(request.limit, request.offset)
                    && request
                        .filter
                        .as_ref()
                        .is_none_or(|filter| filter.len() <= 4096)
            }
            Self::SearchTranscripts(request) => accepts_script_search(request),
            Self::ReadChat(request) => accepts_script_read(request),
            Self::AddRow(input) => input.is_valid(),
            Self::AddChatRow(input) => input.is_valid(),
            Self::ListAgents(input) => input.is_valid(),
            Self::ListModels(input) => input.is_valid(),
            Self::ListPreambles(input) => input.is_valid(),
            Self::RenameChat(input) => input.is_valid(),
            Self::ArchiveChat(input) => input.is_valid(),
            Self::UnarchiveChat(input) => input.is_valid(),
            Self::PinChat(input) => input.is_valid(),
            Self::UnpinChat(input) => input.is_valid(),
            Self::SetChatTags(input) => input.is_valid(),
            Self::ListSchedules(input) => input.is_valid(),
            Self::GetSchedule(input) => input.is_valid(),
            Self::ScheduleHistory(input) => input.is_valid(),
            Self::CreateSchedule(input) => input.is_valid(),
            Self::UpdateSchedule(input) => input.is_valid(),
            Self::EnableSchedule(input) => input.is_valid(),
            Self::DisableSchedule(input) => input.is_valid(),
            Self::DeleteSchedule(input) => input.is_valid(),
            Self::ExportChat(input) => input.is_valid(),
            Self::ExportHandoff(input) => input.is_valid(),
            Self::TicketWrite {
                idempotency_key,
                payload,
            } => {
                valid_ticket_reference(idempotency_key.as_deref())
                    && serde_json::to_value(payload).is_ok_and(|raw| {
                        parse_markup_ticket_mutation_payload(&raw)
                            .is_ok_and(|parsed| &parsed == payload)
                    })
            }
            Self::TicketRead { payload } => {
                payload.reparse().is_ok_and(|parsed| &parsed == payload)
            }
        }
    }
}

fn valid_start(start: &ScriptStartChat) -> bool {
    start
        .tags
        .iter()
        .all(|tag| !crate::tags::normalize_tag_slug(tag).is_empty())
        && start.style.parse().is_some()
        && start
            .project_path
            .as_deref()
            .is_none_or(|path| valid_text(path, 4096))
        && valid_text(&start.prompt, GARCON_START_PROMPT_MAX_BYTES)
        && parse_preamble_references(
            start
                .preambles
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|id| Some(id.as_str())),
        )
        .is_ok()
        && ((start.agent_id.is_none() && start.provider_id.is_none()) || start.model.is_some())
        && start.executor_id.as_deref().is_none_or(is_executor_id_text)
        && start.reference.as_deref().is_none_or(is_agent_reference)
        && [
            &start.agent_id,
            &start.endpoint_id,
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
    text.len() <= max_bytes && !garcon_js::trim(text).is_empty()
}

fn valid_page(limit: u32, offset: u64) -> bool {
    (1..=LIST_CHATS_MAX_LIMIT).contains(&limit) && i64::try_from(offset).is_ok()
}

fn valid_ticket_reference(reference: Option<&str>) -> bool {
    reference.is_none_or(|reference| {
        ticket_ref(&json!(reference)).is_ok_and(|parsed| parsed == reference)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_validates_executor_and_rejects_duplicate_preambles() {
        let id = "00000000-0000-4000-8000-000000000001";
        let mut start: ScriptStartChat = serde_json::from_value(json!({
            "prompt": "Continue",
            "executor_id": "local",
            "preambles": [id]
        }))
        .unwrap();
        assert!(valid_start(&start));
        start.executor_id = Some("../bad".into());
        assert!(!valid_start(&start));
        start.executor_id = None;
        assert!(valid_start(&start));
        start.preambles.as_mut().unwrap().push(id.into());
        assert!(!valid_start(&start));
    }
}
