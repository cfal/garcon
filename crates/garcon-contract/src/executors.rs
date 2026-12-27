use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use garcon_js::{trim, utf16};

use crate::strict_json;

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
    value.as_str().is_some_and(is_remote_executor_id_text)
}

pub fn is_remote_executor_id_text(text: &str) -> bool {
    REMOTE_EXECUTOR_ID_PATTERN.is_match(text)
}

pub fn is_executor_secret(value: &Value) -> bool {
    value.as_str().is_some_and(is_executor_secret_text)
}

pub(crate) fn is_executor_secret_text(text: &str) -> bool {
    EXECUTOR_SECRET_PATTERN.is_match(text)
}

pub fn is_executor_id(value: &Value) -> bool {
    value.as_str().is_some_and(is_executor_id_text)
}

pub fn is_executor_id_text(text: &str) -> bool {
    text == LOCAL_EXECUTOR_ID || is_remote_executor_id_text(text)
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorBulkStatus {
    pub availability: ExecutorBulkAvailability,
    #[serde(deserialize_with = "Deserialize::deserialize")]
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorServices {
    pub files: bool,
    pub git: bool,
    pub gh: bool,
    pub terminals: bool,
    pub directory_creation: bool,
    pub browser: bool,
    pub script_evaluation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ExecutorSnapshotBody")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "direction", rename_all = "kebab-case")]
pub enum ExecutorConnectionTarget {
    ExecutorConnects {
        #[serde(rename = "advertisedUrl", skip_serializing_if = "Option::is_none")]
        advertised_url: Option<String>,
    },
    ControllerConnects {
        #[serde(rename = "connectionUrl")]
        connection_url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "CreateExecutorBody")]
pub struct CreateExecutorRequest {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_executor_management: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_controller_cli: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_tls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_unverified_tls: Option<bool>,
    #[serde(flatten)]
    pub target: ExecutorConnectionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "UpdateExecutorBody")]
pub struct UpdateExecutorRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_executor_management: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_controller_cli: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<ExecutorConnectionUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ExecutorConnectionUpdateBody")]
pub struct ExecutorConnectionUpdate {
    pub direction: ExecutorDirection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_url: Option<String>,
    pub no_tls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_unverified_tls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

const INVALID_LABEL: &str = "label must be non-blank text of at most 100 UTF-16 code units";
const INVALID_CONNECTION_URL: &str =
    "a connection URL must be non-empty text of at most 4096 UTF-16 code units";
const UNVERIFIED_TLS_WITHOUT_DIALING_CONTROLLER: &str =
    "allowUnverifiedTls applies only when the controller connects";
const CONNECTION_URL_WITHOUT_DIALING_CONTROLLER: &str =
    "connectionUrl applies only when the controller connects";
const DIALING_CONTROLLER_WITHOUT_CONNECTION_URL: &str =
    "connectionUrl is required when the controller connects";
const ADVERTISED_URL_WITHOUT_LISTENING_CONTROLLER: &str =
    "advertisedUrl applies only when the executor connects";
const EMPTY_UPDATE: &str = "an executor update must change at least one field";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
struct InvalidExecutorRequest(&'static str);

fn non_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct ExecutorLabel(String);

impl TryFrom<String> for ExecutorLabel {
    type Error = InvalidExecutorRequest;

    fn try_from(text: String) -> Result<Self, InvalidExecutorRequest> {
        if is_label_text(&text) {
            Ok(Self(trim(&text).to_owned()))
        } else {
            Err(InvalidExecutorRequest(INVALID_LABEL))
        }
    }
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct ConnectionUrl(String);

impl TryFrom<String> for ConnectionUrl {
    type Error = InvalidExecutorRequest;

    fn try_from(text: String) -> Result<Self, InvalidExecutorRequest> {
        if is_connection_url_text(&text) {
            Ok(Self(text))
        } else {
            Err(InvalidExecutorRequest(INVALID_CONNECTION_URL))
        }
    }
}

fn refuse_unverified_tls_without_dialing_controller(
    direction: ExecutorDirection,
    allow_unverified_tls: Option<bool>,
) -> Result<(), InvalidExecutorRequest> {
    if direction == ExecutorDirection::ExecutorConnects && allow_unverified_tls == Some(true) {
        return Err(InvalidExecutorRequest(
            UNVERIFIED_TLS_WITHOUT_DIALING_CONTROLLER,
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateExecutorBody {
    label: ExecutorLabel,
    direction: ExecutorDirection,
    #[serde(default, deserialize_with = "non_null")]
    advertised_url: Option<ConnectionUrl>,
    #[serde(default, deserialize_with = "non_null")]
    connection_url: Option<ConnectionUrl>,
    #[serde(default, deserialize_with = "non_null")]
    no_tls: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    allow_unverified_tls: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    allow_controller_cli: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    allow_executor_management: Option<bool>,
}

impl TryFrom<CreateExecutorBody> for CreateExecutorRequest {
    type Error = InvalidExecutorRequest;

    fn try_from(body: CreateExecutorBody) -> Result<Self, InvalidExecutorRequest> {
        refuse_unverified_tls_without_dialing_controller(
            body.direction,
            body.allow_unverified_tls,
        )?;
        let target = match body.direction {
            ExecutorDirection::ExecutorConnects => {
                if body.connection_url.is_some() {
                    return Err(InvalidExecutorRequest(
                        CONNECTION_URL_WITHOUT_DIALING_CONTROLLER,
                    ));
                }
                ExecutorConnectionTarget::ExecutorConnects {
                    advertised_url: body.advertised_url.map(|url| url.0),
                }
            }
            ExecutorDirection::ControllerConnects => {
                let Some(connection_url) = body.connection_url else {
                    return Err(InvalidExecutorRequest(
                        DIALING_CONTROLLER_WITHOUT_CONNECTION_URL,
                    ));
                };
                if body.advertised_url.is_some() {
                    return Err(InvalidExecutorRequest(
                        ADVERTISED_URL_WITHOUT_LISTENING_CONTROLLER,
                    ));
                }
                ExecutorConnectionTarget::ControllerConnects {
                    connection_url: connection_url.0,
                }
            }
        };
        Ok(Self {
            label: body.label.0,
            allow_executor_management: body.allow_executor_management,
            allow_controller_cli: body.allow_controller_cli,
            no_tls: body.no_tls,
            allow_unverified_tls: body.allow_unverified_tls,
            target,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateExecutorBody {
    #[serde(default, deserialize_with = "non_null")]
    label: Option<ExecutorLabel>,
    #[serde(default, deserialize_with = "non_null")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    connection: Option<ExecutorConnectionUpdate>,
    #[serde(default, deserialize_with = "non_null")]
    allow_controller_cli: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    allow_executor_management: Option<bool>,
}

impl TryFrom<UpdateExecutorBody> for UpdateExecutorRequest {
    type Error = InvalidExecutorRequest;

    fn try_from(body: UpdateExecutorBody) -> Result<Self, InvalidExecutorRequest> {
        let request = Self {
            allow_executor_management: body.allow_executor_management,
            label: body.label.map(|label| label.0),
            enabled: body.enabled,
            allow_controller_cli: body.allow_controller_cli,
            connection: body.connection,
        };
        if matches!(
            request,
            Self {
                allow_executor_management: None,
                label: None,
                enabled: None,
                allow_controller_cli: None,
                connection: None,
            }
        ) {
            return Err(InvalidExecutorRequest(EMPTY_UPDATE));
        }
        Ok(request)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExecutorConnectionUpdateBody {
    direction: ExecutorDirection,
    #[serde(default, deserialize_with = "non_null")]
    connection_url: Option<ConnectionUrl>,
    no_tls: bool,
    #[serde(default, deserialize_with = "non_null")]
    allow_unverified_tls: Option<bool>,
    #[serde(default, deserialize_with = "non_null")]
    expected_revision: Option<String>,
}

impl TryFrom<ExecutorConnectionUpdateBody> for ExecutorConnectionUpdate {
    type Error = InvalidExecutorRequest;

    fn try_from(body: ExecutorConnectionUpdateBody) -> Result<Self, InvalidExecutorRequest> {
        refuse_unverified_tls_without_dialing_controller(
            body.direction,
            body.allow_unverified_tls,
        )?;
        Ok(Self {
            direction: body.direction,
            connection_url: body.connection_url.map(|url| url.0),
            no_tls: body.no_tls,
            allow_unverified_tls: body.allow_unverified_tls,
            expected_revision: body.expected_revision,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorConnection {
    #[serde(deserialize_with = "connection_url_text")]
    pub connection_url: String,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
}

fn connection_url_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    ConnectionUrl::deserialize(deserializer).map(|url| url.0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "CreatedExecutorBody")]
pub struct CreatedExecutor {
    pub id: ExecutorId,
    #[serde(flatten)]
    pub connection: ExecutorConnection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserExecutorConnection {
    pub revision: String,
    pub direction: ExecutorDirection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCreatedExecutor {
    pub id: ExecutorId,
    #[serde(flatten)]
    pub connection: BrowserExecutorConnection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedExecutorBody {
    id: ExecutorId,
    connection_url: ConnectionUrl,
    no_tls: bool,
    allow_unverified_tls: bool,
}

impl TryFrom<CreatedExecutorBody> for CreatedExecutor {
    type Error = InvalidExecutorReply;

    fn try_from(body: CreatedExecutorBody) -> Result<Self, InvalidExecutorReply> {
        if !is_remote_executor_id_text(&body.id) {
            return Err(InvalidExecutorReply(INVALID_CREATED_EXECUTOR_ID));
        }
        Ok(Self {
            id: body.id,
            connection: ExecutorConnection {
                connection_url: body.connection_url.0,
                no_tls: body.no_tls,
                allow_unverified_tls: body.allow_unverified_tls,
            },
        })
    }
}

const INVALID_EXECUTOR_ID: &str = "id must be local or a remote executor ID";
const INVALID_CREATED_EXECUTOR_ID: &str = "a created executor must have a remote executor ID";
const INVALID_INSTANCE_ID: &str =
    "instanceId must be null or non-empty text of at most 128 UTF-16 code units";
const INVALID_LOCAL_SNAPSHOT: &str =
    "the Local executor must be enabled and of kind local, with no direction or bulk status";
const INVALID_REMOTE_SNAPSHOT: &str =
    "a remote executor must be of kind remote, with a direction and a bulk status";
const DUPLICATE_EXECUTOR_ID: &str = "an executor ID appears more than once";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidExecutorReply(&'static str);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExecutorSnapshotBody {
    id: ExecutorId,
    label: String,
    kind: ExecutorKind,
    enabled: bool,
    allow_controller_cli: bool,
    allow_executor_management: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    direction: Option<ExecutorDirection>,
    availability: ExecutorSnapshotAvailability,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bulk: Option<ExecutorBulkStatus>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    instance_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    project_base_path: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    last_error: Option<ExecutorError>,
    executor_services: ExecutorServices,
}

impl ExecutorSnapshotBody {
    fn refusal(&self) -> Option<&'static str> {
        if !is_executor_id_text(&self.id) {
            return Some(INVALID_EXECUTOR_ID);
        }
        if !is_label_text(&self.label) {
            return Some(INVALID_LABEL);
        }
        if !self.instance_id.as_deref().is_none_or(is_instance_id_text) {
            return Some(INVALID_INSTANCE_ID);
        }
        if self.id == LOCAL_EXECUTOR_ID {
            let local = self.kind == ExecutorKind::Local
                && self.enabled
                && self.direction.is_none()
                && self.bulk.is_none();
            return (!local).then_some(INVALID_LOCAL_SNAPSHOT);
        }
        let remote =
            self.kind == ExecutorKind::Remote && self.direction.is_some() && self.bulk.is_some();
        (!remote).then_some(INVALID_REMOTE_SNAPSHOT)
    }
}

impl TryFrom<ExecutorSnapshotBody> for ExecutorSnapshot {
    type Error = InvalidExecutorReply;

    fn try_from(body: ExecutorSnapshotBody) -> Result<Self, InvalidExecutorReply> {
        if let Some(refusal) = body.refusal() {
            return Err(InvalidExecutorReply(refusal));
        }
        Ok(Self {
            id: body.id,
            label: body.label,
            kind: body.kind,
            enabled: body.enabled,
            allow_controller_cli: body.allow_controller_cli,
            allow_executor_management: body.allow_executor_management,
            direction: body.direction,
            availability: body.availability,
            bulk: body.bulk,
            instance_id: body.instance_id,
            project_base_path: body.project_base_path,
            last_error: body.last_error,
            executor_services: body.executor_services,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Vec<ExecutorSnapshot>")]
pub struct ExecutorSnapshots(Vec<ExecutorSnapshot>);

impl ExecutorSnapshots {
    pub fn into_vec(self) -> Vec<ExecutorSnapshot> {
        self.0
    }
}

impl TryFrom<Vec<ExecutorSnapshot>> for ExecutorSnapshots {
    type Error = InvalidExecutorReply;

    fn try_from(executors: Vec<ExecutorSnapshot>) -> Result<Self, InvalidExecutorReply> {
        let unique = {
            let mut ids = HashSet::with_capacity(executors.len());
            executors
                .iter()
                .all(|executor| ids.insert(executor.id.as_str()))
        };
        if !unique {
            return Err(InvalidExecutorReply(DUPLICATE_EXECUTOR_ID));
        }
        Ok(Self(executors))
    }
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
    value.as_str().is_some_and(is_connection_url_text)
}

fn is_connection_url_text(text: &str) -> bool {
    !text.is_empty() && utf16::len(text) <= 4096
}

fn is_instance_id_text(text: &str) -> bool {
    !text.is_empty() && utf16::len(text) <= 128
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
        &[
            "direction",
            "connectionUrl",
            "noTls",
            "allowUnverifiedTls",
            "expectedRevision",
        ],
    ) || !absent_or_boolean(object.get("allowUnverifiedTls"))
        || direction == ExecutorDirection::ExecutorConnects
            && object.get("allowUnverifiedTls") == Some(&Value::Bool(true))
        || !object.get("connectionUrl").is_none_or(is_connection_url)
    {
        return None;
    }
    let expected_revision = match object.get("expectedRevision") {
        None => None,
        Some(value) => Some(value.as_str()?.to_owned()),
    };
    Some(ExecutorConnectionUpdate {
        expected_revision,
        direction,
        connection_url: optional_text(object, "connectionUrl"),
        no_tls: object.get("noTls")?.as_bool()?,
        allow_unverified_tls: optional_boolean(object, "allowUnverifiedTls"),
    })
}

pub fn parse_executors(value: &Value) -> Option<Vec<ExecutorSnapshot>> {
    strict_json::decode::<ExecutorSnapshots>(value)
        .ok()
        .map(ExecutorSnapshots::into_vec)
}

#[cfg(test)]
mod tests;
