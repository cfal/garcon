use garcon_js::trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::executors::{ExecutorId, is_executor_id_text};
use crate::strict_json;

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContextScope {
    default_executor_id: ExecutorId,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    workspace_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerIdentity {
    server_instance_id: String,
}

pub fn parse_cli_context(value: &Value) -> Result<CliContext, ServerRuntimeContractError> {
    if !value.is_object() {
        return Err(ServerRuntimeContractError::new(
            "runtime payload must be an object",
        ));
    }
    let invalid = || ServerRuntimeContractError::new("invalid CLI context");
    let scope: ContextScope = strict_json::decode(value).map_err(|_| invalid())?;
    if !is_executor_id_text(&scope.default_executor_id)
        || scope.workspace_name.as_deref() == Some("")
    {
        return Err(invalid());
    }
    let server_instance_id = strict_json::decode::<ServerIdentity>(value)
        .ok()
        .map(|identity| trim(&identity.server_instance_id).to_owned())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            ServerRuntimeContractError::new("serverInstanceId must be a non-empty string")
        })?;
    Ok(CliContext {
        server_instance_id,
        default_executor_id: scope.default_executor_id,
        workspace_name: scope.workspace_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requires_nullable_workspace_before_validating_the_server_identity() {
        let mut reply = json!({"defaultExecutorId":"local","serverInstanceId":7});
        assert_eq!(
            parse_cli_context(&reply).unwrap_err().to_string(),
            "invalid CLI context"
        );
        reply["workspaceName"] = Value::Null;
        assert_eq!(
            parse_cli_context(&reply).unwrap_err().to_string(),
            "serverInstanceId must be a non-empty string"
        );
        reply["serverInstanceId"] = json!("  server  ");
        let context = parse_cli_context(&reply).unwrap();
        assert_eq!(context.server_instance_id, "server");
        assert_eq!(context.workspace_name, None);
        reply["workspaceName"] = json!("");
        assert!(parse_cli_context(&reply).is_err());
        reply["workspaceName"] = json!(" ");
        assert_eq!(
            parse_cli_context(&reply).unwrap().workspace_name.as_deref(),
            Some(" ")
        );
    }
}
