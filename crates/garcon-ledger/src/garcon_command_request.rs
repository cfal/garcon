use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    garcon_commands::GarconEdgeCommand,
    script_frame::{ScriptFrame, ScriptKind, ScriptSource},
    script_result::{ScriptOutcomeStored, ScriptRequestStored},
};
use garcon_js::json::Opaque;
use serde_json::{Value, json};

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft},
    sqlite_operations::LedgerResult,
};

const CHAT_ID_REQUEST: &str = "chat-id-request";
const INTER_AGENT_SEND_REQUEST: &str = "inter-agent-send-request";
const AGENT_START_REQUEST: &str = "agent-start-request";
const AGENT_RESUME_REQUEST: &str = "agent-resume-request";
const AGENT_STOP_REQUEST: &str = "agent-stop-request";
const AGENT_SCHEDULE_REQUEST: &str = "agent-schedule-request";
const TICKET_COMMAND_REQUEST: &str = "ticket-command-request";
const SCRIPT_REQUEST: &str = "script-request";
const SCRIPT_OUTCOME: &str = "script-outcome";
const SCRIPT_UPDATE: &str = "script-update";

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
                | SCRIPT_OUTCOME
                | SCRIPT_UPDATE
        )
    )
}

pub(crate) fn request_notice(
    at: &str,
    command: &GarconEdgeCommand,
) -> LedgerResult<LedgerRowDraft> {
    use GarconEdgeCommand::*;

    let (message, kind) = match command {
        GetChatId => {
            return Ok(notice(
                at,
                "Agent requested chat ID",
                json!({"type": CHAT_ID_REQUEST}),
            ));
        }
        SendMessage {
            recipients,
            hide_sender,
            body,
        } => {
            return Ok(notice(
                at,
                "Agent requested inter-agent message delivery",
                json!({
                    "type": INTER_AGENT_SEND_REQUEST,
                    "recipients": recipients,
                    "hideSender": hide_sender,
                    "body": body,
                }),
            ));
        }
        StartAgent(_) => ("Agent requested child creation", AGENT_START_REQUEST),
        ResumeAgent(_) => ("Agent requested child resume", AGENT_RESUME_REQUEST),
        StopAgent(_) => ("Agent requested child stop", AGENT_STOP_REQUEST),
        Schedule(_) => ("Agent requested prompt scheduling", AGENT_SCHEDULE_REQUEST),
        Ticket(_) => ("Agent requested ticket management", TICKET_COMMAND_REQUEST),
    };
    let serialized = serde_json::to_vec(command)?;
    let evidence: Value = garcon_js::json::from_slice(&serialized)?;
    Ok(notice(
        at,
        message,
        json!({ "type": kind, "command": evidence }),
    ))
}

pub(crate) fn script_drafts(
    at: &str,
    assistant: &AssistantMessage,
    frame: &ScriptFrame,
    mut provider_meta: Option<Opaque>,
    invocation_id: &str,
    kind: ScriptKind,
) -> impl Iterator<Item = LedgerRowDraft> {
    let mut text = |content: &str| {
        (!content.is_empty()).then(|| LedgerRowDraft {
            at: at.to_owned(),
            data: LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: assistant.timestamp.clone(),
                    content: content.to_owned(),
                    questions: None,
                }),
            },
            provider_meta: provider_meta.take(),
        })
    };
    let after = text(frame.after);
    let before = text(frame.before);
    let source = frame.source.map_or_else(ScriptSource::rejected, |code| {
        ScriptSource::Code(code.to_owned())
    });
    let request = ScriptRequestStored::Current {
        invocation_id: invocation_id.to_owned(),
        source,
        kind,
    };
    let request = notice(at, "Agent requested a script", request.to_detail_value());
    before.into_iter().chain([request]).chain(after)
}

pub(crate) fn script_outcome_notice(
    at: &str,
    detail: &ScriptOutcomeStored,
    summary: &str,
) -> LedgerRowDraft {
    notice(at, summary, detail.to_detail_value())
}

pub(crate) fn script_outcome_summary(
    status: garcon_contract::script_result::ScriptResultStatus,
) -> &'static str {
    match status {
        garcon_contract::script_result::ScriptResultStatus::Ok => "Script completed.",
        garcon_contract::script_result::ScriptResultStatus::Error => "Script failed.",
        garcon_contract::script_result::ScriptResultStatus::Unknown => "Script outcome is unknown.",
    }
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
