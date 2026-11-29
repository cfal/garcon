//! Serves title generation from an explicit chat message.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::title_generator::TitleGenerator;
use garcon_js::{is_integer, json::as_number, trim};
use http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

pub fn create_title_generation_routes(
    registry: Rc<ChatRegistry>,
    generator: Rc<TitleGenerator>,
) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, _, _| {
        let registry = registry.clone();
        let generator = generator.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => {
                    return Ok(json_error("Malformed JSON", 400.0, None, None, None)?.map(Some));
                }
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
            };
            let result: RouteResult = async {
                if body.is_null() {
                    return Err("null is not an object (evaluating 'body[field]')".into());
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
                if registry.get_chat(chat).is_none() {
                    return Err(DomainError::new(
                        ErrorCode::SESSION_NOT_FOUND,
                        "Session not found",
                        404,
                        false,
                    )
                    .into());
                }
                let title = generator
                    .generate_chat_title_from_message(chat, message, Some(&signal))
                    .await
                    .map_err(|error| error.0)?;
                Ok(json_response(
                    StatusCode::OK,
                    &json!({"success":true,"chatId":title.chat_id,"title":title.title}),
                )?)
            }
            .await;
            match result {
                Ok(response) => Ok(response),
                Err(error) => Ok(json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    None,
                    None,
                    None,
                )?
                .map(Some)),
            }
        }
    });
    RouteMap::from([(
        "/api/v1/chats/title/generate".into(),
        [(Method::POST, route)].into(),
    )])
}

fn required<'a>(body: &'a Value, field: &str) -> Result<&'a str, DomainError> {
    body[field]
        .as_str()
        .map(trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::new_validation(format!("{field} is required")))
}
