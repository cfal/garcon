//! Controller identity and context shared by the CLI and its gateway.

use garcon_js::trim;
use serde::Serialize;
use serde_json::Value;

use crate::executors::{ExecutorId, is_executor_id};
use crate::json::JsonObject;

pub const CLI_SERVER_INSTANCE_HEADER: &str = "X-Garcon-Server-Instance";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliContext {
    pub server_instance_id: String,
    pub default_executor_id: ExecutorId,
    pub workspace_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ServerRuntimeContractError(String);

impl ServerRuntimeContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

fn invalid(message: impl Into<String>) -> ServerRuntimeContractError {
    ServerRuntimeContractError::new(message)
}

pub fn parse_cli_context(value: &Value) -> Result<CliContext, ServerRuntimeContractError> {
    let raw = runtime_record(value)?;
    let default_executor_id = raw
        .get("defaultExecutorId")
        .filter(|value| is_executor_id(value))
        .and_then(Value::as_str);
    let workspace_name = match raw.get("workspaceName") {
        Some(Value::Null) => None,
        Some(Value::String(name)) if !name.is_empty() => Some(name.clone()),
        _ => return Err(invalid("invalid CLI context")),
    };
    let default_executor_id = default_executor_id.ok_or_else(|| invalid("invalid CLI context"))?;
    Ok(CliContext {
        server_instance_id: required_string(raw, "serverInstanceId")?.to_owned(),
        default_executor_id: default_executor_id.to_owned(),
        workspace_name,
    })
}

fn runtime_record(value: &Value) -> Result<&JsonObject, ServerRuntimeContractError> {
    value
        .as_object()
        .ok_or_else(|| invalid("runtime payload must be an object"))
}

fn required_string<'a>(
    raw: &'a JsonObject,
    field: &str,
) -> Result<&'a str, ServerRuntimeContractError> {
    raw.get(field)
        .and_then(Value::as_str)
        .map(trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("{field} must be a non-empty string")))
}
