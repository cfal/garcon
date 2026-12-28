use std::time::Duration;

use garcon_contract::agent_execution::{AgentAuthSource, AgentAuthStatus};
use garcon_interface::resources::ExecutorResult;
use garcon_js::trim;
use serde_json::Value;

use crate::{cli_process, config::CursorConfig};

pub(crate) fn parse_cursor_status(
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
) -> ExecutorResult<AgentAuthStatus> {
    let body = garcon_js::json::parse(if stdout.is_empty() { "{}" } else { stdout })
        .map_err(|_| "Cursor status output is not valid JSON.")?;
    if body.is_null() {
        return Err("null is not an object (evaluating 'body.isAuthenticated')".into());
    }
    let authenticated = body.get("isAuthenticated").and_then(Value::as_bool) == Some(true)
        || body.get("authenticated").and_then(Value::as_bool) == Some(true)
        || body.get("status").and_then(Value::as_str) == Some("authenticated");
    let message = body.get("message").and_then(Value::as_str);
    let label = body
        .get("email")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| authenticated.then_some(message).flatten())
        .unwrap_or_default();
    let detail = (!authenticated).then(|| {
        message.map_or_else(
            || {
                if stderr.is_empty() {
                    let code = exit_code.map_or_else(|| "unknown".into(), |code| code.to_string());
                    format!("Cursor status exited with code {code}")
                } else {
                    trim(stderr).into()
                }
            },
            str::to_owned,
        )
    });
    Ok(AgentAuthStatus {
        authenticated,
        can_reauth: false,
        label: label.into(),
        source: if authenticated {
            AgentAuthSource::Cli
        } else {
            AgentAuthSource::None
        },
        detail,
    })
}

pub async fn get_cursor_auth_status(config: &CursorConfig) -> ExecutorResult<AgentAuthStatus> {
    if config.api_key()?.is_some() {
        return Ok(AgentAuthStatus {
            authenticated: true,
            can_reauth: false,
            label: "CURSOR_API_KEY".into(),
            source: AgentAuthSource::Environment,
            detail: None,
        });
    }
    let result = async {
        cli_process::ensure_binary(config).await?;
        let result = cli_process::output(
            config,
            &["status", "--format", "json"],
            Duration::from_secs(5),
        )
        .await?;
        parse_cursor_status(&result.stdout, &result.stderr, result.exit.ok())
    }
    .await;
    Ok(result.unwrap_or_else(|error| AgentAuthStatus {
        authenticated: false,
        can_reauth: false,
        label: String::new(),
        source: AgentAuthSource::None,
        detail: Some(error.to_string()),
    }))
}
