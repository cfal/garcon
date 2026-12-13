use std::error::Error;

use garcon_base::{
    domain_error::DomainError,
    errors::{ErrorInput, js_string},
    http_body::MalformedJsonError,
};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::parse_executor_id,
    git::GitMethod,
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::GIT_MAX_REQUEST_BYTES,
    git_refs::is_git_ref_kind,
    git_request_validation::git_request_fields,
};
use garcon_js::{
    json::{is_truthy, stringify},
    string_to_number,
};
use http::StatusCode;
use serde_json::{Map, Value, json};
use url::Url;

use crate::{
    http_route::malformed_json_response, http_route_types::RouteResult, json_route::read_json_body,
    listener::HttpRequest, route_error::RouteError,
};

pub(super) struct GitInput {
    pub executor_id: String,
    pub fields: Map<String, Value>,
}

#[derive(Debug)]
pub(super) enum GitInputError {
    Validation(&'static str),
    Message(String),
    Failure(Box<dyn Error>),
    BodyRead(Box<dyn Error>),
}

impl From<GitServiceError> for GitInputError {
    fn from(error: GitServiceError) -> Self {
        Self::Failure(error.into())
    }
}

impl GitInputError {
    pub(super) fn response(self) -> RouteResult {
        let message = match self {
            Self::BodyRead(error) => {
                return match error.downcast_ref::<MalformedJsonError>() {
                    Some(&malformed) => Ok(malformed_json_response(malformed)),
                    None => Err(error),
                };
            }
            Self::Failure(error) => return super::route_failure(error).into_response(),
            Self::Validation(message) => message.to_owned(),
            Self::Message(message) => message,
        };
        RouteError::envelope(
            StatusCode::BAD_REQUEST,
            ErrorCode::VALIDATION_FAILED.as_str(),
            message,
            false,
        )
        .into_response()
    }
}

pub(super) async fn read_input(
    method: GitMethod,
    query: bool,
    request: HttpRequest,
    url: &Url,
) -> Result<GitInput, GitInputError> {
    let fields = if query {
        let mut fields = Map::new();
        for (key, value) in url.query_pairs() {
            if fields
                .insert(key.to_string(), Value::String(value.into_owned()))
                .is_some()
            {
                return Err(invalid(format!("Duplicate {key}")));
            }
        }
        fields
    } else {
        let body = read_json_body(request)
            .await
            .map_err(GitInputError::BodyRead)?;
        if url.query().is_some_and(|query| !query.is_empty()) {
            return Err(invalid(
                "Git body-routed requests do not accept query parameters",
            ));
        }
        match body {
            Value::Object(fields) => fields,
            _ => return Err(invalid_fields(method)),
        }
    };
    let input = Value::Object(fields);
    let executor_id = validate_fields(method, &input, &[])?;
    let Value::Object(fields) = input else {
        return Err(invalid_fields(method));
    };
    Ok(GitInput {
        executor_id,
        fields,
    })
}

pub(super) fn validate_fields(
    method: GitMethod,
    input: &Value,
    extra: &[&str],
) -> Result<String, GitInputError> {
    let fields = allowed_fields(method, input, extra)?;
    if stringify(input).len() > GIT_MAX_REQUEST_BYTES {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE,
            "Git request is too large. Select fewer paths.",
        )
        .into());
    }
    let executor_id = read_executor_id(fields)?;
    validate_field_shapes(fields)?;
    Ok(executor_id)
}

pub(super) fn validate_field_shapes(fields: &Map<String, Value>) -> Result<(), GitInputError> {
    for key in ["force", "detach", "includeUntracked"] {
        if fields.get(key).is_some_and(|field| !field.is_boolean()) {
            return Err(invalid(format!("Invalid {key}")));
        }
    }
    if fields
        .get("refKind")
        .is_some_and(|field| !is_git_ref_kind(field))
    {
        return Err(invalid("Invalid ref kind"));
    }
    Ok(())
}

pub(super) fn allowed_fields<'a>(
    method: GitMethod,
    input: &'a Value,
    extra: &[&str],
) -> Result<&'a Map<String, Value>, GitInputError> {
    let fields = input.as_object().ok_or_else(|| invalid_fields(method))?;
    if fields.keys().any(|key| {
        !matches!(key.as_str(), "executorId" | "project")
            && !git_request_fields(method).contains(&key.as_str())
            && !extra.contains(&key.as_str())
            && !(method == GitMethod::Checkout && key == "branch")
            && !(method == GitMethod::GetRefs && key == "direction")
    }) {
        return Err(invalid_fields(method));
    }
    Ok(fields)
}

pub(super) fn read_executor_id(fields: &Map<String, Value>) -> Result<String, GitInputError> {
    parse_executor_id(fields.get("executorId").unwrap_or(&Value::Null)).ok_or_else(|| {
        GitInputError::Failure(DomainError::new_validation("Invalid executor ID").into())
    })
}

fn invalid(message: impl Into<String>) -> GitInputError {
    GitServiceError::new(GitServiceErrorCode::GIT_INVALID_INPUT, message).into()
}

fn invalid_fields(method: GitMethod) -> GitInputError {
    invalid(format!("Invalid Git {} request fields", method.as_str()))
}

pub(super) fn number_in_range(value: &Value, default: u32, min: u32, max: u32) -> Option<u32> {
    let number = match value {
        Value::Null => f64::from(default),
        Value::Bool(value) => {
            if *value {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => string_to_number(text),
        Value::Array(_) => string_to_number(&js_string(ErrorInput::Json(value))),
        Value::Object(_) => return None,
    };
    (number.fract() == 0.0 && (f64::from(min)..=f64::from(max)).contains(&number))
        .then_some(number as u32)
}

pub(super) fn worktree_mutation(
    method: GitMethod,
    fields: &Map<String, Value>,
    put: &mut impl FnMut(&str, Value),
) -> Result<(), GitInputError> {
    let text = |key| {
        fields
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    match method {
        GitMethod::CreateWorktree | GitMethod::RemoveWorktree => {
            let path = text("worktreePath").ok_or(GitInputError::Validation(
                "Missing required parameters: project and worktreePath.",
            ))?;
            put("worktreePath", json!(path));
            if method == GitMethod::CreateWorktree {
                for key in ["branch", "newBranch", "baseRef", "detach"] {
                    if let Some(value) = fields.get(key) {
                        put(key, value.clone());
                    }
                }
            } else {
                put(
                    "force",
                    json!(fields.get("force").and_then(Value::as_bool) == Some(true)),
                );
            }
        }
        GitMethod::CommitIndex => {
            let message = text("message").ok_or(GitInputError::Validation(
                "Missing required parameters: project and message.",
            ))?;
            put("message", json!(message));
        }
        GitMethod::StagePaths => {
            let mode = fields.get("mode").filter(|mode| is_truthy(mode));
            let (Some(paths), Some(mode)) = (fields.get("paths"), mode) else {
                return Err(GitInputError::Validation(
                    "Missing required parameters: project, paths, and mode.",
                ));
            };
            let paths = paths
                .as_array()
                .filter(|paths| {
                    !paths.is_empty()
                        && paths
                            .iter()
                            .all(|path| path.as_str().is_some_and(|path| !path.is_empty()))
                })
                .ok_or(GitInputError::Validation(
                    "Invalid paths. Expected a non-empty array of non-empty strings.",
                ))?;
            if !matches!(mode.as_str(), Some("stage" | "unstage")) {
                return Err(GitInputError::Validation(
                    "Invalid mode. Expected one of: stage, unstage.",
                ));
            }
            if paths
                .iter()
                .any(|path| path.as_str().is_some_and(|path| path.contains('\0')))
            {
                return Err(GitInputError::Validation(
                    "Invalid paths. Pathspecs cannot contain NUL bytes.",
                ));
            }
            put("paths", json!(paths));
            put("mode", mode.clone());
        }
        _ => return Err(invalid("Invalid Git route operation")),
    }
    Ok(())
}
