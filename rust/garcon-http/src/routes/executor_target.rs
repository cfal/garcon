use std::borrow::Cow;

use garcon_base::domain_error::DomainError;
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::{ExecutorId, effective_executor_id, parse_executor_id},
};
use serde_json::Value;
use url::Url;

pub(super) fn requested_executor(url: &Url) -> Result<Option<ExecutorId>, DomainError> {
    let mut values = url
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

pub(super) fn query_value<'a>(url: &'a Url, key: &str) -> Option<Cow<'a, str>> {
    url.query_pairs()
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
    url: &Url,
    registry: &ChatRegistry,
) -> Result<CapturedExecutor, DomainError> {
    let requested = requested_executor(url)?;
    let chat = query_value(url, "chatId").filter(|id| !id.is_empty());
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
