use garcon_base::domain_error::DomainError;
use garcon_contract::api_providers::is_api_provider_id;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::executors::{is_executor_id, is_remote_executor_id};
use garcon_contract::script_permissions::{
    CliPermissionKey, CliTargetScope, EffectiveCliPermissions,
};
use garcon_contract::tags::normalize_tags;
use garcon_js::json::{Opaque, as_number, is_truthy, stringify};
use garcon_js::{sort_object_keys, utf16};
use indexmap::IndexMap;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::limits::PRIMARY_SMALL_RPC_BYTES;
use crate::rpc_lane::RpcLane;

pub const CLI_REQUEST_BYTES: usize = 1024 * 1024;
pub const CLI_REPLY_BYTES: usize = 8 * 1024 * 1024;
pub const CLI_SMALL_REPLY_BYTES: usize = 64 * 1024;
pub const CLI_ENVELOPE_BYTES: usize = 1024;

pub fn cli_request_bytes(lane: RpcLane) -> usize {
    match lane {
        RpcLane::Primary => PRIMARY_SMALL_RPC_BYTES,
        RpcLane::Bulk => CLI_REQUEST_BYTES,
    }
}

pub fn cli_reply_bytes(lane: RpcLane) -> usize {
    match lane {
        RpcLane::Primary => PRIMARY_SMALL_RPC_BYTES,
        RpcLane::Bulk => CLI_REPLY_BYTES,
    }
}

pub fn cli_request_too_large(lane: RpcLane) -> DomainError {
    DomainError::new(
        ErrorCode::CLI_REQUEST_TOO_LARGE,
        match lane {
            RpcLane::Primary => "CLI request exceeds 64 KiB",
            RpcLane::Bulk => "CLI request exceeds 1 MiB",
        },
        413,
        false,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CliPool {
    Short,
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPolicy {
    pub mutation: bool,
    pub management: bool,
    #[serde(rename = "timeoutMs")]
    pub timeout_ms: Option<u64>,
    pub pool: CliPool,
    pub lane: RpcLane,
}

const READ: CliPolicy = CliPolicy {
    mutation: false,
    management: false,
    timeout_ms: Some(30_000),
    pool: CliPool::Short,
    lane: RpcLane::Bulk,
};
const WRITE: CliPolicy = CliPolicy {
    mutation: true,
    ..READ
};
const DOCUMENT: CliPolicy = CliPolicy {
    timeout_ms: Some(120_000),
    pool: CliPool::Long,
    ..READ
};
const MAINTENANCE: CliPolicy = CliPolicy {
    timeout_ms: None,
    pool: CliPool::Long,
    ..WRITE
};
const READ_MANAGEMENT: CliPolicy = CliPolicy {
    management: true,
    ..READ
};
const WRITE_MANAGEMENT: CliPolicy = CliPolicy {
    management: true,
    ..WRITE
};
const READ_PRIMARY: CliPolicy = CliPolicy {
    lane: RpcLane::Primary,
    ..READ
};
const WRITE_PRIMARY: CliPolicy = CliPolicy {
    lane: RpcLane::Primary,
    ..WRITE
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliTargetCheck {
    ScopedPage,
    Targeted,
    Workspace,
    Unscoped,
}

pub fn cli_target_check(operation: CliOperation) -> CliTargetCheck {
    use CliTargetCheck::*;
    match operation.as_str() {
        "POST /api/v1/chats/catalog" | "POST /api/v1/chats/search-page" => ScopedPage,
        "GET /api/v1/models"
        | "GET /api/v1/chats/messages"
        | "POST /api/v1/chats/read-window"
        | "GET /api/v1/chats/snapshot"
        | "GET /api/v1/chats/turn-receipt"
        | "GET /api/v1/chats/export"
        | "GET /api/v1/chats/handoff-artifact"
        | "POST /api/v1/chats/lookup-native-session"
        | "POST /api/v1/chats/start"
        | "POST /api/v1/chats/run"
        | "POST /api/v1/chats/fork"
        | "POST /api/v1/chats/fork-run"
        | "POST /api/v1/chats/steer"
        | "POST /api/v1/chats/stop"
        | "POST /api/v1/chats/permissions/decision"
        | "GET /api/v1/chats/rows"
        | "POST /api/v1/chats/rows"
        | "PUT /api/v1/app/session-name"
        | "PUT /api/v1/chats/pin"
        | "PUT /api/v1/chats/archive"
        | "GET /api/v1/chats/tags"
        | "PUT /api/v1/chats/tags"
        | "PUT /api/v1/chats/parent"
        | "POST /api/v1/tickets/project-default" => Targeted,
        "GET /api/v1/chats"
        | "POST /api/v1/chats/search"
        | "GET /api/v1/chats/search/status"
        | "GET /api/v1/preambles"
        | "GET /api/v1/scheduled-prompts"
        | "POST /api/v1/scheduled-prompts"
        | "PUT /api/v1/scheduled-prompts"
        | "DELETE /api/v1/scheduled-prompts"
        | "PUT /api/v1/scheduled-prompts/enabled" => Workspace,
        _ => Unscoped,
    }
}

pub fn assert_cli_grants(
    request: &CliHttpRequest,
    permissions: &EffectiveCliPermissions,
) -> Result<(), DomainError> {
    use CliPermissionKey::*;
    let operation = request.operation.as_str();
    let body = request.body.as_value();
    let required: &[CliPermissionKey] = match operation {
        "GET /api/v1/chats" => &[ChatMetadata, Transcripts, WorkspaceRead],
        "POST /api/v1/chats/catalog" => &[ChatMetadata],
        "POST /api/v1/chats/search-page" => &[ChatMetadata, Transcripts],
        "GET /api/v1/chats/snapshot" => &[ChatMetadata, Transcripts],
        "GET /api/v1/chats/rows"
        | "GET /api/v1/chats/messages"
        | "POST /api/v1/chats/read-window"
        | "GET /api/v1/chats/export"
        | "GET /api/v1/chats/handoff-artifact" => &[Transcripts],
        "POST /api/v1/chats/search" | "GET /api/v1/chats/search/status" => {
            &[Transcripts, WorkspaceRead]
        }
        "GET /api/v1/executors"
        | "GET /api/v1/models"
        | "GET /api/v1/app/settings"
        | "POST /api/v1/chats/lookup-native-session" => &[ChatMetadata],
        "GET /api/v1/preambles" => &[ChatMetadata, WorkspaceRead],
        "PUT /api/v1/app/session-name"
        | "PUT /api/v1/chats/pin"
        | "PUT /api/v1/chats/archive"
        | "GET /api/v1/chats/tags"
        | "PUT /api/v1/chats/tags"
        | "PUT /api/v1/chats/parent" => &[ChatMetadata, Maintenance],
        "GET /api/v1/chats/turn-receipt"
        | "POST /api/v1/chats/steer"
        | "POST /api/v1/chats/stop" => &[Control],
        "POST /api/v1/chats/permissions/decision" => &[ProviderPermissions],
        "POST /api/v1/chats/start" | "POST /api/v1/chats/run" => {
            if body.get("handoff").is_some_and(is_truthy) {
                &[Execution, Transcripts]
            } else {
                &[Execution]
            }
        }
        "POST /api/v1/chats/fork" | "POST /api/v1/chats/fork-run" => &[Execution, Transcripts],
        "POST /api/v1/chats/rows" => &[Control, Transcripts],
        "GET /api/v1/tickets/bootstrap"
        | "GET /api/v1/tickets"
        | "GET /api/v1/tickets/detail"
        | "GET /api/v1/tickets/history"
        | "POST /api/v1/tickets/project-default" => &[ReadTickets],
        "POST /api/v1/tickets/mutate" => &[ReadTickets, WriteTickets],
        "GET /api/v1/scheduled-prompts" => &[ReadSchedules, WorkspaceRead, Transcripts],
        "POST /api/v1/scheduled-prompts"
        | "PUT /api/v1/scheduled-prompts"
        | "DELETE /api/v1/scheduled-prompts"
        | "PUT /api/v1/scheduled-prompts/enabled" => &[
            ReadSchedules,
            WriteSchedules,
            WorkspaceRead,
            Transcripts,
            Execution,
        ],
        "POST /api/v1/chats/search/rebuild" | "PUT /api/v1/app/settings" => &[Maintenance],
        "POST /api/v1/executors"
        | "PATCH /api/v1/executors/:executorId"
        | "DELETE /api/v1/executors/:executorId"
        | "GET /api/v1/executors/:executorId/connection"
        | "GET /api/v1/api-provider-assignments"
        | "PUT /api/v1/api-provider-assignments"
        | "DELETE /api/v1/api-provider-assignments" => {
            if permissions.allows_management {
                return Ok(());
            }
            return Err(denied(
                "Executor management is not enabled for this executor",
            ));
        }
        _ => return Err(denied("CLI operation is not classified")),
    };
    if !required.iter().all(|key| permissions.allows(*key)) {
        return Err(denied(
            "The executor's CLI grants do not allow this operation",
        ));
    }
    if operation == "POST /api/v1/chats/start" && body["origin"] != "cli" {
        return Err(denied("Forwarded chat starts must have CLI origin"));
    }
    if operation == "POST /api/v1/chats/run" {
        if body["tagsToAdd"]
            .as_array()
            .is_some_and(|tags| !normalize_tags(tags).is_empty())
            && !(permissions.allows(ChatMetadata) && permissions.allows(Maintenance))
        {
            return Err(denied(
                "Changing chat tags requires chat metadata and maintenance grants",
            ));
        }
    }
    if matches!(
        operation,
        "POST /api/v1/chats/run" | "POST /api/v1/chats/steer"
    ) && !body["questionReply"].is_null()
    {
        return Err(denied(
            "Structured question replies are not available through forwarded CLI",
        ));
    }
    if operation == "POST /api/v1/chats/steer" && body["whenTurnUnavailable"] == "queue" {
        return Err(denied("Forwarded CLI steering cannot queue input"));
    }
    match cli_target_check(request.operation) {
        CliTargetCheck::Workspace
            if permissions.scope != CliTargetScope::AllExecutors
                || !permissions.allows(WorkspaceRead) =>
        {
            Err(denied("This CLI operation requires workspace-wide access"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod grants_tests {
    use garcon_contract::script_permissions::{CliDefaults, CliPermissions};
    use serde_json::json;

    use super::*;

    fn request(operation: &str, body: Value) -> CliHttpRequest {
        let mut http = json!({ "operation": operation, "body": body, "query": [] });
        if operation.contains(":executorId") {
            http["executorId"] = json!("11111111-1111-4111-8111-111111111111");
        }
        if operation == "GET /api/v1/models" {
            http["query"] = json!([["executorId", "local"]]);
        }
        if operation == "PUT /api/v1/api-provider-assignments"
            || operation == "DELETE /api/v1/api-provider-assignments"
        {
            http["query"] = json!([
                ["executorId", "local"],
                ["apiProviderId", "aaaa1111-1111-4111-8111-111111111111"]
            ]);
        }
        parse_controller_cli_request(
            &json!({ "expectedServerInstanceId": "synthetic", "http": http }),
        )
        .unwrap()
        .http
    }

    #[test]
    fn full_classifies_every_registered_route_and_does_not_grant_management() {
        let full = CliPermissions::from_legacy(true).resolve(&CliDefaults::default(), false);
        let management = CliPermissions::from_legacy(true).resolve(&CliDefaults::default(), true);
        for (operation, policy) in CLI_OPERATIONS {
            let body = match *operation {
                "PUT /api/v1/app/settings" => {
                    json!({"features":{"transcriptSearch":{"enabled":true}}})
                }
                "POST /api/v1/chats/start" => json!({"executorId":"local","origin":"cli"}),
                "POST /api/v1/chats/run" => {
                    json!({"permissionFallbackPolicy":"require-explicit-bypass"})
                }
                "POST /api/v1/chats/lookup-native-session"
                | "POST /api/v1/tickets/project-default" => json!({"executorId":"local"}),
                operation if operation.starts_with("POST /api/v1/chats/") => json!({}),
                _ => Value::Null,
            };
            let request = request(operation, body);
            assert!(
                assert_cli_grants(&request, &management).is_ok(),
                "{operation}"
            );
            assert_eq!(
                assert_cli_grants(&request, &full).is_err(),
                policy.management,
                "{operation}"
            );
        }
    }

    #[test]
    fn scoped_metadata_cannot_read_transcripts_or_use_legacy_unbounded_reads() {
        let permissions: CliPermissions = serde_json::from_value(json!({
            "mode":"custom", "rules":{"chat_metadata":"allow"}, "scope":"this-executor"
        }))
        .unwrap();
        let effective = permissions.resolve(&CliDefaults::default(), false);
        assert!(
            assert_cli_grants(
                &request("POST /api/v1/chats/catalog", json!({})),
                &effective
            )
            .is_ok()
        );
        for operation in [
            "GET /api/v1/chats",
            "GET /api/v1/chats/snapshot",
            "POST /api/v1/chats/search-page",
            "POST /api/v1/chats/read-window",
        ] {
            let body = if operation.starts_with("POST ") {
                json!({})
            } else {
                Value::Null
            };
            assert_eq!(
                assert_cli_grants(&request(operation, body), &effective)
                    .unwrap_err()
                    .code,
                ErrorCode::CLI_ACCESS_DENIED
            );
        }
    }

    #[test]
    fn execution_does_not_imply_handoff_or_schedule_authority() {
        let permissions: CliPermissions = serde_json::from_value(json!({
            "mode":"custom", "rules":{"execution":"allow","write_schedules":"allow","read_schedules":"allow"}, "scope":"all-executors"
        })).unwrap();
        let effective = permissions.resolve(&CliDefaults::default(), false);
        assert!(
            assert_cli_grants(
                &request(
                    "POST /api/v1/chats/run",
                    json!({
                        "permissionFallbackPolicy":"require-explicit-bypass"
                    })
                ),
                &effective
            )
            .is_ok()
        );
        assert!(
            assert_cli_grants(
                &request(
                    "POST /api/v1/chats/run",
                    json!({"handoff":{"target":{"executorId":"local"}},
                        "permissionFallbackPolicy":"require-explicit-bypass"})
                ),
                &effective
            )
            .is_err()
        );
        assert!(
            assert_cli_grants(
                &request(
                    "POST /api/v1/scheduled-prompts",
                    json!({"scheduledPrompt":{"target":{"type":"new-chat","executorId":"local"}}})
                ),
                &effective
            )
            .is_err()
        );
    }

    #[test]
    fn forwarded_chat_commands_enforce_nested_effects() {
        let policy: CliPermissions = serde_json::from_value(json!({
            "mode":"custom", "rules":{"execution":"allow", "control":"allow", "chat_metadata":"allow"}
        })).unwrap();
        let partial = policy.resolve(&CliDefaults::default(), false);
        let full = CliPermissions::from_legacy(true).resolve(&CliDefaults::default(), false);
        let start = "POST /api/v1/chats/start";
        let run = "POST /api/v1/chats/run";
        for (operation, body) in [
            (start, json!({"executorId":"local","origin":"interactive"})),
            (
                run,
                json!({"permissionFallbackPolicy":"require-explicit-bypass","questionReply":{}}),
            ),
            ("POST /api/v1/chats/steer", json!({"questionReply":{}})),
        ] {
            assert_eq!(
                assert_cli_grants(&request(operation, body), &full)
                    .unwrap_err()
                    .code,
                ErrorCode::CLI_ACCESS_DENIED,
                "{operation}"
            );
        }
        let tagged = request(
            run,
            json!({"permissionFallbackPolicy":"require-explicit-bypass","tagsToAdd":["Review"]}),
        );
        assert_eq!(
            assert_cli_grants(&tagged, &partial).unwrap_err().code,
            ErrorCode::CLI_ACCESS_DENIED
        );
        assert!(assert_cli_grants(&tagged, &full).is_ok());
        assert!(
            assert_cli_grants(
                &request(
                    run,
                    json!({"permissionFallbackPolicy":"require-explicit-bypass","tagsToAdd":[""]})
                ),
                &partial
            )
            .is_ok()
        );
        assert!(
            assert_cli_grants(
                &request(start, json!({"executorId":"local","origin":"cli"})),
                &partial
            )
            .is_ok()
        );
        assert_eq!(
            assert_cli_grants(&request("GET /api/v1/preambles", Value::Null), &partial)
                .unwrap_err()
                .code,
            ErrorCode::CLI_ACCESS_DENIED
        );
    }

    #[test]
    fn forwarded_steer_requires_control_and_never_allows_queue_fallback() {
        let policy: CliPermissions = serde_json::from_value(json!({
            "mode":"custom", "rules":{"control":"allow", "execution":"deny"}
        }))
        .unwrap();
        let control = policy.resolve(&CliDefaults::default(), false);
        let full = CliPermissions::from_legacy(true).resolve(&CliDefaults::default(), false);
        let steer = "POST /api/v1/chats/steer";
        for permissions in [&control, &full] {
            for body in [json!({}), json!({"whenTurnUnavailable":"reject"})] {
                assert!(assert_cli_grants(&request(steer, body), permissions).is_ok());
            }
            let error = assert_cli_grants(
                &request(steer, json!({"whenTurnUnavailable":"queue"})),
                permissions,
            )
            .unwrap_err();
            assert_eq!(
                (error.status, error.code),
                (403, ErrorCode::CLI_ACCESS_DENIED)
            );
        }
        let off = CliPermissions::from_legacy(false).resolve(&CliDefaults::default(), false);
        assert_eq!(
            assert_cli_grants(&request(steer, json!({})), &off)
                .unwrap_err()
                .code,
            ErrorCode::CLI_ACCESS_DENIED
        );
    }

    #[test]
    fn metadata_reads_do_not_allow_writing_chat_metadata_or_parentage() {
        let policy: CliPermissions = serde_json::from_value(json!({
            "mode":"custom", "rules":{"chat_metadata":"allow","transcripts":"allow"},
        }))
        .unwrap();
        let reads = policy.resolve(&CliDefaults::default(), false);
        let editable = CliPermissions::from_legacy(true).resolve(&CliDefaults::default(), false);
        for operation in [
            "PUT /api/v1/app/session-name",
            "PUT /api/v1/chats/pin",
            "PUT /api/v1/chats/archive",
            "GET /api/v1/chats/tags",
            "PUT /api/v1/chats/tags",
            "PUT /api/v1/chats/parent",
        ] {
            let body = if operation.starts_with("GET ") {
                Value::Null
            } else {
                json!({"chatId":"1787000000000001"})
            };
            let request = request(operation, body);
            assert_eq!(
                cli_target_check(request.operation),
                CliTargetCheck::Targeted
            );
            assert_eq!(
                assert_cli_grants(&request, &reads).unwrap_err().code,
                ErrorCode::CLI_ACCESS_DENIED,
                "{operation}",
            );
            assert!(
                assert_cli_grants(&request, &editable).is_ok(),
                "{operation}"
            );
        }
    }
}

pub const CLI_OPERATIONS: &[(&str, CliPolicy)] = &[
    ("GET /api/v1/scheduled-prompts", READ),
    ("POST /api/v1/scheduled-prompts", WRITE),
    ("PUT /api/v1/scheduled-prompts", WRITE),
    ("DELETE /api/v1/scheduled-prompts", WRITE),
    ("PUT /api/v1/scheduled-prompts/enabled", WRITE),
    ("GET /api/v1/executors", READ),
    ("POST /api/v1/executors", WRITE_MANAGEMENT),
    ("PATCH /api/v1/executors/:executorId", WRITE_MANAGEMENT),
    ("DELETE /api/v1/executors/:executorId", WRITE_MANAGEMENT),
    (
        "GET /api/v1/executors/:executorId/connection",
        READ_MANAGEMENT,
    ),
    ("GET /api/v1/api-provider-assignments", READ_MANAGEMENT),
    ("PUT /api/v1/api-provider-assignments", WRITE_MANAGEMENT),
    ("DELETE /api/v1/api-provider-assignments", WRITE_MANAGEMENT),
    ("GET /api/v1/models", READ),
    ("GET /api/v1/app/settings", READ),
    ("GET /api/v1/preambles", READ),
    ("GET /api/v1/chats", READ),
    ("POST /api/v1/chats/catalog", READ),
    ("GET /api/v1/chats/messages", READ),
    ("POST /api/v1/chats/read-window", READ),
    ("GET /api/v1/chats/snapshot", READ),
    ("GET /api/v1/chats/turn-receipt", READ_PRIMARY),
    ("GET /api/v1/chats/export", DOCUMENT),
    ("GET /api/v1/chats/handoff-artifact", DOCUMENT),
    ("POST /api/v1/chats/lookup-native-session", READ),
    ("POST /api/v1/chats/search", READ),
    ("POST /api/v1/chats/search-page", READ),
    ("GET /api/v1/chats/search/status", READ),
    ("POST /api/v1/chats/search/rebuild", MAINTENANCE),
    ("PUT /api/v1/app/settings", MAINTENANCE),
    ("POST /api/v1/chats/start", WRITE),
    ("POST /api/v1/chats/run", WRITE),
    ("POST /api/v1/chats/fork", MAINTENANCE),
    ("POST /api/v1/chats/fork-run", MAINTENANCE),
    ("POST /api/v1/chats/steer", WRITE),
    ("POST /api/v1/chats/stop", WRITE_PRIMARY),
    ("POST /api/v1/chats/permissions/decision", WRITE_PRIMARY),
    ("GET /api/v1/chats/rows", READ),
    ("POST /api/v1/chats/rows", WRITE),
    ("PUT /api/v1/app/session-name", WRITE),
    ("PUT /api/v1/chats/pin", WRITE),
    ("PUT /api/v1/chats/archive", WRITE),
    ("GET /api/v1/chats/tags", READ),
    ("PUT /api/v1/chats/tags", WRITE),
    ("PUT /api/v1/chats/parent", WRITE),
    ("GET /api/v1/tickets/bootstrap", READ),
    ("GET /api/v1/tickets", READ),
    ("GET /api/v1/tickets/detail", READ),
    ("GET /api/v1/tickets/history", READ),
    ("POST /api/v1/tickets/project-default", READ),
    ("POST /api/v1/tickets/mutate", WRITE),
];

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct CliOperation(&'static str, CliPolicy);

impl CliOperation {
    pub fn parse(key: &str) -> Option<Self> {
        CLI_OPERATIONS
            .iter()
            .find(|(name, _)| key == *name)
            .map(|(name, policy)| Self(name, *policy))
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }

    pub fn policy(self) -> CliPolicy {
        self.1
    }
}

impl Serialize for CliOperation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CliHttpRequest {
    pub operation: CliOperation,
    pub executor_id: Option<String>,
    pub query: Vec<[String; 2]>,
    pub body: Opaque,
    wire_order: Vec<HttpRequestField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpRequestField {
    Operation,
    ExecutorId,
    Query,
    Body,
}

impl Serialize for CliHttpRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for field in &self.wire_order {
            match field {
                HttpRequestField::Operation => map.serialize_entry("operation", &self.operation)?,
                HttpRequestField::ExecutorId => {
                    if let Some(id) = &self.executor_id {
                        map.serialize_entry("executorId", id)?;
                    }
                }
                HttpRequestField::Query => map.serialize_entry("query", &self.query)?,
                HttpRequestField::Body => map.serialize_entry("body", &self.body)?,
            }
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControllerCliRequest {
    pub expected_server_instance_id: String,
    pub http: CliHttpRequest,
    http_first: bool,
}

impl Serialize for ControllerCliRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        if self.http_first {
            map.serialize_entry("http", &self.http)?;
        }
        map.serialize_entry(
            "expectedServerInstanceId",
            &self.expected_server_instance_id,
        )?;
        if !self.http_first {
            map.serialize_entry("http", &self.http)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CliHttpResponse {
    pub status: u16,
    pub body: Opaque,
    pub retry_after: Option<String>,
    pub extra: IndexMap<String, Opaque>,
    wire_order: Vec<String>,
}

impl Serialize for CliHttpResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for key in &self.wire_order {
            match key.as_str() {
                "status" => map.serialize_entry(key, &self.status)?,
                "body" => map.serialize_entry(key, &self.body)?,
                "retryAfter" => {
                    if let Some(value) = &self.retry_after {
                        map.serialize_entry(key, value)?;
                    }
                }
                _ => {
                    if let Some(value) = self.extra.get(key) {
                        map.serialize_entry(key, value)?;
                    }
                }
            }
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliRoute {
    pub operation: CliOperation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
}

pub fn cli_operation(method: &str, pathname: &str) -> Result<CliOperation, DomainError> {
    CliOperation::parse(&format!("{method} {pathname}"))
        .ok_or_else(|| denied("This operation is not available through the CLI gateway"))
}

pub fn cli_route(method: &str, pathname: &str) -> Result<CliRoute, DomainError> {
    if let Some(path) = pathname.strip_prefix("/api/v1/executors/") {
        let (id, template) = match path.strip_suffix("/connection") {
            Some(id) => (id, "/api/v1/executors/:executorId/connection"),
            None => (path, "/api/v1/executors/:executorId"),
        };
        if is_remote_executor_id(&Value::String(id.to_owned())) {
            return Ok(CliRoute {
                operation: cli_operation(method, template)?,
                executor_id: Some(id.to_owned()),
            });
        }
    }
    Ok(CliRoute {
        operation: cli_operation(method, pathname)?,
        executor_id: None,
    })
}

pub fn cli_policy(operation: CliOperation, body: &Value) -> CliPolicy {
    if operation.as_str() == "POST /api/v1/chats/run"
        && body
            .as_object()
            .and_then(|body| body.get("handoff"))
            .is_some_and(is_truthy)
    {
        return CliPolicy {
            timeout_ms: Some(600_000),
            ..MAINTENANCE
        };
    }
    operation.policy()
}

fn exact(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.len() == keys.len() && keys.iter().all(|key| fields.contains_key(*key))
    })
}

pub(crate) fn invalid() -> DomainError {
    DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        "Invalid CLI request",
        400,
        false,
    )
}

fn denied(message: &'static str) -> DomainError {
    DomainError::new(ErrorCode::CLI_ACCESS_DENIED, message, 403, false)
}

pub fn parse_controller_cli_request(value: &Value) -> Result<ControllerCliRequest, DomainError> {
    if !exact(value, &["expectedServerInstanceId", "http"]) {
        return Err(invalid());
    }
    let expected_server_instance_id = value["expectedServerInstanceId"]
        .as_str()
        .filter(|id| !id.is_empty() && utf16::len(id) <= 128)
        .ok_or_else(invalid)?;
    let http = &value["http"];
    let operation = http
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    let operation =
        CliOperation::parse(operation).ok_or_else(|| denied("CLI operation is not permitted"))?;
    let method = operation.as_str();
    let parameterized = method.contains(":executorId");
    let keys: &[&str] = if parameterized {
        &["operation", "executorId", "query", "body"]
    } else {
        &["operation", "query", "body"]
    };
    if !exact(http, keys) || parameterized && !is_remote_executor_id(&http["executorId"]) {
        return Err(invalid());
    }
    let query = http["query"]
        .as_array()
        .filter(|query| query.len() <= 128)
        .ok_or_else(invalid)?;
    let query: Vec<[&str; 2]> = query
        .iter()
        .map(|pair| {
            let [name, value] = pair.as_array().map(Vec::as_slice).ok_or_else(invalid)? else {
                return Err(invalid());
            };
            let name = name
                .as_str()
                .filter(|value| utf16::len(value) <= 8192)
                .ok_or_else(invalid)?;
            let value = value
                .as_str()
                .filter(|value| utf16::len(value) <= 8192)
                .ok_or_else(invalid)?;
            Ok([name, value])
        })
        .collect::<Result<_, DomainError>>()?;
    let body = &http["body"];
    let get = method.starts_with("GET ");
    if !(body.is_null() || !get && body.is_object()) {
        return Err(invalid());
    }
    let lane = operation.policy().lane;
    if stringify(value).len() + CLI_ENVELOPE_BYTES > cli_request_bytes(lane) {
        return Err(cli_request_too_large(lane));
    }
    validate_operation(method, get, &query, body)?;
    let wire_order = http
        .as_object()
        .ok_or_else(invalid)?
        .keys()
        .map(|key| match key.as_str() {
            "operation" => HttpRequestField::Operation,
            "executorId" => HttpRequestField::ExecutorId,
            "query" => HttpRequestField::Query,
            "body" => HttpRequestField::Body,
            _ => unreachable!(),
        })
        .collect();
    Ok(ControllerCliRequest {
        expected_server_instance_id: expected_server_instance_id.to_owned(),
        http_first: value
            .as_object()
            .and_then(|object| object.keys().next())
            .is_some_and(|key| key == "http"),
        http: CliHttpRequest {
            operation,
            executor_id: http
                .get("executorId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            query: query
                .into_iter()
                .map(|pair| pair.map(str::to_owned))
                .collect(),
            body: Opaque::from_ref(body),
            wire_order,
        },
    })
}

fn validate_operation(
    method: &str,
    get: bool,
    query: &[[&str; 2]],
    body: &Value,
) -> Result<(), DomainError> {
    if matches!(
        method,
        "POST /api/v1/chats/catalog"
            | "POST /api/v1/chats/read-window"
            | "POST /api/v1/chats/search-page"
    ) && (!query.is_empty() || !body.is_object())
    {
        return Err(invalid());
    }
    let query_param = |name| {
        let mut selected = query.iter().filter(|pair| pair[0] == name);
        let value = selected.next()?[1];
        selected
            .next()
            .is_none()
            .then(|| Value::String(value.to_owned()))
    };
    if method == "PUT /api/v1/app/settings"
        && (!exact(body, &["features"])
            || !exact(&body["features"], &["transcriptSearch"])
            || !exact(&body["features"]["transcriptSearch"], &["enabled"])
            || !body["features"]["transcriptSearch"]["enabled"].is_boolean())
    {
        return Err(denied(
            "Only transcript search enablement can be changed through this endpoint",
        ));
    }
    if method == "GET /api/v1/models"
        && !query_param("executorId").is_some_and(|id| is_executor_id(&id))
    {
        return Err(invalid());
    }
    if matches!(
        method,
        "POST /api/v1/chats/start"
            | "POST /api/v1/chats/lookup-native-session"
            | "POST /api/v1/tickets/project-default"
    ) && !body.get("executorId").is_some_and(is_executor_id)
    {
        return Err(invalid());
    }
    if matches!(
        method,
        "POST /api/v1/scheduled-prompts" | "PUT /api/v1/scheduled-prompts"
    ) {
        let target = &body["scheduledPrompt"]["target"];
        if target["type"] == "new-chat" && !is_executor_id(&target["executorId"]) {
            return Err(invalid());
        }
    }
    if method.contains("/api/v1/executors") && !query.is_empty()
        || method == "DELETE /api/v1/executors/:executorId" && !body.is_null()
    {
        return Err(invalid());
    }
    if matches!(
        method,
        "POST /api/v1/executors" | "PATCH /api/v1/executors/:executorId"
    ) && [
        "allowControllerCli",
        "cliPermissions",
        "scriptLimits",
        "allowExecutorManagement",
    ]
    .into_iter()
    .any(|key| body.get(key).is_some())
    {
        return Err(denied(
            "Only the controller operator can change executor grants",
        ));
    }
    if method.contains("/api/v1/api-provider-assignments")
        && (!body.is_null()
            || if get {
                !query.is_empty()
            } else {
                query.len() != 2
                    || !query_param("executorId").is_some_and(|id| is_executor_id(&id))
                    || !query_param("apiProviderId").is_some_and(|id| is_api_provider_id(&id))
            })
    {
        return Err(invalid());
    }
    Ok(())
}

pub fn parse_cli_http_response(value: &Value) -> Result<CliHttpResponse, DomainError> {
    let invalid_response = || {
        DomainError::new(
            ErrorCode::CLI_OUTCOME_UNKNOWN,
            "The controller CLI response could not be confirmed",
            503,
            false,
        )
    };
    let fields = value.as_object().ok_or_else(invalid_response)?;
    let status = fields
        .get("status")
        .and_then(as_number)
        .filter(|status| {
            status.fract() == 0.0
                && ((200.0..=299.0).contains(status) || (400.0..=599.0).contains(status))
        })
        .ok_or_else(invalid_response)?;
    let body = fields.get("body").ok_or_else(invalid_response)?;
    let retry_after = fields
        .get("retryAfter")
        .map(|value| {
            value
                .as_str()
                .filter(|text| {
                    !text.is_empty()
                        && text.len() <= 5
                        && text.bytes().all(|byte| byte.is_ascii_digit())
                })
                .ok_or_else(invalid_response)
        })
        .transpose()?;
    if stringify(value).len() + CLI_ENVELOPE_BYTES > CLI_REPLY_BYTES {
        return Err(invalid_response());
    }
    let mut wire_order: Vec<_> = fields.keys().cloned().collect();
    sort_object_keys(&mut wire_order);
    Ok(CliHttpResponse {
        status: status as u16,
        body: Opaque::from_ref(body),
        retry_after: retry_after.map(str::to_owned),
        extra: fields
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "status" | "body" | "retryAfter"))
            .map(|(key, value)| (key.clone(), Opaque::from_ref(value)))
            .collect(),
        wire_order,
    })
}

#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executor_and_provider_assignment_writes_require_management() {
        let executor = "/api/v1/executors/bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        for (method, path) in [
            ("POST", "/api/v1/executors"),
            ("PATCH", executor),
            ("DELETE", executor),
            ("PUT", "/api/v1/api-provider-assignments"),
            ("DELETE", "/api/v1/api-provider-assignments"),
        ] {
            let matched = cli_route(method, path).unwrap();
            let policy = cli_policy(matched.operation, &Value::Null);
            assert!(policy.management, "{method} {path}");
            assert!(policy.mutation, "{method} {path}");
            assert_eq!(policy.lane, RpcLane::Bulk, "{method} {path}");
        }
    }
}
