use std::{error::Error, rc::Rc};

use garcon_contract::chat_command_contracts::{
    ClientChatStartOrigin, PartialChatRelationships, StartChatBody, StartChatCommandRequest,
};
use garcon_execution::start_commands::{StartChatResponse, StartCommands};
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

pub(super) fn decode_start(
    body: serde_json::Value,
) -> Result<StartChatCommandRequest, Box<dyn Error>> {
    let decoded = match garcon_contract::command_request_validation::request_record(&body) {
        Ok(_) => typed::<StartChatBody>(&body),
        Err(error) => Err(validation(error).into()),
    };
    garcon_js::json::drop_value(body);
    Ok(StartChatCommandRequest::try_from(decoded?).map_err(validation)?)
}

pub fn create_chat_start_routes(commands: Rc<StartCommands>) -> RouteMap<Route> {
    let start = Route::shared(Default::default(), move |mut request, context| {
        let commands = commands.clone();
        async move {
            let result: RouteResult = async {
                let mut input = decode_start(request.read_json_body().await?)?;
                if context.browser_principal().is_none() {
                    input.origin = ClientChatStartOrigin::Cli;
                }
                validate_attachments(&mut input.images)?;
                context.assert_current()?;
                let mut result = commands
                    .submit_start_with_authority(input.into(), context.executor_authority())
                    .await?;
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
