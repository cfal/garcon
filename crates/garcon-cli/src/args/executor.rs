use garcon_contract::{
    api_providers::is_api_provider_id,
    executors::{
        CreateExecutorRequest, ExecutorConnectionTarget, UpdateExecutorRequest, is_executor_id,
        is_remote_executor_id, parse_create_executor_request, parse_update_executor_request,
    },
};
use garcon_js::{path::native, trim};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

use crate::{
    args::{
        connection_options::CliConnectionOptions,
        parse_options::{OptionValue, ParsedOptions},
        stdin::read_bounded_utf8,
    },
    errors::{CliError, argument_error},
};

pub const EXECUTOR_STRING_OPTIONS: &[&str] = &[
    "direction",
    "connection-url",
    "advertise-url",
    "allow-controller-cli",
    "allow-executor-management",
    "no-tls",
    "allow-unverified-tls",
    "timeout",
];
const EXECUTOR_ACTIONS: &[&str] = &[
    "list",
    "show",
    "providers",
    "enable",
    "disable",
    "delete",
    "create",
    "update",
    "connection",
    "wait",
    "assign-provider",
    "unassign-provider",
];
const CONNECTION_FLAGS: &[&str] = &[
    "direction",
    "connection-url",
    "no-tls",
    "allow-unverified-tls",
];

#[derive(Debug, Serialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ExecutorOperation {
    List,
    Providers,
    Show {
        id: String,
    },
    Enable {
        id: String,
    },
    Disable {
        id: String,
    },
    Delete {
        id: String,
    },
    Connection {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_path: Option<String>,
    },
    Create {
        request: CreateExecutorRequest,
    },
    Update {
        id: String,
        request: UpdateExecutorRequest,
    },
    Wait {
        id: String,
        timeout_ms: u64,
    },
    AssignProvider {
        id: String,
        provider_id: String,
    },
    UnassignProvider {
        id: String,
        provider_id: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "executor", rename_all = "camelCase")]
pub struct ExecutorCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub operation: ExecutorOperation,
    pub json: bool,
    pub reads_connection_from_stdin: bool,
}

pub fn parse_executor_cli_command(
    parsed: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
    cwd: &str,
) -> Result<ExecutorCliCommand, CliError> {
    use ExecutorOperation::*;
    let action = parsed.positionals.get(1).copied().unwrap_or_default();
    let allowed: &[&str] = match action {
        "list" | "show" | "providers" | "enable" | "disable" | "delete" => &[],
        "create" => &[
            "label",
            "advertise-url",
            "allow-controller-cli",
            "allow-executor-management",
            "direction",
            "connection-url",
            "no-tls",
            "allow-unverified-tls",
        ],
        "update" => &[
            "label",
            "allow-controller-cli",
            "allow-executor-management",
            "direction",
            "connection-url",
            "no-tls",
            "allow-unverified-tls",
        ],
        "connection" => &["output"],
        "wait" => &["ready", "timeout"],
        "assign-provider" | "unassign-provider" => &["provider"],
        _ => {
            return Err(argument_error(format!(
                "executor requires one verb: {}",
                EXECUTOR_ACTIONS.join(", ")
            )));
        }
    };
    for key in parsed.values.keys() {
        if !["config-dir", "runtime", "json"].contains(key) && !allowed.contains(key) {
            return Err(argument_error(format!(
                "--{key} cannot be used with executor {action}"
            )));
        }
    }
    let needs_id = !matches!(action, "create" | "list" | "providers");
    if parsed.positionals.len() != if needs_id { 3 } else { 2 } {
        return Err(argument_error(format!(
            "executor {action} {}",
            if needs_id {
                "requires exactly one executor ID"
            } else {
                "takes no executor ID"
            }
        )));
    }
    let allows_local = matches!(
        action,
        "show" | "wait" | "assign-provider" | "unassign-provider"
    );
    let id = parsed
        .positionals
        .get(2)
        .copied()
        .unwrap_or_default()
        .to_owned();
    let id_value = json!(id);
    let valid_id = if allows_local {
        is_executor_id(&id_value)
    } else {
        is_remote_executor_id(&id_value)
    };
    if needs_id && !valid_id {
        return Err(argument_error(format!(
            "executor {action} requires {}a remote executor UUID",
            if allows_local { "local or " } else { "" }
        )));
    }
    let text = |key: &str| -> Result<Option<&str>, CliError> {
        Ok(match parsed.values.get(key) {
            Some(OptionValue::Text(value)) => Some(value),
            Some(OptionValue::Multiple(values)) => match values.as_slice() {
                [value] => Some(*value),
                _ => return Err(argument_error(format!("--{key} may be used only once"))),
            },
            Some(OptionValue::Bool(value)) => Some(if *value { "true" } else { "false" }),
            None => None,
        })
    };
    let boolean = |key: &str| -> Result<Option<bool>, CliError> {
        match text(key)? {
            Some("true") => Ok(Some(true)),
            Some("false") => Ok(Some(false)),
            None => Ok(None),
            _ => Err(argument_error(format!("--{key} requires true or false"))),
        }
    };
    let mut body = serde_json::Map::new();
    let mut insert = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            body.insert(key.into(), value);
        }
    };
    insert(
        "allowControllerCli",
        boolean("allow-controller-cli")?.map(Value::Bool),
    );
    insert(
        "allowExecutorManagement",
        boolean("allow-executor-management")?.map(Value::Bool),
    );
    let operation = match action {
        "create" => {
            let direction = text("direction")?;
            insert("label", text("label")?.map(|value| json!(value)));
            insert("direction", direction.map(|value| json!(value)));
            insert("noTls", boolean("no-tls")?.map(Value::Bool));
            insert(
                "allowUnverifiedTls",
                boolean("allow-unverified-tls")?.map(Value::Bool),
            );
            insert(
                "advertisedUrl",
                text("advertise-url")?.map(|value| json!(value)),
            );
            insert(
                "connectionUrl",
                text("connection-url")?.map(|value| json!(value)),
            );
            let request = parse_create_executor_request(&Value::Object(body)).ok_or_else(|| argument_error("invalid executor creation options; specify label, direction, and its connection address"))?;
            Create { request }
        }
        "update" => {
            let changing_connection = CONNECTION_FLAGS
                .iter()
                .any(|key| parsed.values.contains_key(key));
            if changing_connection && text("connection-url")?.is_none_or(str::is_empty) {
                return Err(argument_error(
                    "connection changes require --connection-url",
                ));
            }
            insert("label", text("label")?.map(|value| json!(value)));
            if changing_connection {
                let mut fields = serde_json::Map::new();
                for (key, value) in [
                    ("direction", text("direction")?.map(|value| json!(value))),
                    (
                        "connectionUrl",
                        text("connection-url")?.map(|value| json!(value)),
                    ),
                    ("noTls", boolean("no-tls")?.map(Value::Bool)),
                    (
                        "allowUnverifiedTls",
                        boolean("allow-unverified-tls")?.map(Value::Bool),
                    ),
                ] {
                    if let Some(value) = value {
                        fields.insert(key.into(), value);
                    }
                }
                insert("connection", Some(Value::Object(fields)));
            }
            let request = parse_update_executor_request(&Value::Object(body)).ok_or_else(|| argument_error("invalid executor update; connection changes require --direction, --connection-url, and --no-tls true|false"))?;
            Update { id, request }
        }
        "connection" => {
            let output = text("output")?;
            if output.is_some_and(|value| trim(value).is_empty() || parsed.flag("json")) {
                return Err(argument_error(
                    "--output must be nonempty and cannot be combined with --json",
                ));
            }
            Connection {
                id,
                output_path: output.map(|path| native::resolve(cwd, &[path])),
            }
        }
        "wait" => {
            let seconds = text("timeout")?.unwrap_or("30");
            let timeout = (!seconds.is_empty()
                && seconds.bytes().all(|byte| byte.is_ascii_digit())
                && parsed.flag("ready"))
            .then(|| seconds.parse::<u64>().ok())
            .flatten()
            .filter(|seconds| (1..=3600).contains(seconds))
            .ok_or_else(|| {
                argument_error("executor wait requires --ready; --timeout must be 1..3600 seconds")
            })?;
            Wait {
                id,
                timeout_ms: timeout * 1000,
            }
        }
        "assign-provider" | "unassign-provider" => {
            let provider_id = text("provider")?
                .filter(|value| is_api_provider_id(&json!(value)))
                .ok_or_else(|| {
                    argument_error("--provider requires an existing provider profile ID")
                })?
                .into();
            if action == "assign-provider" {
                AssignProvider { id, provider_id }
            } else {
                UnassignProvider { id, provider_id }
            }
        }
        "list" => List,
        "providers" => Providers,
        "show" => Show { id },
        "enable" => Enable { id },
        "disable" => Disable { id },
        "delete" => Delete { id },
        _ => {
            return Err(argument_error(format!(
                "executor requires one verb: {}",
                EXECUTOR_ACTIONS.join(", ")
            )));
        }
    };
    Ok(ExecutorCliCommand {
        connection,
        operation,
        json: parsed.flag("json"),
        reads_connection_from_stdin: text("connection-url")? == Some("-"),
    })
}

pub fn apply_executor_connection_stdin(
    command: &mut ExecutorCliCommand,
    input: &str,
) -> Result<(), CliError> {
    let url = trim(input);
    if url.is_empty()
        || url
            .chars()
            .any(|value| trim(value.encode_utf8(&mut [0; 4])).is_empty())
        || url.len() > 4096
        || input.len() > 4098
    {
        return Err(argument_error(
            "connection stdin must be valid UTF-8 containing one URL of at most 4096 bytes",
        ));
    }
    match &mut command.operation {
        ExecutorOperation::Create {
            request:
                CreateExecutorRequest {
                    target: ExecutorConnectionTarget::ControllerConnects { connection_url },
                    ..
                },
        } => *connection_url = url.into(),
        ExecutorOperation::Update {
            request:
                UpdateExecutorRequest {
                    connection: Some(connection),
                    ..
                },
            ..
        } => connection.connection_url = Some(url.into()),
        _ => {
            return Err(argument_error(
                "this command does not accept connection stdin",
            ));
        }
    }
    Ok(())
}

pub async fn read_executor_connection_stdin(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
) -> Result<String, CliError> {
    read_bounded_utf8(
        source,
        signal,
        4098,
        "connection stdin must be valid UTF-8 of at most 4096 bytes plus line ending",
    )
    .await
}
