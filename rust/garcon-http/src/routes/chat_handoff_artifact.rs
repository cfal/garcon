//! Authenticated handoff artifact rendering.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError, errors::ErrorInput, http_error::json_error_from_unknown,
};
use garcon_chats::handoff_artifact::HandoffArtifactService;
use garcon_contract::{
    chat_handoff_artifact_contracts::ChatHandoffArtifactRequest,
    chat_id::parse_chat_id,
    handoff_sizing::{HANDOFF_CONTEXT_WINDOW_MAX_TOKENS, HANDOFF_CONTEXT_WINDOW_MIN_TOKENS},
};
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};
use serde_json::Value;
use url::Url;

use crate::{compose_routes::RouteMap, http_route::response, http_route_types::Route};

pub const CHAT_HANDOFF_ARTIFACT_PATH: &str = "/api/v1/chats/handoff-artifact";

pub fn create_chat_handoff_artifact_routes(
    service: &Rc<HandoffArtifactService>,
) -> RouteMap<Route> {
    let service = Rc::clone(service);
    let get = Route::new(Default::default(), move |request, url, _| {
        let service = Rc::clone(&service);
        async move {
            let result = async {
                let query = artifact_query(&url)?;
                service.create(query, request.body().cancellation()).await
            }
            .await;
            let mut reply = match result {
                Ok(body) => {
                    let mut reply = response(StatusCode::OK, Some(body.into()));
                    reply.headers_mut().insert(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/json;charset=utf-8"),
                    );
                    reply
                }
                Err(error) => {
                    json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
                        .map(Some)
                }
            };
            reply
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(reply)
        }
    });
    RouteMap::from([(
        CHAT_HANDOFF_ARTIFACT_PATH.into(),
        [(Method::GET, get)].into(),
    )])
}

fn artifact_query(url: &Url) -> Result<ChatHandoffArtifactRequest, DomainError> {
    let required_parameter = |name: &str| {
        let mut values = url
            .query_pairs()
            .filter_map(|(key, value)| (key == name).then_some(value));
        values
            .next()
            .filter(|value| !value.is_empty())
            .filter(|_| values.next().is_none())
            .ok_or_else(|| {
                DomainError::new_validation(format!(
                    "{name} query parameter is required exactly once"
                ))
            })
    };
    let id = required_parameter("chatId")?;
    let chat_id = parse_chat_id(&Value::String(id.into_owned()))
        .map_err(|error| DomainError::new_validation(error.to_string()))?;
    let tokens = required_parameter("contextWindowTokens")?;
    if !tokens.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DomainError::new_validation(
            "contextWindowTokens must be a base-10 integer",
        ));
    }
    let context_window_tokens = tokens.parse::<u32>().ok().filter(|tokens|
        (HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS).contains(tokens)
    ).ok_or_else(|| DomainError::new_validation(format!(
        "contextWindowTokens must be between {HANDOFF_CONTEXT_WINDOW_MIN_TOKENS} and {HANDOFF_CONTEXT_WINDOW_MAX_TOKENS}"
    )))?;
    Ok(ChatHandoffArtifactRequest {
        chat_id,
        context_window_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_chat_id_before_the_context_window_and_requires_a_single_decimal_integer() {
        let query = |params: &str| {
            artifact_query(
                &Url::parse(&format!(
                    "http://localhost{CHAT_HANDOFF_ARTIFACT_PATH}?{params}"
                ))
                .unwrap(),
            )
        };
        assert_eq!(
            query("chatId=1000000000000001&contextWindowTokens=000001024")
                .unwrap()
                .context_window_tokens,
            1024
        );
        for (params, expected) in [
            (
                "chatId=invalid",
                "Chat ID must be a valid 16-digit Unix-microsecond timestamp",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=1024&contextWindowTokens=2048",
                "contextWindowTokens query parameter is required exactly once",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=1e5",
                "contextWindowTokens must be a base-10 integer",
            ),
            (
                "chatId=1000000000000001&contextWindowTokens=999999999999999999999",
                "contextWindowTokens must be between 1024 and 10000000",
            ),
        ] {
            assert_eq!(query(params).unwrap_err().message, expected);
        }
    }
}
