use std::{error::Error, rc::Rc};

use garcon_chats::chat_list_projector::ProjectedChatListEntry;
use garcon_contract::{
    chat_command_contracts::{
        AgentHandoffCommandRequest, AgentHandoffCommandResponse, AgentTurnAcknowledgement,
        ForkChatCommandRequest, ForkRunCommandRequest, ForkRunCommandResponse,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    self_handoff_contracts::SelfHandoffRunCommandRequest,
};
use garcon_execution::{
    fork_commands::{ForkCommands, ForkRunOrigin},
    handoff_commands::{FreshSessionRequest, HandoffCommands},
    self_handoff_commands::SelfHandoffCommands,
};
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    route_request::RouteRequest,
};

use super::{command_error, command_error_with_control, validate_attachments};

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
    Status,
    Fresh,
    Handoff,
}

#[derive(serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StatusRequest {
    chat_id: ChatId,
}

enum Input {
    Status(StatusRequest),
    Fresh(FreshSessionRequest),
    Fork(ForkChatCommandRequest),
    ForkRun(Box<ForkRunCommandRequest>),
    Continue(SelfHandoffRunCommandRequest),
    Handoff(AgentHandoffCommandRequest),
}

impl Input {
    async fn read(command: Command, request: &mut RouteRequest) -> Result<Self, Box<dyn Error>> {
        let code = ErrorCode::VALIDATION_FAILED.as_str();
        Ok(match command {
            Command::Fresh => Self::Fresh(request.read_json_request(code).await?),
            Command::Status => Self::Status(request.read_json_request(code).await?),
            Command::Fork => Self::Fork(request.read_json_request(code).await?),
            Command::ForkRun => Self::ForkRun(request.read_json_request(code).await?),
            Command::Continue => Self::Continue(request.read_json_request(code).await?),
            Command::Handoff => Self::Handoff(request.read_json_request(code).await?),
        })
    }
}

fn fork_run_origin(context: &crate::http_route_types::HttpRouteContext) -> ForkRunOrigin {
    if context.is_cli() {
        ForkRunOrigin::Programmatic
    } else {
        ForkRunOrigin::Browser
    }
}

pub fn create_fork_handoff_routes(commands: ForkHandoffRoutes) -> RouteMap<Route> {
    [
        ("/api/v1/chats/native-session-status", Command::Status),
        ("/api/v1/chats/fresh-session", Command::Fresh),
        ("/api/v1/chats/fork", Command::Fork),
        ("/api/v1/chats/fork-run", Command::ForkRun),
        ("/api/v1/chats/handoff-run", Command::Continue),
        ("/api/v1/chats/agent-handoff", Command::Handoff),
    ]
    .into_iter()
    .map(|(path, command)| {
        let commands = commands.clone();
        let route = Route::shared(Default::default(), move |mut request, context| {
            let commands = commands.clone();
            async move {
                let signal = request.cancellation().clone();
                let input = Input::read(command, &mut request).await?;
                let result = async {
                    match input {
                        Input::Fork(input) => {
                            request.disable_idle_timeout();
                            context.assert_current()?;
                            let result = commands
                                .fork
                                .fork_chat_with_authority(
                                    input,
                                    signal,
                                    context.executor_authority(),
                                )
                                .await?;
                            Ok(json_response(
                                StatusCode::OK,
                                &ForkChat {
                                    success: result.success,
                                    chat: ProjectedChatListEntry(result.chat),
                                },
                            )?)
                        }
                        Input::ForkRun(mut input) => {
                            request.disable_idle_timeout();
                            validate_attachments(&mut input.images)?;
                            context.assert_current()?;
                            accepted(
                                commands
                                    .fork
                                    .submit_fork_run_from(
                                        *input,
                                        fork_run_origin(&context),
                                        context.executor_authority(),
                                    )
                                    .await?,
                            )
                        }
                        Input::Continue(mut input) => {
                            validate_attachments(&mut input.images)?;
                            context.assert_current()?;
                            accepted(commands.continuation.submit(input).await?)
                        }
                        Input::Status(input) => {
                            context.assert_current()?;
                            let result = commands
                                .handoff
                                .session_status(input.chat_id, signal)
                                .await?;
                            Ok(json_response(StatusCode::OK, &result)?)
                        }
                        Input::Fresh(input) => {
                            request.disable_idle_timeout();
                            context.assert_current()?;
                            handoff_response(commands.handoff.fresh_session(input, signal).await?)
                        }
                        Input::Handoff(mut input) => {
                            request.disable_idle_timeout();
                            context.assert_current()?;
                            let confirmation = input.permission_confirmation.take();
                            handoff_response(
                                commands
                                    .handoff
                                    .submit_selection(input, signal, confirmation)
                                    .await?,
                            )
                        }
                    }
                }
                .await;
                result.or_else(|error| command_error_response(command, error))
            }
        })
        .workspace_mutation();
        (path.into(), [(Method::POST, route)].into())
    })
    .collect()
}

fn command_error_response(command: Command, error: Box<dyn Error>) -> RouteResult {
    match command {
        Command::Handoff | Command::Fresh => command_error_with_control(error),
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

fn handoff_response(result: AgentHandoffCommandResponse) -> RouteResult {
    Ok(json_response(
        StatusCode::OK,
        &HandoffChat {
            success: result.success,
            chat_id: result.chat_id,
            chat: ProjectedChatListEntry(result.chat),
        },
    )?)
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
    use garcon_interface::{
        domain_error::DomainError,
        errors::{
            AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        },
    };
    use http::Request;
    use serde_json::{Value, json};

    use super::*;
    use crate::{listener::RequestBody, route_request::ForwardedCall};

    pub(super) fn http_read(path: &str, body: Vec<u8>) -> RouteRequest {
        let request = Request::post(path)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                Default::default(),
            ))
            .unwrap();
        let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
        RouteRequest::http(request, url)
    }

    pub(super) fn forwarded_read(path: &str, body: garcon_js::json::Opaque) -> RouteRequest {
        RouteRequest::forwarded(ForwardedCall {
            path: path.into(),
            query: Vec::new(),
            body,
            signal: Default::default(),
        })
    }

    pub(super) fn synthetic_bytes(body: &garcon_js::json::Opaque) -> Vec<u8> {
        if body.is_null() {
            Vec::new()
        } else {
            garcon_js::json::to_vec(body).unwrap()
        }
    }

    #[test]
    fn fork_run_authority_comes_from_transport_even_for_local_principals() {
        use crate::http_route_types::{HttpRouteContext, ServerPrincipal};
        let browser =
            HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 1234).into());
        assert_eq!(fork_run_origin(&browser), ForkRunOrigin::Browser);
        assert_eq!(
            fork_run_origin(&HttpRouteContext::private_cli(None)),
            ForkRunOrigin::Programmatic
        );
        assert_eq!(
            fork_run_origin(&HttpRouteContext::delegated("executor".into(), || Ok(()))),
            ForkRunOrigin::Programmatic
        );
    }

    #[tokio::test]
    async fn browser_handoff_reads_and_validates_the_top_level_confirmation() {
        let path = "/api/v1/chats/agent-handoff";
        let source = json!({
            "agentId": "source", "executorId": "local", "projectPath": "/project",
            "model": "fixture", "apiProviderId": null, "modelEndpointId": null,
            "modelProtocol": null, "providerRevision": null, "permissionMode": "default"
        });
        let mut target = source.clone();
        target["agentId"] = json!("codex");
        target["permissionMode"] = json!("manualBypass");
        let mut body = json!({
            "chatId": "1783725900000001", "clientRequestId": "request",
            "handoff": {
                "expectedAgentOwnershipEpoch": "epoch",
                "target": {"agentId": "codex", "model": "fixture", "permissionMode": "manualBypass"}
            },
            "permissionConfirmation": {
                "operation": "switch", "chatId": "1783725900000001", "requestId": "request",
                "agentOwnershipEpoch": "epoch", "source": source, "target": target
            }
        });
        let mut request = http_read(path, body.to_string().into_bytes());
        let Input::Handoff(input) = Input::read(Command::Handoff, &mut request).await.unwrap()
        else {
            panic!("expected a handoff");
        };
        assert_eq!(
            serde_json::to_value(input.permission_confirmation).unwrap(),
            body["permissionConfirmation"]
        );
        body["permissionConfirmation"]["target"]["permissionMode"] = json!("unknown");
        let mut request = http_read(path, body.to_string().into_bytes());
        assert!(Input::read(Command::Handoff, &mut request).await.is_err());
    }

    #[tokio::test]
    async fn refuses_bodies_that_do_not_fit_before_any_command() {
        for command in [
            Command::Fork,
            Command::ForkRun,
            Command::Continue,
            Command::Handoff,
        ] {
            for body in ["null", "[]", "\"chat\"", "{}"] {
                let forwarded = garcon_js::json::Opaque::parse(body).unwrap();
                for mut request in [
                    http_read("/api/v1/chats/fork", body.as_bytes().to_vec()),
                    forwarded_read("/api/v1/chats/fork", forwarded),
                ] {
                    let refused = Input::read(command, &mut request).await.err().unwrap();
                    let refused = refused
                        .downcast_ref::<crate::json_route::InvalidRequestBody>()
                        .unwrap();
                    let response = refused.response();
                    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
                    let reply: Value =
                        garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
                    assert_eq!(
                        reply["errorCode"],
                        ErrorCode::VALIDATION_FAILED.as_str(),
                        "{body}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn refuses_the_object_form_of_a_model_protocol_before_any_command() {
        async fn read(command: Command, body: &Value) -> Vec<Result<Input, Box<dyn Error>>> {
            let path = "/api/v1/chats/fork-run";
            let mut reads = Vec::new();
            for mut request in [
                http_read(path, body.to_string().into_bytes()),
                forwarded_read(path, garcon_js::json::Opaque::from_ref(body)),
            ] {
                reads.push(Input::read(command, &mut request).await);
            }
            reads
        }

        let mut body = json!({
            "clientRequestId":"request","clientMessageId":"message",
            "sourceChatId":"1783725900000000","chatId":"1783725900000001","command":"go",
            "model":"fixture","modelProtocol":"openai-compatible"
        });
        for command in [Command::ForkRun, Command::Continue] {
            for outcome in read(command, &body).await {
                assert!(outcome.is_ok());
            }
        }
        body["modelProtocol"] = json!({"openai-compatible": null});
        for command in [Command::ForkRun, Command::Continue] {
            for outcome in read(command, &body).await {
                let refused = outcome.err().unwrap();
                let refused = refused
                    .downcast_ref::<crate::json_route::InvalidRequestBody>()
                    .unwrap();
                assert!(!refused.is_unsupported_shape());
                let response = refused.response();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                let reply = response.body().as_ref().unwrap();
                let reply: Value = garcon_js::json::from_slice(reply).unwrap();
                assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
            }
        }
    }

    fn envelope(error: Box<dyn Error>) -> (u16, Value) {
        let response = command_error_response(Command::ForkRun, error).unwrap();
        let body = garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
        (response.status().as_u16(), body)
    }

    #[test]
    fn keeps_command_validation_and_domain_errors_in_the_same_http_envelope() {
        let validation: Box<dyn Error> = Box::new(CommandValidationError::new(
            ErrorCode::SESSION_BUSY,
            "Synthetic conflict",
            409,
            true,
        ));
        let domain: Box<dyn Error> = Box::new(DomainError::new(
            ErrorCode::SESSION_BUSY,
            "Synthetic conflict",
            409,
            true,
        ));
        for error in [validation, domain] {
            assert_eq!(
                envelope(error),
                (
                    409,
                    json!({
                        "success": false,
                        "error": "Synthetic conflict",
                        "errorCode": "SESSION_BUSY",
                        "retryable": true,
                    })
                )
            );
        }
    }

    #[test]
    fn preserves_command_failure_and_retry_policy() {
        let integration = |code, message: &str, retryable| {
            AgentIntegrationError::new(code, message.to_owned(), retryable, None)
        };
        let unknown = AgentDeliveryOutcome::Unknown;
        let cases: Vec<(Box<dyn Error>, u16, Value)> = vec![
            (
                Box::new(integration(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Session changed",
                    true,
                )),
                409,
                json!({ "errorCode": "SESSION_BUSY", "error": "Session changed", "retryable": true }),
            ),
            (
                Box::new(integration(
                    AgentIntegrationErrorCode::UNAVAILABLE,
                    "Catalog unavailable",
                    true,
                )),
                503,
                json!({ "errorCode": "UNAVAILABLE", "error": "Catalog unavailable", "retryable": true }),
            ),
            (
                Box::new(integration(
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Discovery timed out",
                    true,
                )),
                504,
                json!({ "errorCode": "TIMEOUT", "error": "Discovery timed out", "retryable": true }),
            ),
            (
                Box::new(integration(
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Settings not confirmed",
                    false,
                )),
                504,
                json!({ "errorCode": "TIMEOUT", "error": "Settings not confirmed", "retryable": false }),
            ),
            (
                Box::new(AgentCallError::new(unknown, "Dispatch unconfirmed")),
                503,
                json!({ "errorCode": "OUTCOME_UNKNOWN", "error": "Dispatch unconfirmed", "retryable": false }),
            ),
            (
                Box::new(AgentCallError::with_code(
                    unknown,
                    "Dispatch unconfirmed",
                    AgentIntegrationErrorCode::SESSION_BUSY,
                )),
                503,
                json!({ "errorCode": "SESSION_BUSY", "error": "Dispatch unconfirmed", "retryable": false }),
            ),
        ];
        for (error, status, fields) in cases {
            let mut expected = fields;
            expected["success"] = json!(false);
            assert_eq!(envelope(error), (status, expected));
        }
    }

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
                let response = command_error_response(command, error).unwrap();
                let body: Value =
                    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
                Ok(json!({ "status": response.status().as_u16(), "body": body }))
            },
        );
    }
}

#[cfg(test)]
mod request_corpus;
