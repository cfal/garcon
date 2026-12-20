use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt,
    chat_command_contracts::{
        AgentStopResponse, AgentTurnAcknowledgement, AgentTurnCommandResponse, ForkChatResponse,
        ForkRunCommandResponse, PartialChatRelationships,
    },
    chat_id::ChatId,
    chat_list::ChatListEntry,
    chat_parentage::ChatLineage,
    chat_row_contracts::AddChatRowResponse,
};
use serde_json::{Value, json};

use crate::{
    client::GarconClientError,
    commands::consultation::{
        ConsultationResult, ConsultationTitleUpdate, StartConsultationAsyncResult,
    },
};

pub const CLI_AUTOMATION_SCHEMA_VERSION: u8 = 2;

pub struct CliAutomationContext<'a> {
    pub workspace: Option<&'a str>,
    pub server_instance_id: &'a str,
}

pub fn add_row_json_envelope(
    context: CliAutomationContext<'_>,
    response: &AddChatRowResponse,
) -> Value {
    json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": "add-row",
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "response": response,
    })
}

pub fn stop_json_envelope(
    context: CliAutomationContext<'_>,
    response: &AgentStopResponse,
) -> Result<Value, crate::errors::CliError> {
    let accepted = &response.accepted;
    let chat_id = accepted.chat_id.as_ref().ok_or_else(|| {
        crate::errors::CliError::new(
            crate::errors::CliErrorPhase::Submission,
            "Stop response is missing its chat identity",
            crate::errors::CliExitCode::Failure,
        )
    })?;
    Ok(json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": "stop",
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "receipt": {
            "commandType": accepted.command_type,
            "clientRequestId": accepted.client_request_id,
            "chatId": chat_id,
            "status": accepted.status,
            "acceptedAt": accepted.accepted_at,
        },
        "parentChatId": response.relationships.parent_chat_id.as_option(),
        "lineage": response.relationships.lineage.as_option(),
        "outcome": response.outcome,
        "control": response.control,
    }))
}

fn turn_receipt(turn: &AgentTurnAcknowledgement) -> Value {
    json!({
        "commandType": turn.command_type,
        "clientRequestId": turn.client_request_id,
        "chatId": turn.chat_id,
        "turnId": turn.turn_id,
        "status": turn.status,
        "acceptedAt": turn.accepted_at,
    })
}

fn title_update(result: &ConsultationTitleUpdate) -> Value {
    match result {
        ConsultationTitleUpdate::NotRequested => json!({ "status": "not-requested" }),
        ConsultationTitleUpdate::Succeeded(response) => {
            json!({ "status": "succeeded", "title": response.title, "changed": response.changed })
        }
        ConsultationTitleUpdate::Failed(error) => {
            let code = match error {
                GarconClientError::Http(error) => error.error_code.as_deref(),
                _ => None,
            };
            json!({ "status": "failed", "error": {
                "phase": error.diagnostic().phase.to_string(),
                "errorCode": code,
                "message": error.diagnostic().message,
            }})
        }
    }
}

struct StartEnvelopeFields<'a> {
    accepted: &'a AgentTurnAcknowledgement,
    relationships: &'a PartialChatRelationships,
    chat: Option<&'a ChatListEntry>,
    title_update: &'a ConsultationTitleUpdate,
}

fn start_envelope(
    context: CliAutomationContext<'_>,
    fields: StartEnvelopeFields<'_>,
    receipt: Option<&AgentTurnReceipt>,
) -> Value {
    let parent_chat_id = if fields.relationships.parent_chat_id.is_absent() {
        fields.chat.and_then(|chat| chat.parent_chat_id.as_ref())
    } else {
        fields.relationships.parent_chat_id.as_option()
    };
    let lineage = if fields.relationships.lineage.is_absent() {
        fields.chat.and_then(|chat| chat.lineage.as_ref())
    } else {
        fields.relationships.lineage.as_option()
    };
    let value = json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": if receipt.is_some() { "start" } else { "start-async" },
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "receipt": turn_receipt(fields.accepted),
        "parentChatId": parent_chat_id,
        "lineage": lineage,
        "titleUpdate": title_update(fields.title_update),
    });
    match receipt {
        Some(receipt) => with_turn_receipt(value, receipt),
        None => value,
    }
}

pub fn start_json_envelope(
    context: CliAutomationContext<'_>,
    result: &ConsultationResult,
) -> Value {
    start_envelope(
        context,
        StartEnvelopeFields {
            accepted: &result.accepted.accepted,
            relationships: &result.accepted.relationships,
            chat: result.accepted.chat.as_option(),
            title_update: &result.title_update,
        },
        Some(&result.turn_receipt),
    )
}

pub fn start_async_json_envelope(
    context: CliAutomationContext<'_>,
    result: &StartConsultationAsyncResult,
) -> Value {
    start_envelope(
        context,
        StartEnvelopeFields {
            accepted: &result.accepted.accepted,
            relationships: &result.accepted.relationships,
            chat: result.accepted.chat.as_ref(),
            title_update: &result.title_update,
        },
        None,
    )
}

pub fn resume_json_envelope(
    context: CliAutomationContext<'_>,
    result: &ConsultationResult,
) -> Value {
    json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": "resume",
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "receipt": turn_receipt(&result.accepted.accepted),
        "parentChatId": result.accepted.relationships.parent_chat_id.as_option(),
        "lineage": result.accepted.relationships.lineage.as_option(),
        "delivery": "new-turn",
        "titleUpdate": title_update(&result.title_update),
        "turnReceipt": result.turn_receipt,
    })
}

pub fn resume_async_json_envelope(
    context: CliAutomationContext<'_>,
    response: &AgentTurnCommandResponse,
    delivery: crate::output::AsyncDelivery,
) -> Value {
    let mut envelope = json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": "resume-async",
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "receipt": turn_receipt(&response.accepted),
        "parentChatId": response.relationships.parent_chat_id.as_option(),
        "lineage": response.relationships.lineage.as_option(),
        "delivery": delivery.label(),
    });
    if let crate::output::AsyncDelivery::Steer(Some(acknowledgement)) = delivery {
        envelope["steerAcknowledgement"] = json!(acknowledgement);
    }
    envelope
}

pub fn fork_json_envelope(
    context: CliAutomationContext<'_>,
    source_chat_id: &ChatId,
    response: &ForkChatResponse,
) -> Value {
    json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": "fork",
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "sourceChatId": source_chat_id,
        "chat": response.chat,
    })
}

pub fn fork_run_json_envelope(
    context: CliAutomationContext<'_>,
    source_chat_id: &ChatId,
    accepted: &ForkRunCommandResponse,
    receipt: Option<&AgentTurnReceipt>,
) -> Result<Value, crate::errors::CliError> {
    let lineage: &ChatLineage = accepted.chat.lineage.as_ref().ok_or_else(|| {
        crate::errors::CliError::new(
            crate::errors::CliErrorPhase::Submission,
            "Fork-run response is missing its lineage",
            crate::errors::CliExitCode::Failure,
        )
    })?;
    let value = json!({
        "schemaVersion": CLI_AUTOMATION_SCHEMA_VERSION,
        "command": if receipt.is_some() { "fork" } else { "fork-async" },
        "workspace": context.workspace,
        "serverInstanceId": context.server_instance_id,
        "sourceChatId": source_chat_id,
        "receipt": turn_receipt(&accepted.accepted),
        "parentChatId": accepted.chat.parent_chat_id,
        "lineage": lineage,
        "chat": accepted.chat,
    });
    Ok(match receipt {
        Some(receipt) => with_turn_receipt(value, receipt),
        None => value,
    })
}

fn with_turn_receipt(mut value: Value, receipt: &AgentTurnReceipt) -> Value {
    value["turnReceipt"] = json!(receipt);
    value
}
