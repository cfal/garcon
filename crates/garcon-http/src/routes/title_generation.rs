use std::rc::Rc;

use garcon_chats::store::ChatRegistry;
use garcon_contract::{error_codes::ErrorCode, trimmed_string::NonEmptyTrimmedString};
use garcon_execution::title_generator::{
    GenerateChatTitleResult, TitleGenerationError, TitleGenerator,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{is_integer, json::drop_value};
use http::{Method, StatusCode};
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{deserialize_request, json_response, read_json_body},
    route_error::RouteError,
};

pub fn create_title_generation_routes(
    registry: Rc<ChatRegistry>,
    generator: Rc<TitleGenerator>,
) -> RouteMap<Route> {
    title_routes(
        move |chat| registry.get_chat(chat).is_some(),
        async move |chat, message, signal| {
            generator
                .generate_chat_title_from_message(chat, message, Some(signal))
                .await
        },
    )
}

fn title_routes(
    exists: impl Fn(&str) -> bool + 'static,
    generate: impl AsyncFn(
        &str,
        &str,
        &CancellationToken,
    ) -> Result<GenerateChatTitleResult, TitleGenerationError>
    + 'static,
) -> RouteMap<Route> {
    let exists = Rc::new(exists);
    let generate = Rc::new(generate);
    let route = Route::new(Default::default(), move |request, _, context| {
        let exists = exists.clone();
        let generate = generate.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = read_json_body(request).await?;
            let generate_and_save = async move {
                let input = deserialize_request::<TitleGenerationRequest>(
                    &body,
                    ErrorCode::VALIDATION_FAILED.as_str(),
                );
                drop_value(body);
                let input = match input {
                    Ok(input) => input,
                    Err(error) => return Ok(error.response()),
                };
                let chat = input.chat_id.as_str();
                let message = input.message.as_str();
                if !exists(chat) {
                    return Err(DomainError::new(
                        ErrorCode::SESSION_NOT_FOUND,
                        "Session not found",
                        404,
                        false,
                    )
                    .into());
                }
                let title = generate(chat, message, &signal)
                    .await
                    .map_err(|error| error.0)?;
                Ok(json_response(
                    StatusCode::OK,
                    &json!({"success":true,"chatId":title.chat_id,"title":title.title}),
                )?)
            };
            match context.workspace_write(generate_and_save).await {
                Ok(response) => Ok(response),
                Err(error) => RouteError::reported(error).into_response(),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/title/generate".into(),
        [(Method::POST, route)].into(),
    )])
}

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TitleGenerationRequest {
    chat_id: NonEmptyTrimmedString,
    message: NonEmptyTrimmedString,
    #[serde(
        default,
        rename = "messageSeq",
        deserialize_with = "validate_message_sequence"
    )]
    _message_seq: (),
}

fn validate_message_sequence<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    let sequence = Option::<f64>::deserialize(deserializer)?;
    if sequence.is_some_and(|value| !is_integer(value) || value < 0.0) {
        return Err(D::Error::custom("expected a non-negative integer"));
    }
    Ok(())
}
