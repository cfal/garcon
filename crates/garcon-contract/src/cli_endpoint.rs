//! Context returned only by the native, account-private CLI endpoint.

use serde::Serialize;
use serde_json::Value;

use crate::{
    cli_runtime_paths::RuntimeKind,
    server_runtime::{CliContext, ServerRuntimeContractError, parse_cli_context},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliEndpointContext {
    pub role: RuntimeKind,
    pub endpoint_generation: String,
    #[serde(flatten)]
    pub controller: CliContext,
}

pub fn parse_cli_endpoint_context(
    value: &Value,
) -> Result<CliEndpointContext, ServerRuntimeContractError> {
    let invalid = || ServerRuntimeContractError::new("invalid CLI endpoint context");
    let role = match value.get("role").and_then(Value::as_str) {
        Some("controller") => RuntimeKind::Controller,
        Some("executor") => RuntimeKind::Executor,
        _ => return Err(invalid()),
    };
    let endpoint_generation = value
        .get("endpointGeneration")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid)?
        .to_owned();
    Ok(CliEndpointContext {
        role,
        endpoint_generation,
        controller: parse_cli_context(value)?,
    })
}
