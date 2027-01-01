use std::{error::Error, rc::Rc};

use garcon_contract::{
    chat_command_contracts::{
        ClientChatStartOrigin, PartialChatRelationships, StartChatBody, StartChatCommandRequest,
    },
    script_permissions::ScriptPermissions,
};
use garcon_execution::start_commands::{ChatStartInput, StartChatResponse, StartCommands};
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    route_error::body_read_refusal,
};

use super::{
    attachments::validate_attachments, command_error, receipt_location, typed, validation,
};

#[derive(Serialize)]
struct StartResponse {
    #[serde(flatten)]
    result: StartChatResponse,
    #[serde(flatten)]
    relationships: PartialChatRelationships,
}

fn decode_start_body(body: serde_json::Value) -> Result<StartChatBody, Box<dyn Error>> {
    let decoded = match garcon_contract::command_request_validation::request_record(&body) {
        Ok(_) => typed::<StartChatBody>(&body),
        Err(error) => Err(validation(error).into()),
    };
    garcon_js::json::drop_value(body);
    decoded
}

pub(super) fn decode_start(
    body: serde_json::Value,
) -> Result<StartChatCommandRequest, Box<dyn Error>> {
    Ok(StartChatCommandRequest::try_from(decode_start_body(body)?).map_err(validation)?)
}

fn decode_browser_start(
    body: serde_json::Value,
) -> Result<(StartChatCommandRequest, Option<ScriptPermissions>), Box<dyn Error>> {
    Ok(decode_start_body(body)?
        .into_browser_parts()
        .map_err(validation)?)
}

fn restricted_start_error(mut error: Box<dyn Error>, names: &[String]) -> Box<dyn Error> {
    if let Some(domain) = error.downcast_mut::<super::DomainError>()
        && domain.code == super::ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID
    {
        domain.message = match names {
            [name] => format!("Prompt or script {name} can't be used."),
            _ => "The selected prompts or scripts can't be used.".into(),
        };
    }
    error
}

pub fn create_chat_start_routes(commands: Rc<StartCommands>) -> RouteMap<Route> {
    let start = Route::shared(Default::default(), move |mut request, context| {
        let commands = commands.clone();
        async move {
            let result: RouteResult = async {
                let browser = context.browser_principal().is_some();
                let body = request.read_json_body().await?;
                let (mut input, chat_script_permissions) = if browser {
                    decode_browser_start(body)?
                } else {
                    (decode_start(body)?, None)
                };
                if !browser {
                    input.origin = ClientChatStartOrigin::Cli;
                }
                validate_attachments(&mut input.images)?;
                context.assert_current()?;
                let input = ChatStartInput::from(input);
                let mut result = if browser {
                    commands
                        .submit_browser_start_with_authority(
                            input,
                            chat_script_permissions,
                            context.executor_authority(),
                        )
                        .await?
                } else {
                    let restricted =
                        context.is_forwarded_cli() && !context.cli_has_workspace_read();
                    let names =
                        restricted.then(|| input.ordered_preamble_ids.clone().unwrap_or_default());
                    commands
                        .submit_start_with_authority(input, context.executor_authority())
                        .await
                        .map_err(|error| match names {
                            Some(names) => restricted_start_error(error, &names),
                            None => error,
                        })?
                };
                let relationships = PartialChatRelationships {
                    parent_chat_id: result
                        .chat
                        .as_ref()
                        .and_then(|chat| chat.0.parent_chat_id.clone())
                        .into(),
                    lineage: result
                        .chat
                        .as_ref()
                        .and_then(|chat| chat.0.lineage.clone())
                        .into(),
                };
                if context.is_forwarded_cli() && !context.chat_list_access().transcript_previews {
                    result.chat = None;
                }
                let location =
                    receipt_location(request.addressed_path(), &result.chat_id, &result.turn_id)?;
                let mut reply = json_response(
                    StatusCode::ACCEPTED,
                    &StartResponse {
                        result,
                        relationships,
                    },
                )?;
                reply.headers_mut().insert(http::header::LOCATION, location);
                Ok(reply)
            }
            .await;
            result.or_else(start_failure)
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/start".into(), [(Method::POST, start)].into())])
}

pub(super) fn start_failure(error: Box<dyn Error>) -> RouteResult {
    match body_read_refusal(error.as_ref()) {
        Some(refusal) => Ok(refusal),
        None => command_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restricted_start_reports_only_the_supplied_reference() {
        let error = super::super::DomainError::new(
            super::super::ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
            "Private title and parser details".to_owned(),
            422,
            false,
        );
        let error = restricted_start_error(Box::new(error), &["review".into()]);
        assert_eq!(error.to_string(), "Prompt or script review can't be used.");
    }

    fn body() -> serde_json::Value {
        json!({
            "origin":"interactive",
            "clientRequestId":"request",
            "clientMessageId":"message",
            "chatId":"1783725900000000",
            "agentId":"codex",
            "projectPath":"/work",
            "model":"fixture",
            "agentSettings":{"ownerId":"codex","schemaVersion":1,"values":{}},
            "command":"hello",
            "chatScriptPermissions":"off"
        })
    }

    #[test]
    fn chat_script_permissions_stop_at_the_browser_start_boundary() {
        let (_, permissions) = decode_browser_start(body()).unwrap();
        assert_eq!(permissions, Some(ScriptPermissions::OFF));
        assert!(
            decode_start(body())
                .unwrap_err()
                .to_string()
                .contains("chatScriptPermissions requires a browser start")
        );
    }
}
