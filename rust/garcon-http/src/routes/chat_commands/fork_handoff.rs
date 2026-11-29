use std::{error::Error, rc::Rc};

use garcon_chats::chat_list_projector::ProjectedChatListEntry;
use garcon_contract::{
    chat_command_contracts::{
        AgentTurnAcknowledgement, ForkRunCommandResponse, parse_fork_run_command_request,
    },
    chat_execution_command_parsing::parse_agent_handoff_command_request,
    chat_fork_command_parsing::parse_fork_chat_command_request,
    chat_id::ChatId,
    self_handoff_contracts::parse_self_handoff_run_command_request,
};
use garcon_execution::{
    command_project_path::StartProjectUnavailableError, fork_commands::ForkCommands,
    handoff_commands::HandoffCommands, self_handoff_commands::SelfHandoffCommands,
};
use http::{Method, Request, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::{
    command_error, command_error_with_control, read_body, validate_attachments, validation,
};

#[derive(Clone)]
pub struct ForkHandoffRoutes {
    pub fork: Rc<ForkCommands>,
    pub continuation: Rc<SelfHandoffCommands>,
    pub handoff: Rc<HandoffCommands>,
}

#[derive(Clone, Copy)]
enum Command {
    Fork,
    ForkRun,
    Continue,
    Handoff,
}

pub fn create_fork_handoff_routes(commands: ForkHandoffRoutes) -> RouteMap<Route> {
    [
        ("/api/v1/chats/fork", Command::Fork),
        ("/api/v1/chats/fork-run", Command::ForkRun),
        ("/api/v1/chats/handoff-run", Command::Continue),
        ("/api/v1/chats/agent-handoff", Command::Handoff),
    ]
    .into_iter()
    .map(|(path, command)| {
        let commands = commands.clone();
        let route = Route::new(Default::default(), move |request, _, context| {
            let commands = commands.clone();
            async move {
                let (parts, mut body) = request.into_parts();
                let signal = body.cancellation().clone();
                let value = read_body(Request::from_parts(parts, &mut body)).await?;
                let result = async {
                    match command {
                        Command::Fork => {
                            let input =
                                parse_fork_chat_command_request(&value).map_err(validation)?;
                            body.disable_idle_timeout();
                            context.assert_current()?;
                            let result = commands.fork.fork_chat(input, signal).await?;
                            Ok(json_response(
                                StatusCode::OK,
                                &ForkChat {
                                    success: result.success,
                                    chat: ProjectedChatListEntry(result.chat),
                                },
                            )?)
                        }
                        Command::ForkRun => {
                            let mut input =
                                parse_fork_run_command_request(&value).map_err(validation)?;
                            body.disable_idle_timeout();
                            validate_attachments(&mut input.images)?;
                            context.assert_current()?;
                            accepted(commands.fork.submit_fork_run(input).await?)
                        }
                        Command::Continue => {
                            let mut input = parse_self_handoff_run_command_request(&value)
                                .map_err(validation)?;
                            validate_attachments(&mut input.images)?;
                            context.assert_current()?;
                            accepted(commands.continuation.submit(input).await?)
                        }
                        Command::Handoff => {
                            let input =
                                parse_agent_handoff_command_request(&value).map_err(validation)?;
                            body.disable_idle_timeout();
                            context.assert_current()?;
                            let result = commands.handoff.submit_selection(input, signal).await?;
                            Ok(json_response(
                                StatusCode::OK,
                                &HandoffChat {
                                    success: result.success,
                                    chat_id: result.chat_id,
                                    chat: ProjectedChatListEntry(result.chat),
                                },
                            )?)
                        }
                    }
                }
                .await;
                result.or_else(|error: Box<dyn Error>| {
                    command_error_response(command, error.as_ref())
                })
            }
        });
        (path.into(), [(Method::POST, route)].into())
    })
    .collect()
}

fn command_error_response(command: Command, error: &(dyn Error + 'static)) -> RouteResult {
    let error = error
        .downcast_ref::<StartProjectUnavailableError>()
        .map_or(error, |path| &path.validation);
    match command {
        Command::Handoff => command_error_with_control(error),
        _ => command_error(error),
    }
}

#[derive(Serialize)]
struct ForkChat {
    success: bool,
    chat: ProjectedChatListEntry,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HandoffChat {
    success: bool,
    chat_id: ChatId,
    chat: ProjectedChatListEntry,
}

#[derive(Serialize)]
struct AcceptedFork {
    #[serde(flatten)]
    result: AgentTurnAcknowledgement,
    chat: ProjectedChatListEntry,
}

fn accepted(result: ForkRunCommandResponse) -> RouteResult {
    Ok(json_response(
        StatusCode::ACCEPTED,
        &AcceptedFork {
            result: result.accepted,
            chat: ProjectedChatListEntry(result.chat),
        },
    )?)
}

#[cfg(test)]
mod tests {
    use garcon_cases::{CaseError, replay, text};
    use garcon_contract::error_codes::ErrorCode;
    use garcon_execution::{
        command_validation_error::CommandValidationError,
        control_state::empty_stored_chat_execution_control,
        session_commands::CommandExecutionControlError,
    };
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn busy_fork_and_handoff_routes_match_bun() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/fork-handoff-busy"),
            |function, args| {
                if function != "busyCommandResponse" {
                    return Err(CaseError::unhandled(function));
                }
                let (command, code, message) = match text(function, args.first())? {
                    Some("fork-run") => (
                        Command::ForkRun,
                        ErrorCode::SESSION_BUSY,
                        "Another chat turn already owns execution",
                    ),
                    Some("handoff-run") => (
                        Command::Continue,
                        ErrorCode::SESSION_BUSY,
                        "Another chat turn already owns execution",
                    ),
                    Some("agent-handoff") => (
                        Command::Handoff,
                        ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
                        "Agent handoff requires an idle chat with an empty queue.",
                    ),
                    _ => return Err(CaseError::undeliverable("Invalid busy fixture command")),
                };
                let error: Box<dyn Error> = Box::new(CommandExecutionControlError {
                    validation: CommandValidationError::new(code, message, 409, true),
                    control: Box::new(empty_stored_chat_execution_control("fixture-instance")),
                });
                let response = command_error_response(command, error.as_ref()).unwrap();
                let body: Value =
                    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
                Ok(json!({ "status": response.status().as_u16(), "body": body }))
            },
        );
    }
}
