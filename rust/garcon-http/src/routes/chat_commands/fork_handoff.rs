use std::rc::Rc;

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
    session_commands::CommandExecutionControlError,
};
use http::{Method, Request, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::{command_error, control_error, read_body, validate_attachments, validation};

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
                match result {
                    Ok(reply) => Ok(reply),
                    Err(error) => match (
                        command,
                        error.downcast_ref::<CommandExecutionControlError>(),
                    ) {
                        (Command::Handoff, Some(error)) => control_error(
                            &error.validation.message,
                            error.validation.code,
                            error.validation.status,
                            error.validation.retryable,
                            &error.control,
                        ),
                        _ => {
                            if let Some(path) = error.downcast_ref::<StartProjectUnavailableError>()
                            {
                                command_error(&path.validation)
                            } else {
                                command_error(error.as_ref())
                            }
                        }
                    },
                }
            }
        });
        (path.into(), [(Method::POST, route)].into())
    })
    .collect()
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
