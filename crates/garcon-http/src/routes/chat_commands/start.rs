use std::rc::Rc;

use garcon_base::http_body::MalformedJsonError;
use garcon_contract::chat_command_contracts::{
    PartialChatRelationships, StartChatBody, StartChatCommandRequest,
};
use garcon_execution::start_commands::{StartChatResponse, StartCommands};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionError;
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body},
    route_error::RouteError,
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

pub fn create_chat_start_routes(commands: Rc<StartCommands>) -> RouteMap<Route> {
    let start = Route::new(Default::default(), move |request, mut url, context| {
        let commands = commands.clone();
        async move {
            url.set_path(request.uri().path());
            let result: RouteResult = async {
                let body = read_json_body(request).await?;
                let decoded =
                    match garcon_contract::command_request_validation::request_record(&body) {
                        Ok(_) => typed::<StartChatBody>(&body),
                        Err(error) => Err(validation(error).into()),
                    };
                garcon_js::json::drop_value(body);
                let mut input = StartChatCommandRequest::try_from(decoded?).map_err(validation)?;
                validate_attachments(&mut input.images)?;
                context.assert_current()?;
                let result = commands.submit_start(input.into()).await?;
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
                let location = receipt_location(&url, &result.chat_id, &result.turn_id)?;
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
            match result {
                Ok(reply) => Ok(reply),
                Err(error) if error.is::<MalformedJsonError>() => Err(error),
                Err(error) if error.is::<ModelSelectionError>() => RouteError::envelope(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "VALIDATION_FAILED",
                    error.to_string(),
                    false,
                )
                .into_response(),
                Err(error) => command_error(error),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/start".into(), [(Method::POST, start)].into())])
}
