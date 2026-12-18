use garcon_contract::{
    chat_types::AssistantMessage,
    garcon_commands::extract_chat_id_requests,
    script_frame::{ScriptFrameError, extract_script},
};
use serde_json::{Value, json};

use crate::contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft};

const CHAT_ID_REQUEST: &str = "chat-id-request";
const INTER_AGENT_SEND_REQUEST: &str = "inter-agent-send-request";
const AGENT_START_REQUEST: &str = "agent-start-request";
const AGENT_RESUME_REQUEST: &str = "agent-resume-request";
const AGENT_STOP_REQUEST: &str = "agent-stop-request";
const AGENT_SCHEDULE_REQUEST: &str = "agent-schedule-request";
const TICKET_COMMAND_REQUEST: &str = "ticket-command-request";
const SCRIPT_REQUEST: &str = "script-request";

pub(crate) fn is_private_notice_detail(detail: &Value) -> bool {
    matches!(
        detail["type"].as_str(),
        Some(
            CHAT_ID_REQUEST
                | INTER_AGENT_SEND_REQUEST
                | AGENT_START_REQUEST
                | AGENT_RESUME_REQUEST
                | AGENT_STOP_REQUEST
                | AGENT_SCHEDULE_REQUEST
                | TICKET_COMMAND_REQUEST
                | SCRIPT_REQUEST
        )
    )
}

pub(crate) enum AssistantRequest<'a> {
    Script(Result<&'a str, ScriptFrameError>),
    ChatId,
}

impl<'a> AssistantRequest<'a> {
    pub(crate) fn extract(
        message: &'a AssistantMessage,
    ) -> Option<(Self, Option<AssistantMessage>)> {
        if let Some(frame) = extract_script(message) {
            return Some((Self::Script(frame.source), frame.remaining_message(message)));
        }
        let transform = extract_chat_id_requests(message)?;
        Some((Self::ChatId, transform.message))
    }

    pub(crate) fn notice(&self, at: &str) -> LedgerRowDraft {
        match self {
            Self::Script(_) => script_request_notice(at),
            Self::ChatId => notice(
                at,
                "Agent requested chat ID",
                json!({"type": CHAT_ID_REQUEST}),
            ),
        }
    }
}

pub(crate) fn script_request_notice(at: &str) -> LedgerRowDraft {
    notice(
        at,
        "Agent requested a script",
        json!({ "type": SCRIPT_REQUEST }),
    )
}

pub(crate) fn notice(at: &str, message: impl Into<String>, detail: Value) -> LedgerRowDraft {
    LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: message.into(),
            detail: LedgerNoticeDetail::Other(detail.into()),
        },
    }
}
