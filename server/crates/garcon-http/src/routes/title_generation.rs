//! Serves title generation from an explicit chat message.

use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_chats::store::ChatRegistry;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::title_generator::{
    GenerateChatTitleResult, TitleGenerationError, TitleGenerator,
};
use garcon_js::{is_integer, json::as_number, trim};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body, unknown_error_response},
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
                if body.is_null() {
                    return Err(DomainError::new_validation("Request body must not be null").into());
                }
                let chat = required(&body, "chatId")?;
                let message = required(&body, "message")?;
                let sequence = &body["messageSeq"];
                if !sequence.is_null()
                    && !as_number(sequence).is_some_and(|value| is_integer(value) && value >= 0.0)
                {
                    return Err(DomainError::new_validation(
                        "messageSeq must be a non-negative integer",
                    )
                    .into());
                }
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
                Err(error) => unknown_error_response(error.as_ref()),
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

fn required<'a>(body: &'a Value, field: &str) -> Result<&'a str, DomainError> {
    body[field]
        .as_str()
        .map(trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::new_validation(format!("{field} is required")))
}
