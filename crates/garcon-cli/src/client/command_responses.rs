use garcon_contract::{
    chat_command_contracts::{
        AgentStopResponse, AgentTurnAcknowledgement, AgentTurnCommandResponse,
        CommandAcceptedResponse, CommandStatus, ForkChatResponse, ForkRunCommandResponse,
        PartialChatRelationships, StartChatCommandResponse,
    },
    chat_execution_control::parse_chat_execution_control_state,
    chat_id::{ChatId, parse_chat_id},
    chat_list::{ChatListEntry, parse_chat_list_response},
    chat_parentage::parse_chat_lineage,
    chat_stop::ChatStopOutcome,
    chat_tag_mutations::normalize_command_tag_mutation_outcome,
};
use garcon_js::OptionalNullable;
use serde_json::{Value, json};

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

pub(super) fn submission_error(message: &str) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn acceptance_error() -> CliError {
    submission_error("server returned an invalid command acceptance response")
}

fn parse_accepted_response(value: &Value) -> Result<AgentTurnAcknowledgement, CliError> {
    let accepted = parse_command_accepted(value)?;
    Ok(AgentTurnAcknowledgement {
        success: accepted.success,
        command_type: accepted.command_type,
        client_request_id: accepted.client_request_id,
        chat_id: accepted.chat_id.ok_or_else(acceptance_error)?,
        turn_id: accepted.turn_id.ok_or_else(acceptance_error)?,
        status: accepted.status,
        accepted_at: accepted.accepted_at,
        tag_mutation: accepted.tag_mutation,
    })
}

pub(super) fn parse_command_accepted(value: &Value) -> Result<CommandAcceptedResponse, CliError> {
    let tag_mutation = value
        .get("tagMutation")
        .map(|raw| normalize_command_tag_mutation_outcome(raw).ok_or_else(acceptance_error))
        .transpose()?;
    let mut accepted = parse_acceptance_base(value, acceptance_error)?;
    accepted.turn_id = value["turnId"].as_str().map(str::to_owned);
    accepted.tag_mutation = tag_mutation;
    Ok(accepted)
}

fn parse_acceptance_base(
    value: &Value,
    invalid: impl Fn() -> CliError,
) -> Result<CommandAcceptedResponse, CliError> {
    let required_string = |key: &str| value[key].as_str().map(str::to_owned).ok_or_else(&invalid);
    if value["success"] != true || !value["chatId"].is_string() {
        return Err(invalid());
    }
    let status = match value["status"].as_str() {
        Some("accepted") => CommandStatus::Accepted,
        Some("duplicate") => CommandStatus::Duplicate,
        _ => return Err(invalid()),
    };
    let command_type = required_string("commandType")?;
    let client_request_id = required_string("clientRequestId")?;
    let accepted_at = required_string("acceptedAt")?;
    let chat_id = parse_chat_id(&value["chatId"])
        .map_err(|_| submission_error("server returned an uncorrelated command acceptance"))?;
    Ok(CommandAcceptedResponse {
        success: true,
        command_type,
        client_request_id,
        chat_id: Some(chat_id),
        turn_id: None,
        status,
        accepted_at,
        tag_mutation: None,
    })
}

pub(super) fn parse_stop_response(value: &Value) -> Result<AgentStopResponse, CliError> {
    let invalid = || submission_error("server returned an invalid stop response");
    let outcome = match value["outcome"].as_str() {
        Some("interrupt-requested") => ChatStopOutcome::InterruptRequested,
        Some("already-idle") => ChatStopOutcome::AlreadyIdle,
        Some("failed") => ChatStopOutcome::Failed,
        _ => return Err(invalid()),
    };
    let accepted = parse_acceptance_base(value, invalid)?;
    let control = parse_chat_execution_control_state(&value["control"])
        .ok_or_else(|| submission_error("server returned an invalid stop control state"))?;
    let chat_id = accepted.chat_id.as_ref().ok_or_else(invalid)?;
    let relationships = parse_relationships(value, chat_id.as_str())?;
    Ok(AgentStopResponse {
        accepted,
        outcome,
        control,
        relationships,
    })
}

fn parse_relationships(value: &Value, chat_id: &str) -> Result<PartialChatRelationships, CliError> {
    let invalid = || submission_error("server returned invalid chat relationships");
    if value.get("parentChat").is_some() {
        return Err(invalid());
    }
    let parent_chat_id = match value.get("parentChatId") {
        Some(Value::Null) => None,
        Some(raw) => Some(parse_chat_id(raw).map_err(|error| invalid().with_cause(error))?),
        None => return Err(invalid()),
    };
    let lineage = match value.get("lineage") {
        Some(Value::Null) => None,
        Some(raw) => Some(parse_chat_lineage(raw).ok_or_else(invalid)?),
        None => return Err(invalid()),
    };
    if parent_chat_id
        .as_ref()
        .is_some_and(|parent| parent.as_str() == chat_id)
        || lineage
            .as_ref()
            .is_some_and(|lineage| lineage.source_chat_id.as_str() == chat_id)
    {
        return Err(invalid());
    }
    Ok(PartialChatRelationships {
        parent_chat_id: parent_chat_id.into(),
        lineage: lineage.into(),
    })
}

fn parse_command_chat(value: &Value, message: &str) -> Result<ChatListEntry, CliError> {
    parse_chat_list_response(&json!({
        "sessions": [value],
        "total": 1,
        "lastSelectedChatId": null,
    }))
    .map_err(|error| submission_error(message).with_cause(error))?
    .sessions
    .into_iter()
    .next()
    .ok_or_else(|| submission_error(message))
}

pub(super) fn parse_start_response(value: &Value) -> Result<StartChatCommandResponse, CliError> {
    let accepted = parse_accepted_response(value)?;
    let relationships = parse_relationships(value, accepted.chat_id.as_str())?;
    let message = "server returned an invalid started chat";
    let chat = match value.get("chat") {
        Some(Value::Null) => None,
        Some(raw) => Some(parse_command_chat(raw, message)?),
        None => return Err(submission_error(message)),
    };
    Ok(StartChatCommandResponse {
        accepted,
        relationships,
        chat,
    })
}

pub(super) fn parse_run_response(value: &Value) -> Result<AgentTurnCommandResponse, CliError> {
    let accepted = parse_accepted_response(value)?;
    let relationships = parse_relationships(value, accepted.chat_id.as_str())?;
    Ok(AgentTurnCommandResponse {
        accepted,
        relationships,
        chat: OptionalNullable::ABSENT,
    })
}

pub(super) fn parse_fork_response(value: &Value) -> Result<ForkChatResponse, CliError> {
    let message = "server returned an invalid forked chat";
    if value["success"] != true {
        return Err(submission_error(message));
    }
    let chat = parse_command_chat(&value["chat"], message)?;
    Ok(ForkChatResponse {
        success: true,
        chat,
    })
}

pub(super) fn parse_fork_run_response(value: &Value) -> Result<ForkRunCommandResponse, CliError> {
    let accepted = parse_accepted_response(value)?;
    let chat = parse_command_chat(&value["chat"], "server returned an invalid forked chat")?;
    let relationships = if ["lineage", "parentChatId", "parentChat"]
        .iter()
        .any(|key| value.get(key).is_some())
    {
        parse_relationships(value, accepted.chat_id.as_str())?
    } else {
        PartialChatRelationships {
            parent_chat_id: chat.parent_chat_id.clone().into(),
            lineage: chat.lineage.clone().into(),
        }
    };
    Ok(ForkRunCommandResponse {
        accepted,
        relationships,
        chat,
    })
}

pub(super) fn require_correlation(
    response: &AgentTurnAcknowledgement,
    command_type: &str,
    request_id: &str,
    chat_id: &ChatId,
) -> Result<(), CliError> {
    if response.command_type != command_type
        || response.client_request_id != request_id
        || &response.chat_id != chat_id
    {
        return Err(submission_error(
            "server returned an uncorrelated command acceptance",
        ));
    }
    Ok(())
}

pub(super) fn require_command_correlation(
    response: &CommandAcceptedResponse,
    command_type: &str,
    request_id: &str,
    chat_id: &ChatId,
) -> Result<(), CliError> {
    if response.command_type != command_type
        || response.client_request_id != request_id
        || response.chat_id.as_ref() != Some(chat_id)
    {
        return Err(submission_error(
            "server returned an uncorrelated command acceptance",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
