use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use garcon_js::{trim, utf16};

pub const LOCAL_EXECUTOR_ID: &str = "local";
pub const LOCAL_EXECUTOR_LABEL: &str = "Local";
pub type ExecutorId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutorDirection {
    ExecutorConnects,
    ControllerConnects,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionTarget {
    pub executor_id: ExecutorId,
    pub agent_id: String,
}

pub fn effective_executor_id(value: Option<&str>) -> ExecutorId {
    value.unwrap_or(LOCAL_EXECUTOR_ID).to_owned()
}

static REMOTE_EXECUTOR_ID_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
        .expect("the remote executor ID pattern compiles")
});
static EXECUTOR_SECRET_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$")
        .expect("the executor secret pattern compiles")
});

pub fn is_remote_executor_id(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| REMOTE_EXECUTOR_ID_PATTERN.is_match(text))
}

pub fn is_executor_secret(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| EXECUTOR_SECRET_PATTERN.is_match(text))
}

pub fn is_executor_id(value: &Value) -> bool {
    value.as_str() == Some(LOCAL_EXECUTOR_ID) || is_remote_executor_id(value)
}

pub fn parse_executor_id(value: &Value) -> Option<ExecutorId> {
    if value.is_null() {
        return Some(LOCAL_EXECUTOR_ID.to_owned());
    }
    value
        .as_str()
        .filter(|_| is_executor_id(value))
        .map(str::to_owned)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutorSnapshotAvailability {
    Ready,
    Reconnecting,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorBulkStatus {
    pub availability: ExecutorBulkAvailability,
    pub last_error: Option<ExecutorError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutorBulkAvailability {
    Connecting,
    Ready,
    Reconnecting,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutorKind {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorServices {
    pub files: bool,
    pub git: bool,
    pub gh: bool,
    pub terminals: bool,
    pub directory_creation: bool,
    pub browser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorSnapshot {
    pub id: ExecutorId,
    pub label: String,
    pub kind: ExecutorKind,
    pub enabled: bool,
    pub allow_controller_cli: bool,
    pub allow_executor_management: bool,
    pub direction: Option<ExecutorDirection>,
    pub availability: ExecutorSnapshotAvailability,
    pub bulk: Option<ExecutorBulkStatus>,
    pub instance_id: Option<String>,
    pub project_base_path: Option<String>,
    pub last_error: Option<ExecutorError>,
    pub executor_services: ExecutorServices,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "direction", rename_all = "kebab-case")]
pub enum ExecutorConnectionTarget {
    ExecutorConnects {
        #[serde(
            rename = "advertisedUrl",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        advertised_url: Option<String>,
    },
    ControllerConnects {
        #[serde(rename = "connectionUrl")]
        connection_url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateExecutorRequest {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_executor_management: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_controller_cli: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_tls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_unverified_tls: Option<bool>,
    #[serde(flatten)]
    pub target: ExecutorConnectionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateExecutorRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_executor_management: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_controller_cli: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ExecutorConnectionUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorConnectionUpdate {
    pub direction: ExecutorDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_url: Option<String>,
    pub no_tls: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_unverified_tls: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorConnection {
    pub connection_url: String,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
}

fn has_only_keys(value: &Map<String, Value>, allowed: &[&str]) -> bool {
    value.keys().all(|key| allowed.contains(&key.as_str()))
}

fn is_label(value: &Value) -> bool {
    value.as_str().is_some_and(is_label_text)
}

fn is_label_text(text: &str) -> bool {
    !trim(text).is_empty() && utf16::len(text) <= 100
}

fn is_connection_url(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| !text.is_empty() && utf16::len(text) <= 4096)
}

fn absent_or_boolean(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Bool(_)))
}

fn optional_boolean(object: &Map<String, Value>, key: &str) -> Option<bool> {
    object.get(key).and_then(Value::as_bool)
}

fn optional_text(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn parse_executor_error(value: &Value) -> Option<Option<ExecutorError>> {
    if value.is_null() {
        return Some(None);
    }
    let object = value.as_object()?;
    if !has_only_keys(object, &["code", "message"]) {
        return None;
    }
    Some(Some(ExecutorError {
        code: object.get("code")?.as_str()?.to_owned(),
        message: object.get("message")?.as_str()?.to_owned(),
    }))
}

pub fn parse_create_executor_request(value: &Value) -> Option<CreateExecutorRequest> {
    let object = value.as_object()?;
    let label = object
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| is_label_text(label))?;
    if ![
        "allowExecutorManagement",
        "allowControllerCli",
        "noTls",
        "allowUnverifiedTls",
    ]
    .iter()
    .all(|key| absent_or_boolean(object.get(*key)))
    {
        return None;
    }
    let allow_unverified_tls = object.get("allowUnverifiedTls");
    let direction = object.get("direction");
    let is = |name: &str| direction.and_then(Value::as_str) == Some(name);
    let target = if is("executor-connects")
        && allow_unverified_tls != Some(&Value::Bool(true))
        && object.get("advertisedUrl").is_none_or(is_connection_url)
        && has_only_keys(
            object,
            &[
                "label",
                "direction",
                "advertisedUrl",
                "noTls",
                "allowUnverifiedTls",
                "allowControllerCli",
                "allowExecutorManagement",
            ],
        ) {
        ExecutorConnectionTarget::ExecutorConnects {
            advertised_url: optional_text(object, "advertisedUrl"),
        }
    } else if is("controller-connects")
        && object.get("connectionUrl").is_some_and(is_connection_url)
        && has_only_keys(
            object,
            &[
                "label",
                "direction",
                "connectionUrl",
                "noTls",
                "allowUnverifiedTls",
                "allowControllerCli",
                "allowExecutorManagement",
            ],
        )
    {
        let connection_url = object
            .get("connectionUrl")?
            .as_str()
            .expect("a connection URL is a string");
        ExecutorConnectionTarget::ControllerConnects {
            connection_url: connection_url.to_owned(),
        }
    } else {
        return None;
    };
    Some(CreateExecutorRequest {
        label: trim(label).to_owned(),
        allow_executor_management: optional_boolean(object, "allowExecutorManagement"),
        allow_controller_cli: optional_boolean(object, "allowControllerCli"),
        no_tls: optional_boolean(object, "noTls"),
        allow_unverified_tls: optional_boolean(object, "allowUnverifiedTls"),
        target,
    })
}

pub fn parse_update_executor_request(value: &Value) -> Option<UpdateExecutorRequest> {
    let object = value.as_object()?;
    if object.is_empty()
        || !has_only_keys(
            object,
            &[
                "label",
                "enabled",
                "connection",
                "allowControllerCli",
                "allowExecutorManagement",
            ],
        )
        || !absent_or_boolean(object.get("allowExecutorManagement"))
        || !absent_or_boolean(object.get("allowControllerCli"))
        || !absent_or_boolean(object.get("enabled"))
        || !object.get("label").is_none_or(is_label)
    {
        return None;
    }
    let connection = match object.get("connection") {
        None => None,
        Some(Value::Null) => return None,
        Some(value) => Some(parse_executor_connection_update(value)?),
    };
    Some(UpdateExecutorRequest {
        allow_executor_management: optional_boolean(object, "allowExecutorManagement"),
        label: optional_text(object, "label").map(|label| trim(&label).to_owned()),
        enabled: optional_boolean(object, "enabled"),
        allow_controller_cli: optional_boolean(object, "allowControllerCli"),
        connection,
    })
}

fn parse_executor_connection_update(value: &Value) -> Option<ExecutorConnectionUpdate> {
    let object = value.as_object()?;
    let direction = match object.get("direction")?.as_str()? {
        "executor-connects" => ExecutorDirection::ExecutorConnects,
        "controller-connects" => ExecutorDirection::ControllerConnects,
        _ => return None,
    };
    if !has_only_keys(
        object,
        &["direction", "connectionUrl", "noTls", "allowUnverifiedTls"],
    ) || !absent_or_boolean(object.get("allowUnverifiedTls"))
        || direction == ExecutorDirection::ExecutorConnects
            && object.get("allowUnverifiedTls") == Some(&Value::Bool(true))
        || !object.get("connectionUrl").is_none_or(is_connection_url)
    {
        return None;
    }
    Some(ExecutorConnectionUpdate {
        direction,
        connection_url: optional_text(object, "connectionUrl"),
        no_tls: object.get("noTls")?.as_bool()?,
        allow_unverified_tls: optional_boolean(object, "allowUnverifiedTls"),
    })
}

pub fn parse_executor_snapshot(value: &Value) -> Option<ExecutorSnapshot> {
    let object = value.as_object()?;
    if !has_only_keys(
        object,
        &[
            "id",
            "label",
            "kind",
            "enabled",
            "direction",
            "availability",
            "bulk",
            "instanceId",
            "projectBasePath",
            "lastError",
            "executorServices",
            "allowControllerCli",
            "allowExecutorManagement",
        ],
    ) {
        return None;
    }
    let allow_executor_management = object.get("allowExecutorManagement")?.as_bool()?;
    let allow_controller_cli = object.get("allowControllerCli")?.as_bool()?;
    if !is_executor_id(object.get("id")?) {
        return None;
    }
    let id = object
        .get("id")?
        .as_str()
        .expect("an executor ID is a string")
        .to_owned();
    let label = object
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| is_label_text(label))?;
    let enabled = object.get("enabled")?.as_bool()?;
    let availability = match object.get("availability")?.as_str()? {
        "ready" => ExecutorSnapshotAvailability::Ready,
        "reconnecting" => ExecutorSnapshotAvailability::Reconnecting,
        "offline" => ExecutorSnapshotAvailability::Offline,
        _ => return None,
    };
    let instance_id = match object.get("instanceId")? {
        Value::Null => None,
        Value::String(instance_id) if !instance_id.is_empty() && utf16::len(instance_id) <= 128 => {
            Some(instance_id.clone())
        }
        _ => return None,
    };
    let project_base_path = match object.get("projectBasePath")? {
        Value::Null => None,
        Value::String(path) => Some(path.clone()),
        _ => return None,
    };
    let kind = if id == LOCAL_EXECUTOR_ID {
        if object.get("kind")?.as_str()? != "local"
            || !object.get("direction")?.is_null()
            || !enabled
        {
            return None;
        }
        ExecutorKind::Local
    } else {
        if object.get("kind")?.as_str()? != "remote" {
            return None;
        }
        ExecutorKind::Remote
    };
    let direction = match object.get("direction")? {
        Value::Null if kind == ExecutorKind::Local => None,
        Value::String(direction) if kind == ExecutorKind::Remote => {
            Some(match direction.as_str() {
                "executor-connects" => ExecutorDirection::ExecutorConnects,
                "controller-connects" => ExecutorDirection::ControllerConnects,
                _ => return None,
            })
        }
        _ => return None,
    };
    let services = object.get("executorServices")?.as_object()?;
    if !has_only_keys(
        services,
        &[
            "files",
            "git",
            "gh",
            "terminals",
            "directoryCreation",
            "browser",
        ],
    ) {
        return None;
    }
    let executor_services = ExecutorServices {
        files: services.get("files")?.as_bool()?,
        git: services.get("git")?.as_bool()?,
        gh: services.get("gh")?.as_bool()?,
        terminals: services.get("terminals")?.as_bool()?,
        directory_creation: services.get("directoryCreation")?.as_bool()?,
        browser: services.get("browser")?.as_bool()?,
    };
    let last_error = parse_executor_error(object.get("lastError")?)?;
    let bulk = match (kind, object.get("bulk")?) {
        (ExecutorKind::Local, Value::Null) => None,
        (ExecutorKind::Remote, bulk) => {
            let bulk = bulk.as_object()?;
            if !has_only_keys(bulk, &["availability", "lastError"]) {
                return None;
            }
            let availability = match bulk.get("availability")?.as_str()? {
                "connecting" => ExecutorBulkAvailability::Connecting,
                "ready" => ExecutorBulkAvailability::Ready,
                "reconnecting" => ExecutorBulkAvailability::Reconnecting,
                "offline" => ExecutorBulkAvailability::Offline,
                _ => return None,
            };
            Some(ExecutorBulkStatus {
                availability,
                last_error: parse_executor_error(bulk.get("lastError")?)?,
            })
        }
        _ => return None,
    };
    Some(ExecutorSnapshot {
        id,
        label: label.to_owned(),
        kind,
        enabled,
        allow_controller_cli,
        allow_executor_management,
        direction,
        availability,
        bulk,
        instance_id,
        project_base_path,
        last_error,
        executor_services,
    })
}

pub fn parse_executors(value: &Value) -> Option<Vec<ExecutorSnapshot>> {
    let candidates = value.as_array()?;
    let mut executors: Vec<ExecutorSnapshot> = Vec::with_capacity(candidates.len());
    let mut ids: Vec<String> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let executor = parse_executor_snapshot(candidate)?;
        if ids.contains(&executor.id) {
            return None;
        }
        ids.push(executor.id.clone());
        executors.push(executor);
    }
    Some(executors)
}

pub fn parse_executor_connection(value: &Value) -> Option<ExecutorConnection> {
    let object = value.as_object()?;
    if !object.get("connectionUrl").is_some_and(is_connection_url) {
        return None;
    }
    Some(ExecutorConnection {
        connection_url: object
            .get("connectionUrl")?
            .as_str()
            .expect("a connection URL is a string")
            .to_owned(),
        no_tls: object.get("noTls")?.as_bool()?,
        allow_unverified_tls: object.get("allowUnverifiedTls")?.as_bool()?,
    })
}

#[cfg(test)]
mod tests;
