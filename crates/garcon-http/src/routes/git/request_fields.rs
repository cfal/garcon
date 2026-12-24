use std::error::Error;

use garcon_base::errors::{ErrorInput, js_string};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, is_executor_id_text},
    git::GitMethod,
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::GIT_MAX_REQUEST_BYTES,
    git_refs::GitRefKind,
    git_request_validation::git_request_fields,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{json::stringify, string_to_number};
use http::StatusCode;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use url::Url;

use crate::{
    http_route_types::RouteResult,
    json_route::{deserialize_request, read_json_body},
    listener::HttpRequest,
    route_error::{RouteError, body_read_refusal},
};

pub(super) struct GitInput {
    pub executor_id: String,
    pub fields: ReadFields,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ReadFields {
    #[serde(deserialize_with = "text")]
    pub project: Option<String>,
    #[serde(deserialize_with = "text")]
    pub file: Option<String>,
    #[serde(rename = "ref", deserialize_with = "text")]
    pub reference: Option<String>,
    pub mode: Value,
    #[serde(deserialize_with = "text")]
    pub selected_file: Option<String>,
    #[serde(deserialize_with = "present")]
    pub query: Option<Value>,
    #[serde(deserialize_with = "present")]
    pub hunk_index: Option<Value>,
    pub sort: Value,
    pub direction: Value,
    pub limit: Value,
    pub context: Value,
    pub body_candidate_count: Value,
    pub selection: Value,
    pub document: Value,
    pub body_fingerprint: Value,
    pub patch_digest: Value,
    pub context_lines: Value,
    pub from: Value,
    pub to: Value,
}

fn text<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Ok(String::deserialize(input)
        .ok()
        .filter(|value| !value.is_empty()))
}

fn present<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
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
            Self::BodyRead(error) => return body_read_refusal(error.as_ref()).ok_or(error),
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
    let fields = serde_json::from_value(input).map_err(|_| invalid_fields(method))?;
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
    allowed_fields(method, input, extra)?;
    if stringify(input).len() > GIT_MAX_REQUEST_BYTES {
        return Err(GitServiceError::new(
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE,
            "Git request is too large. Select fewer paths.",
        )
        .into());
    }
    read_header(input)
}

#[derive(Default, Clone, Copy)]
enum Shape {
    #[default]
    Valid,
    Invalid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitHeader {
    executor_id: Option<String>,
    #[serde(default, deserialize_with = "flag_shape")]
    force: Shape,
    #[serde(default, deserialize_with = "flag_shape")]
    detach: Shape,
    #[serde(default, deserialize_with = "flag_shape")]
    include_untracked: Shape,
    #[serde(default, deserialize_with = "ref_shape")]
    ref_kind: Shape,
}

fn flag_shape<'de, D: Deserializer<'de>>(input: D) -> Result<Shape, D::Error> {
    Ok(match bool::deserialize(input) {
        Ok(_) => Shape::Valid,
        Err(_) => Shape::Invalid,
    })
}

fn ref_shape<'de, D: Deserializer<'de>>(input: D) -> Result<Shape, D::Error> {
    Ok(match GitRefKind::deserialize(input) {
        Ok(_) => Shape::Valid,
        Err(_) => Shape::Invalid,
    })
}

pub(super) fn read_header(input: &Value) -> Result<String, GitInputError> {
    let invalid_target =
        || GitInputError::Failure(DomainError::new_validation("Invalid executor ID").into());
    let header = deserialize_request::<GitHeader>(input, ErrorCode::VALIDATION_FAILED.as_str())
        .map_err(|_| invalid_target())?;
    let executor = header
        .executor_id
        .unwrap_or_else(|| LOCAL_EXECUTOR_ID.to_owned());
    if !is_executor_id_text(&executor) {
        return Err(invalid_target());
    }
    for (key, shape) in [
        ("force", header.force),
        ("detach", header.detach),
        ("includeUntracked", header.include_untracked),
    ] {
        if matches!(shape, Shape::Invalid) {
            return Err(invalid(format!("Invalid {key}")));
        }
    }
    if matches!(header.ref_kind, Shape::Invalid) {
        return Err(invalid("Invalid ref kind"));
    }
    Ok(executor)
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
