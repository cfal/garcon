use garcon_contract::{
    chat_command_contracts::{
        AgentStopResponse, AgentTurnAcknowledgement, AgentTurnCommandResponse,
        CommandAcceptedResponse, CommandStatus, ForkChatResponse, ForkRunCommandResponse,
        PartialChatRelationships, StartChatCommandResponse,
    },
    chat_execution_control::ChatExecutionControlState,
    chat_id::ChatId,
    chat_list::ChatListEntry,
    chat_stop::ChatStopOutcome,
    chat_tag_mutations::normalize_command_tag_mutation_outcome,
    strict_json,
};
use garcon_js::OptionalNullable;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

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
        turn_id: accepted
            .turn_id
            .filter(|id| !garcon_js::trim(id).is_empty())
            .ok_or_else(acceptance_error)?,
        status: accepted.status,
        accepted_at: accepted.accepted_at,
        tag_mutation: accepted.tag_mutation,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandExtras {
    #[serde(default, deserialize_with = "super::tolerant_scalar")]
    turn_id: Option<String>,
    #[serde(default)]
    tag_mutation: OptionalNullable<IgnoredAny>,
}

pub(super) fn parse_command_accepted(value: &Value) -> Result<CommandAcceptedResponse, CliError> {
    let extras: CommandExtras = strict_json::decode(value).map_err(|_| acceptance_error())?;
    let tag_mutation = if extras.tag_mutation.is_absent() {
        None
    } else {
        Some(
            normalize_command_tag_mutation_outcome(&value["tagMutation"])
                .ok_or_else(acceptance_error)?,
        )
    };
    let mut accepted = parse_acceptance_base(value, acceptance_error)?;
    accepted.turn_id = extras.turn_id;
    accepted.tag_mutation = tag_mutation;
    Ok(accepted)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcceptanceHeader {
    success: bool,
    command_type: String,
    client_request_id: String,
    chat_id: String,
    status: CommandStatus,
    accepted_at: String,
}

fn parse_acceptance_base(
    value: &Value,
    invalid: impl Fn() -> CliError,
) -> Result<CommandAcceptedResponse, CliError> {
    let header: AcceptanceHeader = strict_json::decode(value).map_err(|_| invalid())?;
    if !header.success {
        return Err(invalid());
    }
    let chat_id = ChatId::parse_str(&header.chat_id)
        .map_err(|_| submission_error("server returned an uncorrelated command acceptance"))?;
    Ok(CommandAcceptedResponse {
        success: true,
        command_type: header.command_type,
        client_request_id: header.client_request_id,
        chat_id: Some(chat_id),
        turn_id: None,
        status: header.status,
        accepted_at: header.accepted_at,
        tag_mutation: None,
    })
}

#[derive(Deserialize)]
struct StopHeader {
    outcome: ChatStopOutcome,
}

#[derive(Deserialize)]
struct StopControl {
    control: ChatExecutionControlState,
}

pub(super) fn parse_stop_response(value: &Value) -> Result<AgentStopResponse, CliError> {
    let invalid = || submission_error("server returned an invalid stop response");
    let StopHeader { outcome } = strict_json::decode(value).map_err(|_| invalid())?;
    let accepted = parse_acceptance_base(value, invalid)?;
    let StopControl { control } = strict_json::decode(value)
        .map_err(|_| submission_error("server returned an invalid stop control state"))?;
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
    PartialChatRelationships::decode_for_chat(value, chat_id)
        .ok_or_else(|| submission_error("server returned invalid chat relationships"))
}

fn parse_command_chat(value: &Value, message: &str) -> Result<ChatListEntry, CliError> {
    ChatListEntry::decode(value).map_err(|error| submission_error(message).with_cause(error))
}

#[derive(Deserialize)]
struct StartedChat {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    chat: Option<IgnoredAny>,
}

pub(super) fn parse_start_response(value: &Value) -> Result<StartChatCommandResponse, CliError> {
    let accepted = parse_accepted_response(value)?;
    let relationships = parse_relationships(value, accepted.chat_id.as_str())?;
    let message = "server returned an invalid started chat";
    let started: StartedChat = strict_json::decode(value).map_err(|_| submission_error(message))?;
    let chat = started
        .chat
        .map(|_| parse_command_chat(&value["chat"], message))
        .transpose()?;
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

#[derive(Deserialize)]
struct ForkHeader {
    success: bool,
}

pub(super) fn parse_fork_response(value: &Value) -> Result<ForkChatResponse, CliError> {
    let message = "server returned an invalid forked chat";
    let header: ForkHeader = strict_json::decode(value).map_err(|_| submission_error(message))?;
    if !header.success {
        return Err(submission_error(message));
    }
    let chat = parse_command_chat(&value["chat"], message)?;
    Ok(ForkChatResponse {
        success: true,
        chat,
    })
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ForkRelationships {
    lineage: OptionalNullable<IgnoredAny>,
    parent_chat_id: OptionalNullable<IgnoredAny>,
    parent_chat: OptionalNullable<IgnoredAny>,
}

impl ForkRelationships {
    fn absent(&self) -> bool {
        self.lineage.is_absent() && self.parent_chat_id.is_absent() && self.parent_chat.is_absent()
    }
}

pub(super) fn parse_fork_run_response(value: &Value) -> Result<ForkRunCommandResponse, CliError> {
    let accepted = parse_accepted_response(value)?;
    let chat = parse_command_chat(&value["chat"], "server returned an invalid forked chat")?;
    let fields: ForkRelationships = strict_json::decode(value)
        .map_err(|_| submission_error("server returned invalid chat relationships"))?;
    let relationships = if fields.absent() {
        PartialChatRelationships {
            parent_chat_id: chat.parent_chat_id.clone().into(),
            lineage: chat.lineage.clone().into(),
        }
    } else {
        parse_relationships(value, accepted.chat_id.as_str())?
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
