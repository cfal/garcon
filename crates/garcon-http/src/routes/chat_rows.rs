use std::{error::Error, rc::Rc};

use garcon_base::http_body::{fetch_header_value, parse_request_json};
use garcon_chats::chat_row_service::ChatRowService;
use garcon_contract::{
    chat_id::ChatId,
    chat_row_contracts::{
        AddChatRowRequest, AddChatRowResponse, ChatRowTargetResponse, parse_add_chat_row_request,
    },
};
use garcon_interface::domain_error::{AssertAuthority, DomainError, as_domain_error};
use garcon_interface::resources::ExecutorResult;
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
    route_error::RouteError,
    route_request::{RawBody, RouteRequest},
};

pub fn create_chat_row_routes(service: &Rc<ChatRowService>) -> RouteMap<Route> {
    let targets = service.clone();
    let rows = service.clone();
    chat_row_routes(
        async move |chat, signal| targets.target(chat, signal).await,
        async move |input, signal, authority| {
            rows.add_with_authority(input, signal, authority).await
        },
    )
}

fn chat_row_routes(
    target: impl AsyncFn(&str, &CancellationToken) -> ExecutorResult<ChatRowTargetResponse> + 'static,
    add: impl AsyncFn(
        AddChatRowRequest,
        &CancellationToken,
        Option<AssertAuthority>,
    ) -> ExecutorResult<AddChatRowResponse>
    + 'static,
) -> RouteMap<Route> {
    let target = Rc::new(target);
    let get = Route::shared(Default::default(), move |request, _| {
        let target = target.clone();
        async move {
            let result = async {
                let raw_id = request
                    .query_pairs()
                    .find_map(|(key, value)| (key == "chatId").then_some(value))
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        DomainError::new_validation("chatId query parameter is required")
                    })?;
                let chat_id = ChatId::parse_str(&raw_id)
                    .map_err(|error| DomainError::new_validation(error.to_string()))?;
                let response = target(chat_id.as_str(), request.cancellation()).await?;
                Ok(json_response(StatusCode::OK, &response)?)
            }
            .await;
            no_store(result)
        }
    })
    .workspace_mutation();
    let add = Rc::new(add);
    let post = Route::shared(Default::default(), move |mut request, context| {
        #[cfg(feature = "test-support")]
        let admission = garcon_ledger::storage_gate::admission_start();
        let add = add.clone();
        async move {
            let signal = request.cancellation().clone();
            let input = match read_chat_row_request(&mut request).await {
                Ok(input) => input,
                Err(error) if as_domain_error(error.as_ref()).is_some() => {
                    return no_store(Err(error));
                }
                Err(error) => return Err(error),
            };
            #[cfg(feature = "test-support")]
            garcon_ledger::storage_gate::admitted(&input.client_message_id, admission);
            let result = async {
                context.assert_workspace_write()?;
                let response = add(input, &signal, context.executor_authority()).await?;
                Ok(json_response(StatusCode::OK, &response)?)
            }
            .await;
            no_store(result)
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/rows".into(),
        [(Method::GET, get), (Method::POST, post)].into(),
    )])
}

fn no_store(result: RouteResult) -> RouteResult {
    let mut reply = match result {
        Ok(reply) => reply,
        Err(error) => route_failure(error).into_response()?,
    };
    reply
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(reply)
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    RouteError::reported(error)
}

async fn read_chat_row_request(
    request: &mut RouteRequest,
) -> Result<AddChatRowRequest, Box<dyn Error>> {
    match request.raw_body() {
        RawBody::Http(http) => read_http_chat_row_request(http).await,
        RawBody::Forwarded(call) => chat_row_request(&call.read_json_body().await?),
    }
}

async fn read_http_chat_row_request(
    request: &mut HttpRequest,
) -> Result<AddChatRowRequest, Box<dyn Error>> {
    let json = fetch_header_value(request.headers(), &CONTENT_TYPE)
        .is_some_and(|media| media.to_lowercase().contains("application/json"));
    if !json {
        return parse_chat_row_body("");
    }
    let bytes = request
        .body_mut()
        .collect()
        .await
        .map_err(|error| error as Box<dyn Error>)?
        .to_bytes();
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    parse_chat_row_body(&String::from_utf8_lossy(bytes))
}

fn parse_chat_row_body(text: &str) -> Result<AddChatRowRequest, Box<dyn Error>> {
    let value = if text.is_empty() {
        Value::Object(Default::default())
    } else {
        parse_request_json(text)?
    };
    chat_row_request(&value)
}

fn chat_row_request(value: &Value) -> Result<AddChatRowRequest, Box<dyn Error>> {
    Ok(parse_add_chat_row_request(value)
        .map_err(|error| DomainError::new_validation(error.to_string()))?)
}

#[cfg(test)]
mod tests {
    mod routes;
    use super::*;
    use garcon_base::http_body::MalformedJsonError;

    fn body(title: &str, content: &str, extra: &str) -> String {
        format!(
            r#"{{"clientRequestId":"request","clientMessageId":"message",
                "chatId":"1000000000000001","transcriptViewId":"view",
                "presentation":{{"style":"notice"}},"format":"plain","disclosure":"expanded",
                "title":{title},"content":{content}{extra}}}"#
        )
    }

    #[test]
    fn refuses_any_lone_surrogate_before_validation() {
        for (title, content, extra) in [
            (r#""\ud800\nsecond""#, r#""\ufffd""#, ""),
            (r#""\ufffd""#, r#""\udc00""#, ""),
            (r#""\ufffd""#, r#""\ufffd""#, r#","ignored":"\ud800""#),
            (r#""\ud800""#, r#""\ufffd""#, r#","title":"\ufffd""#),
        ] {
            let error = parse_chat_row_body(&body(title, content, extra)).unwrap_err();
            assert_eq!(
                error.downcast_ref::<MalformedJsonError>(),
                Some(&MalformedJsonError::LoneSurrogate)
            );
        }
        let accepted =
            parse_chat_row_body(&body(r#""\ufffd""#, r#""\ufffd\ud83d\ude80""#, "")).unwrap();
        assert_eq!(accepted.title.as_deref(), Some("\u{fffd}"));
        assert_eq!(accepted.content, "\u{fffd}\u{1f680}");
    }
}
