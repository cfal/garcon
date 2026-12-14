use std::borrow::Cow;

use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::{ExecutorId, effective_executor_id, parse_executor_id},
};
use garcon_interface::domain_error::DomainError;
use serde_json::Value;
use url::Url;

use crate::route_request::RouteRequest;

pub(super) trait QuerySource {
    fn query_pairs(&self) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)>;
}

impl QuerySource for Url {
    fn query_pairs(&self) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
        Url::query_pairs(self)
    }
}

impl QuerySource for RouteRequest {
    fn query_pairs(&self) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
        RouteRequest::query_pairs(self)
    }
}

pub(super) fn requested_executor(
    source: &impl QuerySource,
) -> Result<Option<ExecutorId>, DomainError> {
    let mut values = source
        .query_pairs()
        .filter_map(|(key, value)| (key == "executorId").then_some(value));
    let invalid = || DomainError::new_validation("Invalid executor ID");
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(invalid());
    }
    Ok(Some(
        parse_executor_id(&Value::String(value.into_owned())).ok_or_else(invalid)?,
    ))
}

pub(super) fn query_value<'a>(source: &'a impl QuerySource, key: &str) -> Option<Cow<'a, str>> {
    source
        .query_pairs()
        .find_map(|(name, value)| (name == key).then_some(value))
}

pub(super) struct CapturedExecutor {
    pub executor_id: ExecutorId,
    pub chat: Option<CapturedChatProject>,
}

pub(super) struct CapturedChatProject {
    pub chat_id: String,
    pub project_path: String,
}

pub(super) fn capture_executor(
    source: &impl QuerySource,
    registry: &ChatRegistry,
) -> Result<CapturedExecutor, DomainError> {
    let requested = requested_executor(source)?;
    let chat = query_value(source, "chatId").filter(|id| !id.is_empty());
    let Some(chat_id) = chat else {
        return Ok(CapturedExecutor {
            executor_id: effective_executor_id(requested.as_deref()),
            chat: None,
        });
    };
    let chat = registry.get_chat(&chat_id).ok_or_else(|| {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    })?;
    let executor_id = effective_executor_id(chat.executor_id.as_deref());
    if requested.is_some_and(|requested| requested != executor_id) {
        return Err(DomainError::new(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The chat executor changed",
            409,
            false,
        ));
    }
    Ok(CapturedExecutor {
        executor_id,
        chat: Some(CapturedChatProject {
            chat_id: chat_id.into_owned(),
            project_path: chat.project_path,
        }),
    })
}

#[cfg(test)]
mod tests {
    use garcon_js::json::Opaque;
    use http::Request;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{listener::RequestBody, route_request::ForwardedCall};

    const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

    type Selection = (
        Result<Option<ExecutorId>, String>,
        Option<String>,
        Option<String>,
    );

    fn selection(source: &impl QuerySource) -> Selection {
        (
            requested_executor(source).map_err(|error| error.message),
            query_value(source, "apiProviderId").map(Cow::into_owned),
            query_value(source, "chatId").map(Cow::into_owned),
        )
    }

    #[test]
    fn forwarded_and_http_queries_select_the_same_executor_and_values() {
        let cases: [&[[&str; 2]]; 6] = [
            &[],
            &[["executorId", "local"]],
            &[["apiProviderId", "a b+c&d=e"], ["executorId", REMOTE]],
            &[["executorId", "local"], ["executorId", "local"]],
            &[["executorId", "not an executor"]],
            &[
                ["chatId", ""],
                ["apiProviderId", "first"],
                ["apiProviderId", "second"],
            ],
        ];
        for pairs in cases {
            let mut url = Url::parse("http://localhost/api/v1/api-provider-assignments").unwrap();
            if !pairs.is_empty() {
                url.query_pairs_mut()
                    .extend_pairs(pairs.iter().map(|[name, value]| (name, value)));
            }
            let direct = RouteRequest::http(
                Request::put(url.as_str())
                    .body(RequestBody::new(String::new(), CancellationToken::new()))
                    .unwrap(),
                url.clone(),
            );
            let forwarded = RouteRequest::forwarded(ForwardedCall {
                path: url.path().into(),
                query: pairs.iter().map(|pair| pair.map(str::to_owned)).collect(),
                body: Opaque::default(),
                signal: CancellationToken::new(),
            });
            let expected = selection(&url);
            assert_eq!(selection(&direct), expected, "{pairs:?}");
            assert_eq!(selection(&forwarded), expected, "{pairs:?}");
        }
    }
}
