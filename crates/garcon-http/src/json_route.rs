use std::error::Error;

use bytes::{Buf, Bytes};
use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
    log::{Logger, create_logger},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::drop_value;
use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Request, Response, StatusCode};
use hyper::body::Body;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::http_route::route_error;
use super::http_route_types::{
    LoggedRouteFailure, RouteResponse, RouteResult, WorkspaceWriteFence,
};
use request_value::RequestValue;

mod request_value;

const DEEP_REQUEST_DEPTH: usize = 128;
const DEEP_REQUEST_STACK_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(crate) struct InvalidRequestBody {
    code: &'static str,
    message: String,
    unsupported_shape: bool,
}

impl InvalidRequestBody {
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn is_unsupported_shape(&self) -> bool {
        self.unsupported_shape
    }

    pub(crate) fn response(&self) -> RouteResponse {
        if self.unsupported_shape {
            return route_error(
                "Internal server error",
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                None,
            );
        }
        json_error(
            self.message.clone(),
            StatusCode::BAD_REQUEST,
            Some(self.code),
            None,
            None,
        )
        .map(Some)
    }
}

pub async fn read_json_body(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<Value> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    let parsed = body_result(parse_json_body(request).await)?;
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(parsed)
}

pub(crate) async fn read_json_request<T: DeserializeOwned>(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
    code: &'static str,
) -> ExecutorResult<T> {
    let body = read_json_body(request).await?;
    let request = deserialize_request(&body, code);
    drop_value(body);
    Ok(request?)
}

pub(crate) fn deserialize_request<T: DeserializeOwned>(
    body: &Value,
    code: &'static str,
) -> Result<T, InvalidRequestBody> {
    let read = || T::deserialize(RequestValue::root(body));
    let result = if nests_deeper_than(body, DEEP_REQUEST_DEPTH) {
        stacker::grow(DEEP_REQUEST_STACK_BYTES, read)
    } else {
        read()
    };
    result.map_err(|error| {
        let message = match error.path() {
            Some(path) => format!("Invalid request body: {path}: {error}"),
            None => format!("Invalid request body: {error}"),
        };
        if error.is_unsupported_shape() {
            create_logger("lib:json-route").error(&format!(
                "{} cannot be read by the request reader: {message}",
                std::any::type_name::<T>()
            ));
        }
        InvalidRequestBody {
            code,
            message,
            unsupported_shape: error.is_unsupported_shape(),
        }
    })
}

fn nests_deeper_than(value: &Value, limit: usize) -> bool {
    let mut pending = vec![(value, 1)];
    while let Some((value, depth)) = pending.pop() {
        match value {
            Value::Array(_) | Value::Object(_) if depth > limit => return true,
            Value::Array(items) => pending.extend(items.iter().map(|item| (item, depth + 1))),
            Value::Object(entries) => {
                pending.extend(entries.values().map(|item| (item, depth + 1)));
            }
            _ => {}
        }
    }
    false
}

fn body_result<T>(
    result: Result<T, JsonBodyError<Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<T> {
    match result {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error),
    }
}

pub fn unknown_error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if error.is::<LoggedRouteFailure>() {
        return Ok(route_error(
            "Internal server error",
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            None,
        ));
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None).map(Some))
}

pub fn json_response(
    status: StatusCode,
    body: &impl Serialize,
) -> Result<RouteResponse, serde_json::Error> {
    let mut response = Response::new(Some(Bytes::from(garcon_js::json::to_vec(body)?)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::io;

    use garcon_base::http_body::MalformedJsonError;
    use garcon_contract::{request_json::RequestJson, safe_id::SafeId};
    use garcon_js::OptionalNullable;
    use http_body_util::StreamBody;
    use hyper::body::Frame;
    use serde::{Deserialize, Deserializer};

    use super::*;

    mod envelope_status {
        use std::path::Path;

        use garcon_base::{
            domain_error::{DomainError, TranscriptHistoryUnavailableError},
            errors::{NamedError, SharedDiagnosticError, abort_error, share_error, timeout_error},
            http_body::MalformedJsonError,
            json_file_store::{
                AtomicJsonWriteError, CorruptStateFileError, JsonFileStore, JsonWriteOptions,
                ReadJsonStateError, WriteFileError,
            },
            keyed_lock::LockAborted,
            path_boundary::{ProjectBoundaryError, ProjectPathError},
            stored_json::{MalformedStoredJsonError, parse_stored_json},
            ticket_error::TicketDomainError,
            workspace_lease::{
                AcquireWorkspaceLeaseError, LockHeldError, WorkspaceInUseError,
                WorkspaceLeaseCompromised, WorkspaceLeaseOptions, acquire_workspace_lease,
            },
        };
        use garcon_contract::{
            chat_id::{InvalidChatIdError, parse_chat_id},
            error_codes::ErrorCode,
            git_error::{GitServiceError, GitServiceErrorCode},
            project_resolution::ProjectUnavailableReason,
            server_runtime::ServerRuntimeContractError,
            terminal::TerminalErrorCode,
            terminal_error::TerminalError,
            ticket_validation::TicketValidationError,
            tickets::TicketErrorCode,
        };
        use garcon_interface::errors::executor_disconnect::ExecutorSessionLostError;
        use garcon_interface::{
            errors::{
                AgentCallError, AgentDeliveryOutcome, AgentIntegrationError,
                AgentIntegrationErrorCode,
            },
            model_discovery_error::ModelDiscoveryUnavailableError,
        };
        use garcon_js::{InvalidTimeValue, json::from_slice};
        use garcon_stores::chat_boards::errors::ChatBoardDomainError;
        use serde_json::{Value, json};
        use tokio::task::LocalSet;

        use super::*;

        type Case = (&'static str, Box<dyn Error>, (u16, &'static str));

        fn missing_file() -> io::Error {
            std::fs::read("/nonexistent-garcon-envelope-status").unwrap_err()
        }

        fn agent_call(
            outcome: AgentDeliveryOutcome,
            code: AgentIntegrationErrorCode,
        ) -> Box<dyn Error> {
            Box::new(AgentCallError::with_code(
                outcome,
                "Agent call failed",
                code,
            ))
        }

        fn integration(code: AgentIntegrationErrorCode) -> Box<dyn Error> {
            Box::new(AgentIntegrationError::new(
                code,
                "Integration failed",
                false,
                None,
            ))
        }

        const INTERNAL: (u16, &str) = (500, "INTERNAL_ERROR");

        fn lease_options() -> WorkspaceLeaseOptions {
            WorkspaceLeaseOptions {
                retries: Some(0),
                stale_ms: Some(2_000),
                update_ms: Some(1_000),
                ..Default::default()
            }
        }

        async fn write_onto_directory(directory: &Path) -> WriteFileError {
            JsonFileStore::default()
                .write_json_file_atomic(directory, &json!({}), JsonWriteOptions::default())
                .await
                .unwrap_err()
        }

        async fn real_failures(root: &Path) -> Vec<Case> {
            let workspace = root.join("workspace");
            let held = acquire_workspace_lease(&workspace, lease_options())
                .await
                .unwrap();
            let acquire_in_use: AcquireWorkspaceLeaseError =
                acquire_workspace_lease(&workspace, lease_options())
                    .await
                    .err()
                    .unwrap();
            let in_use: WorkspaceInUseError =
                match acquire_workspace_lease(&workspace, lease_options()).await {
                    Err(AcquireWorkspaceLeaseError::InUse(error)) => error,
                    _ => panic!("a held workspace refuses a second lease"),
                };
            held.release().await.unwrap();
            let blocked = root.join("file");
            std::fs::write(&blocked, "").unwrap();
            let acquire_io: AcquireWorkspaceLeaseError =
                acquire_workspace_lease(blocked.join("child"), lease_options())
                    .await
                    .err()
                    .unwrap();
            let corrupt_path = root.join("corrupt.json");
            let read_corrupt = || async {
                std::fs::write(&corrupt_path, "{").unwrap();
                JsonFileStore::default()
                    .read_json_state_file(&corrupt_path, || (), |_| Ok(()))
                    .await
                    .unwrap_err()
            };
            let read_state_corrupt = read_corrupt().await;
            let ReadJsonStateError::Corrupt(corrupt) = read_corrupt().await else {
                panic!("invalid JSON reads as a corrupt state file");
            };
            let corrupt: CorruptStateFileError = corrupt;
            let occupied = root.join("occupied");
            std::fs::create_dir_all(occupied.join("child")).unwrap();
            let write_atomic = write_onto_directory(&occupied).await;
            let WriteFileError::Atomic(atomic) = write_onto_directory(&occupied).await else {
                panic!("an occupied directory fails the atomic rename");
            };
            let atomic: AtomicJsonWriteError = atomic;
            vec![
                (
                    "AcquireWorkspaceLeaseError::InUse",
                    Box::new(acquire_in_use),
                    INTERNAL,
                ),
                (
                    "AcquireWorkspaceLeaseError::Io",
                    Box::new(acquire_io),
                    INTERNAL,
                ),
                ("WorkspaceInUseError", Box::new(in_use), INTERNAL),
                (
                    "ReadJsonStateError::Corrupt",
                    Box::new(read_state_corrupt),
                    INTERNAL,
                ),
                ("CorruptStateFileError", Box::new(corrupt), INTERNAL),
                ("WriteFileError::Atomic", Box::new(write_atomic), INTERNAL),
                ("AtomicJsonWriteError", Box::new(atomic), INTERNAL),
            ]
        }

        fn constructed() -> Vec<Case> {
            let ticket_not_found = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).unwrap();
            let internal = INTERNAL;
            let serialize =
                serde_json::to_vec(&std::collections::HashMap::from([(vec![0u8], 0)])).unwrap_err();
            let shared: SharedDiagnosticError = share_error(Box::new(LockHeldError));
            let malformed: MalformedStoredJsonError =
                parse_stored_json("{", "fixture.json").unwrap_err();
            let invalid_chat: InvalidChatIdError = parse_chat_id(&json!(1)).unwrap_err();
            vec![
                (
                    "AgentIntegrationError invalid endpoint",
                    integration(AgentIntegrationErrorCode::INVALID_ENDPOINT),
                    (422, "INVALID_ENDPOINT"),
                ),
                (
                    "AgentIntegrationError operation unsupported",
                    integration(AgentIntegrationErrorCode::OPERATION_UNSUPPORTED),
                    (422, "OPERATION_UNSUPPORTED"),
                ),
                (
                    "ProjectBoundaryError",
                    Box::new(ProjectBoundaryError::default()),
                    internal,
                ),
                (
                    "ProjectPathError::Io",
                    Box::new(ProjectPathError::from(missing_file())),
                    internal,
                ),
                (
                    "ReadJsonStateError::Clock",
                    Box::new(ReadJsonStateError::from(InvalidTimeValue)),
                    internal,
                ),
                (
                    "WriteFileError::Json",
                    Box::new(WriteFileError::from(serialize)),
                    internal,
                ),
                (
                    "MalformedJsonError::LoneSurrogate",
                    Box::new(MalformedJsonError::LoneSurrogate),
                    internal,
                ),
                ("MalformedStoredJsonError", Box::new(malformed), internal),
                ("SharedDiagnosticError", Box::new(shared), internal),
                ("InvalidChatIdError", Box::new(invalid_chat), internal),
                ("timeout_error", timeout_error(), internal),
                (
                    "DomainError",
                    Box::new(DomainError::new(
                        ErrorCode::SESSION_NOT_FOUND,
                        "Missing",
                        404,
                        false,
                    )),
                    (404, "SESSION_NOT_FOUND"),
                ),
                (
                    "DomainError validation",
                    Box::new(DomainError::new_validation("Invalid")),
                    (400, "VALIDATION_FAILED"),
                ),
                (
                    "DomainError project unavailable",
                    Box::new(DomainError::new_project_unavailable(
                        "/project",
                        ProjectUnavailableReason::NotFound,
                    )),
                    (409, "PROJECT_UNAVAILABLE"),
                ),
                (
                    "DomainError ownership transfer pending",
                    Box::new(DomainError::new_ownership_transfer_pending()),
                    (409, "OWNERSHIP_TRANSFER_PENDING"),
                ),
                (
                    "TicketDomainError",
                    Box::new(TicketDomainError::new(
                        ticket_not_found,
                        "Missing",
                        None,
                        None,
                    )),
                    (404, "TICKET_NOT_FOUND"),
                ),
                (
                    "TranscriptHistoryUnavailableError",
                    Box::new(TranscriptHistoryUnavailableError::new(
                        "SYNTHETIC",
                        true,
                        None,
                    )),
                    (422, "TRANSCRIPT_UNAVAILABLE"),
                ),
                (
                    "ExecutorSessionLostError",
                    Box::new(ExecutorSessionLostError::new(
                        AgentDeliveryOutcome::Unknown,
                        "Lost",
                    )),
                    (503, "OUTCOME_UNKNOWN"),
                ),
                (
                    "AgentCallError executor busy",
                    agent_call(
                        AgentDeliveryOutcome::NotDispatched,
                        AgentIntegrationErrorCode::EXECUTOR_BUSY,
                    ),
                    (429, "EXECUTOR_BUSY"),
                ),
                (
                    "AgentCallError operation unsupported",
                    agent_call(
                        AgentDeliveryOutcome::Rejected,
                        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                    ),
                    (501, "OPERATION_UNSUPPORTED"),
                ),
                (
                    "AgentCallError otherwise",
                    agent_call(
                        AgentDeliveryOutcome::Rejected,
                        AgentIntegrationErrorCode::INVALID_ENDPOINT,
                    ),
                    (503, "INVALID_ENDPOINT"),
                ),
                (
                    "AgentIntegrationError binary not found",
                    integration(AgentIntegrationErrorCode::BINARY_NOT_FOUND),
                    (503, "BINARY_NOT_FOUND"),
                ),
                (
                    "AgentIntegrationError transcript unavailable",
                    integration(AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE),
                    (503, "TRANSCRIPT_UNAVAILABLE"),
                ),
                (
                    "AgentIntegrationError invalid settings",
                    integration(AgentIntegrationErrorCode::INVALID_SETTINGS),
                    (422, "INVALID_SETTINGS"),
                ),
                (
                    "AgentIntegrationError otherwise",
                    integration(AgentIntegrationErrorCode::PROVIDER_FAILURE),
                    internal,
                ),
                (
                    "ChatBoardDomainError",
                    Box::new(ChatBoardDomainError::new(
                        "CHAT_BOARD_NOT_FOUND",
                        "Missing",
                        404,
                        false,
                    )),
                    internal,
                ),
                ("LockHeldError", Box::new(LockHeldError), internal),
                (
                    "WorkspaceLeaseCompromised",
                    Box::new(WorkspaceLeaseCompromised {
                        cause: missing_file(),
                    }),
                    internal,
                ),
                (
                    "ProjectPathError",
                    Box::new(ProjectPathError::from(ProjectBoundaryError::default())),
                    internal,
                ),
                (
                    "ReadJsonStateError",
                    Box::new(ReadJsonStateError::from(missing_file())),
                    internal,
                ),
                (
                    "WriteFileError",
                    Box::new(WriteFileError::from(missing_file())),
                    internal,
                ),
                (
                    "MalformedJsonError",
                    Box::new(MalformedJsonError::Syntax),
                    internal,
                ),
                ("LockAborted", Box::new(LockAborted), internal),
                ("abort_error", abort_error(), internal),
                (
                    "NamedError",
                    Box::new(NamedError {
                        name: "FixtureError".into(),
                        message: "Fixture".into(),
                        code: Some("FIXTURE".into()),
                    }),
                    internal,
                ),
                (
                    "ModelDiscoveryUnavailableError",
                    Box::new(ModelDiscoveryUnavailableError::new(
                        "Unavailable",
                        Vec::new(),
                    )),
                    internal,
                ),
                (
                    "GitServiceError",
                    Box::new(GitServiceError::new(
                        GitServiceErrorCode::GIT_NOT_REPO,
                        "Not a repository",
                    )),
                    internal,
                ),
                (
                    "TerminalError",
                    Box::new(TerminalError::new(
                        TerminalErrorCode::TERMINAL_NOT_FOUND,
                        "Missing",
                    )),
                    internal,
                ),
                (
                    "ServerRuntimeContractError",
                    Box::new(ServerRuntimeContractError::new("Invalid")),
                    internal,
                ),
                (
                    "TicketValidationError",
                    Box::new(TicketValidationError::new("Invalid")),
                    internal,
                ),
                ("InvalidTimeValue", Box::new(InvalidTimeValue), internal),
                ("io::Error", Box::new(missing_file()), internal),
            ]
        }

        #[tokio::test]
        async fn every_error_garcon_base_resolves_answers_with_its_envelope_status_and_code() {
            let root = tempfile::tempdir().unwrap();
            let mut cases = LocalSet::new().run_until(real_failures(root.path())).await;
            cases.extend(constructed());
            for (label, error, (status, code)) in cases {
                let response = unknown_error_response(error.as_ref()).unwrap();
                let body: Value = from_slice(response.body().as_ref().unwrap()).unwrap();
                assert_eq!(
                    (response.status().as_u16(), body["errorCode"].as_str()),
                    (status, Some(code)),
                    "{label}"
                );
            }
        }

        #[test]
        fn generic_error_response_does_not_publish_board_conflict_details() {
            let mut error =
                ChatBoardDomainError::new("CHAT_TAG_REVISION_CONFLICT", "Tags changed", 409, true);
            error.current_tags = Some(vec!["ready".into()]);
            let error: Box<dyn Error> = Box::new(error);
            let response = unknown_error_response(error.as_ref()).unwrap();
            let body: Value = from_slice(response.body().as_ref().unwrap()).unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                body,
                json!({
                    "success":false,"error":"Internal server error",
                    "errorCode":"INTERNAL_ERROR","retryable":true,
                })
            );
        }
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Probe {
        name: String,
        #[serde(default)]
        inner: Option<Inner>,
        #[serde(default)]
        items: Vec<Inner>,
        #[serde(default)]
        shape: Option<Shape>,
        #[serde(default)]
        executor_id: OptionalNullable<String>,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Inner {
        value: f64,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Shape {
        Dot,
        Scaled(f64),
        Framed { inner: Inner },
    }

    fn probe(text: &str) -> Result<Probe, InvalidRequestBody> {
        deserialize_request(&garcon_js::json::parse(text).unwrap(), "PROBE_INVALID")
    }

    #[test]
    fn reads_a_request_with_json_parse_semantics() {
        let read = probe(
            r#"{"name":"first","name":"last","extra":[[1]],"executorId":null,
                "inner":{"value":1,"unknown":true},"items":[{"value":2}],"shape":"dot"}"#,
        )
        .unwrap();
        assert_eq!(
            read,
            Probe {
                name: "last".into(),
                inner: Some(Inner { value: 1.0 }),
                items: vec![Inner { value: 2.0 }],
                shape: Some(Shape::Dot),
                executor_id: OptionalNullable::NULL,
            }
        );
        assert_eq!(
            probe(r#"{"name":"a"}"#).unwrap().executor_id,
            OptionalNullable::ABSENT
        );
        assert_eq!(
            probe(r#"{"name":"a","executorId":"local"}"#)
                .unwrap()
                .executor_id,
            OptionalNullable::some("local".to_owned())
        );
        assert_eq!(
            probe(r#"{"name":"a","shape":{"scaled":2}}"#).unwrap().shape,
            Some(Shape::Scaled(2.0))
        );
        assert_eq!(
            probe(r#"{"name":"a","shape":{"framed":{"inner":{"value":3}}}}"#)
                .unwrap()
                .shape,
            Some(Shape::Framed {
                inner: Inner { value: 3.0 }
            })
        );
    }

    #[test]
    fn names_the_offending_field_under_the_route_code() {
        let missing = probe("{}").unwrap_err();
        assert_eq!(missing.code, "PROBE_INVALID");
        assert_eq!(
            missing.message,
            "Invalid request body: missing field `name`"
        );
        for (body, field) in [
            (r#"{"name":1}"#, "name: "),
            (r#"{"name":"a","inner":{"value":"1"}}"#, "inner.value: "),
            (r#"{"name":"a","items":[{"value":1},{}]}"#, "items[1]: "),
            (r#"{"name":"a","shape":"round"}"#, "shape"),
            (r#"{"name":"a","shape":{"dot":null}}"#, "shape"),
            (r#"{"name":"a","shape":{"dot":{}}}"#, "shape"),
        ] {
            let error = probe(body).unwrap_err();
            let prefix = format!("Invalid request body: {field}");
            assert!(error.message.starts_with(&prefix), "{body}: {error}");
        }
    }

    #[test]
    fn refuses_an_array_where_an_object_is_expected_at_any_depth() {
        for (body, at) in [
            (r#"["a"]"#, ""),
            (r#"{"name":"a","inner":[1]}"#, "inner: "),
            (
                r#"{"name":"a","inner":{"value":1},"items":[{"value":1},[2]]}"#,
                "items[1]: ",
            ),
            (r#"{"name":"a","shape":{"framed":[[1]]}}"#, "shape"),
            (r#"{"name":"a","shape":{"framed":{"inner":[1]}}}"#, "shape"),
        ] {
            let error = probe(body).unwrap_err();
            let prefix = format!("Invalid request body: {at}");
            assert!(error.message.starts_with(&prefix), "{body}: {error}");
            assert!(
                error.message.contains("invalid type: array"),
                "{body}: {error}"
            );
        }
    }

    #[test]
    fn reads_integral_numbers_into_integer_types_within_their_range() {
        #[derive(Debug, PartialEq, Deserialize)]
        struct Integers {
            #[serde(default)]
            u8: Option<u8>,
            #[serde(default)]
            u16: Option<u16>,
            #[serde(default)]
            u32: Option<u32>,
            #[serde(default)]
            u64: Option<u64>,
            #[serde(default)]
            usize: Option<usize>,
            #[serde(default)]
            i32: Option<i32>,
            #[serde(default)]
            i64: Option<i64>,
            #[serde(default)]
            safe: Option<garcon_contract::js_safe_u64::JsSafeU64>,
        }

        fn read(text: &str) -> Result<Integers, InvalidRequestBody> {
            deserialize_request(&garcon_js::json::parse(text).unwrap(), "PROBE_INVALID")
        }

        let read_all = read(
            r#"{"u8":255,"u16":65535,"u32":4294967295,"u64":9007199254740991,
                "usize":2e0,"i32":-2147483648,"i64":-9007199254740991,"safe":1.0}"#,
        )
        .unwrap();
        assert_eq!(
            (read_all.u8, read_all.u16, read_all.u32, read_all.u64),
            (
                Some(255),
                Some(65535),
                Some(4_294_967_295),
                Some(9_007_199_254_740_991)
            )
        );
        assert_eq!(
            (read_all.usize, read_all.i32, read_all.i64),
            (Some(2), Some(-2_147_483_648), Some(-9_007_199_254_740_991))
        );
        assert_eq!(read_all.safe.map(|safe| safe.get()), Some(1));
        let zero = read(r#"{"u8":-0,"i64":-0,"u64":0.0}"#).unwrap();
        assert_eq!((zero.u8, zero.i64, zero.u64), (Some(0), Some(0), Some(0)));

        for (field, value) in [
            ("u8", "256"),
            ("u8", "-1"),
            ("u8", "1.5"),
            ("u16", "65536"),
            ("u32", "4294967296"),
            ("u32", "\"1\""),
            ("u64", "9007199254740992"),
            ("u64", "-1"),
            ("usize", "0.5"),
            ("i32", "2147483648"),
            ("i32", "-2147483649"),
            ("i64", "9007199254740992"),
            ("i64", "-9007199254740992"),
            ("i64", "true"),
            ("safe", "9007199254740992"),
            ("safe", "-1"),
        ] {
            let error = read(&format!(r#"{{"{field}":{value}}}"#)).unwrap_err();
            assert!(
                error
                    .message
                    .starts_with(&format!("Invalid request body: {field}: ")),
                "{field} {value}: {error}"
            );
        }
    }

    #[test]
    fn never_echoes_a_value_from_the_request() {
        const MARKER: &str = "secret-marker-7f3a";
        const NUMBER: &str = "4242424242";
        for body in [
            format!(r#""{MARKER}""#),
            NUMBER.to_owned(),
            format!(r#"{{"name":{NUMBER}}}"#),
            format!(r#"{{"name":"a","inner":"{MARKER}"}}"#),
            format!(r#"{{"name":"a","inner":{{"value":"{MARKER}"}}}}"#),
            format!(r#"{{"name":"a","items":"{MARKER}"}}"#),
            format!(r#"{{"name":"a","shape":"{MARKER}"}}"#),
            format!(r#"{{"name":"a","shape":{{"{MARKER}":1}}}}"#),
            format!(r#"{{"name":"a","shape":{{"scaled":"{MARKER}"}}}}"#),
            format!(r#"{{"name":"a","executorId":{NUMBER}}}"#),
        ] {
            let error = probe(&body).unwrap_err();
            assert!(
                !error.message.contains(MARKER) && !error.message.contains(NUMBER),
                "{body}: {error}"
            );
        }
        for (body, expected) in [
            (
                format!(r#""{MARKER}""#),
                "Invalid request body: invalid type: string, expected struct Probe",
            ),
            (
                format!(r#"{{"name":"a","inner":"{MARKER}"}}"#),
                "Invalid request body: inner: invalid type: string, expected struct Inner",
            ),
            (
                format!(r#"{{"name":"a","items":"{MARKER}"}}"#),
                "Invalid request body: items: invalid type: string, expected a sequence",
            ),
            (
                format!(r#"{{"name":{NUMBER}}}"#),
                "Invalid request body: name: invalid type: number, expected a string",
            ),
        ] {
            assert_eq!(probe(&body).unwrap_err().message, expected);
        }
    }

    #[test]
    fn does_not_name_an_unknown_key_the_type_refuses() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Strict {
            inner: Option<StrictInner>,
        }

        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct StrictInner {
            value: u8,
        }

        for (body, message) in [
            (
                r#"{"secret-marker-7f3a":1}"#,
                "Invalid request body: unknown field, expected `inner`",
            ),
            (
                r#"{"inner":{"value":1,"secret-marker-7f3a":1}}"#,
                "Invalid request body: inner: unknown field, expected `value`",
            ),
        ] {
            let error = deserialize_request::<Strict>(
                &garcon_js::json::parse(body).unwrap(),
                "PROBE_INVALID",
            )
            .unwrap_err();
            assert_eq!(error.message, message);
        }
    }

    #[test]
    fn answers_500_for_a_type_that_needs_self_describing_json_and_reads_request_json() {
        #[derive(Debug, Deserialize)]
        #[serde(tag = "kind")]
        #[expect(dead_code, reason = "only the refusal is read")]
        enum Tagged {
            A { value: u8 },
        }

        #[derive(Debug, Deserialize)]
        #[serde(tag = "t", content = "c")]
        #[expect(dead_code, reason = "only the refusal is read")]
        enum Adjacent {
            A(Inner),
        }

        #[derive(Debug, Deserialize)]
        #[serde(untagged)]
        #[expect(dead_code, reason = "only the refusal is read")]
        enum Untagged {
            A(Inner),
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Flat {
            #[serde(flatten)]
            inner: FlatInner,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct FlatInner {
            nested: Inner,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Helper {
            #[serde(deserialize_with = "tagged")]
            value: Tagged,
        }

        fn tagged<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tagged, D::Error> {
            Tagged::deserialize(deserializer)
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct RawValue {
            raw: Value,
        }

        #[derive(Debug, Deserialize)]
        #[serde(untagged)]
        #[expect(dead_code, reason = "only the refusal is read")]
        enum Scalar {
            Number(f64),
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct FlatScalars {
            #[serde(flatten)]
            inner: Inner,
        }

        #[derive(Deserialize)]
        struct Raw {
            raw: RequestJson,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Optional<T> {
            field: Option<T>,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct FlatOptional {
            #[serde(flatten)]
            inner: OptionalScalars,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct OptionalScalars {
            value: Option<u8>,
        }

        fn refused<T: DeserializeOwned + std::fmt::Debug>(text: &str, path: Option<&str>) {
            let parsed = garcon_js::json::parse(text).unwrap();
            let error = deserialize_request::<T>(&parsed, "PROBE_INVALID").unwrap_err();
            let response = error.response();
            assert_eq!(
                response.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{text}"
            );
            let body = response.body().as_ref().unwrap();
            let body: Value = garcon_js::json::from_slice(body).unwrap();
            assert_eq!(body["errorCode"], "INTERNAL_ERROR", "{text}");
            let read = T::deserialize(RequestValue::root(&parsed)).unwrap_err();
            assert!(read.is_unsupported_shape(), "{text}");
            assert_eq!(read.path(), path, "{text}");
        }

        fn accepted<T: DeserializeOwned + std::fmt::Debug>(text: &str) {
            let parsed = garcon_js::json::parse(text).unwrap();
            assert!(
                deserialize_request::<T>(&parsed, "PROBE_INVALID").is_ok(),
                "{text}"
            );
        }

        fn refused_only_when_populated<T: DeserializeOwned + std::fmt::Debug>(
            populated: &str,
            path: &str,
        ) {
            accepted::<Optional<T>>("{}");
            accepted::<Optional<T>>(r#"{"field":null}"#);
            refused::<Optional<T>>(&format!(r#"{{"field":{populated}}}"#), Some(path));
        }

        refused::<Tagged>(r#"{"kind":"A","value":1}"#, None);
        refused::<Adjacent>(r#"{"c":[1],"t":"A"}"#, Some("c"));
        refused::<Untagged>("[1]", None);
        refused::<Untagged>(r#"{"value":1}"#, None);
        refused::<Flat>(r#"{"nested":[1]}"#, None);
        refused::<Helper>(r#"{"value":{"kind":"A","value":1}}"#, Some("value"));
        refused::<RawValue>(r#"{"raw":{"a":1}}"#, Some("raw"));
        refused::<RawValue>(r#"{"raw":1}"#, Some("raw"));
        refused::<Scalar>("1", None);
        refused::<FlatScalars>(r#"{"value":1}"#, None);
        refused_only_when_populated::<Value>(r#"{"a":1}"#, "field");
        refused_only_when_populated::<Tagged>(r#"{"kind":"A","value":1}"#, "field");
        refused_only_when_populated::<Adjacent>(r#"{"c":[1],"t":"A"}"#, "field.c");
        refused_only_when_populated::<Untagged>("[1]", "field");
        refused_only_when_populated::<Scalar>("1", "field");
        accepted::<FlatOptional>("{}");
        refused::<FlatOptional>(r#"{"value":null}"#, None);
        refused::<FlatOptional>(r#"{"value":1}"#, None);

        let raw = r#"{"raw":{"a":[1,{"b":null}],"c":"d"}}"#;
        let read: Raw =
            deserialize_request(&garcon_js::json::parse(raw).unwrap(), "PROBE_INVALID").unwrap();
        assert_eq!(
            read.raw.into_value(),
            serde_json::json!({"a":[1.0,{"b":null}],"c":"d"})
        );
    }

    #[test]
    fn never_names_a_map_key_from_the_request() {
        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Counts {
            overrides: BTreeMap<String, u32>,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Nested {
            overrides: BTreeMap<String, Inner>,
        }

        #[derive(Debug, Deserialize)]
        #[expect(dead_code, reason = "only the refusal is read")]
        struct Keyed {
            overrides: HashMap<SafeId, u32>,
        }

        fn message<T: DeserializeOwned + std::fmt::Debug>(text: &str) -> String {
            deserialize_request::<T>(&garcon_js::json::parse(text).unwrap(), "PROBE_INVALID")
                .unwrap_err()
                .message
        }

        assert_eq!(
            message::<Counts>(r#"{"overrides":{"secret-key-7f3a":"bad"}}"#),
            "Invalid request body: overrides: invalid type: string, expected u32"
        );
        assert_eq!(
            message::<Nested>(r#"{"overrides":{"secret-key-7f3a":{"value":"bad"}}}"#),
            "Invalid request body: overrides.value: invalid type: string, expected f64"
        );
        let keyed = message::<Keyed>(r#"{"overrides":{"Secret-Key-7f3a":1}}"#);
        assert!(
            keyed.starts_with("Invalid request body: overrides: ") && !keyed.contains("7f3a"),
            "{keyed}"
        );
    }

    #[test]
    fn reads_a_deep_raw_value_on_a_larger_stack() {
        #[derive(Deserialize)]
        struct Raw {
            raw: RequestJson,
        }

        let depth = garcon_js::json::MAX_JSON_DEPTH - 1;
        let text = format!(r#"{{"raw":{}{}}}"#, "[".repeat(depth), "]".repeat(depth));
        let body = garcon_js::json::parse(&text).unwrap();
        assert!(nests_deeper_than(&body, DEEP_REQUEST_DEPTH));
        assert!(!nests_deeper_than(&body, garcon_js::json::MAX_JSON_DEPTH));
        let read = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let read = deserialize_request::<Raw>(&body, "PROBE_INVALID")
                    .map(|raw| raw.raw.into_value());
                drop_value(body);
                read.map(|raw| {
                    let is_array = raw.is_array();
                    drop_value(raw);
                    is_array
                })
                .map_err(|error| error.message)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(read, Ok(true));
    }

    fn json_request<B>(body: B) -> Request<B> {
        Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap()
    }

    #[tokio::test]
    async fn distinguishes_malformed_json_from_a_body_read_error() {
        let body =
            crate::listener::RequestBody::buffered(Bytes::from_static(b"{"), Default::default());
        let malformed = read_json_body(json_request(body)).await.unwrap_err();
        assert!(malformed.is::<MalformedJsonError>());

        let read = Box::new(io::Error::new(io::ErrorKind::UnexpectedEof, "test error"))
            as Box<dyn Error + Send + Sync>;
        let stream = futures::stream::iter([Err::<Frame<Bytes>, _>(read)]);
        let read = read_json_body(json_request(StreamBody::new(stream)))
            .await
            .unwrap_err();
        assert_eq!(
            read.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
