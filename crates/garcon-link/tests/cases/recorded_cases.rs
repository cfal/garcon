use garcon_base::executor_secret::create_executor_secret;
use garcon_cases::{
    CaseError, markers::undefined, replay, replay_with_expected_wildcards, round_tripped, text,
    unknown,
};
use garcon_contract::{
    error_codes::ErrorCode,
    executor_connection_url::{
        ExecutorSocketUrlOptions, executor_connection_url, parse_connection_url,
        validate_executor_socket_url,
    },
};
use garcon_contract::{executors::is_executor_secret, terminal_error::TerminalError};
use garcon_interface::{domain_error::DomainError, errors::AgentCallError};
use garcon_link::cli_protocol::{
    CLI_ENVELOPE_BYTES, CliOperation, CliPool, cli_operation, cli_policy, cli_reply_bytes,
    cli_request_bytes, cli_request_too_large, cli_route, parse_cli_http_response,
    parse_controller_cli_request,
};
use garcon_link::failure_reason::{Failure, failure_reason};
use garcon_link::file_protocol::{decode_file_data, decode_file_text, validate_file_rpc_request};
use garcon_link::limits::*;
use garcon_link::message_queue_budget::{MessageQueueBudget, MessageQueueLimits};
use garcon_link::rpc_lane::{RpcLane, is_session_id, parse_bulk_control};
use garcon_link::rpc_protocol::{RpcMethod, unknown_rpc_method};
use garcon_link::rpc_routing::rpc_lane;
use garcon_link::terminal_protocol::{parse_terminal_notification, validate_terminal_rpc};
use serde::Serialize;
use serde_json::{Value, json};

fn required_text<'a>(function: &str, argument: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, argument)?
        .ok_or_else(|| CaseError::undeliverable(format!("{function}: expected a string")))
}

fn lane(value: &str) -> Result<RpcLane, CaseError> {
    match value {
        "primary" => Ok(RpcLane::Primary),
        "bulk" => Ok(RpcLane::Bulk),
        _ => Err(CaseError::undeliverable("expected a primary or bulk lane")),
    }
}

fn validation<T: Serialize>(result: Result<T, DomainError>) -> Value {
    match result {
        Ok(value) => serialized(value),
        Err(error) => domain_failure(&error),
    }
}

fn domain_validation(error: impl std::fmt::Display) -> DomainError {
    DomainError::new_validation(error.to_string())
}

fn serialized(value: impl Serialize) -> Value {
    garcon_js::json::parse(&serde_json::to_string(&value).unwrap()).unwrap()
}

fn domain_failure(error: &DomainError) -> Value {
    json!({
        "$": "error",
        "name": error.kind.name(),
        "message": error.message,
        "properties": {
            "code": error.code.as_str(),
            "status": error.status,
            "retryable": error.retryable,
        }
    })
}

#[test]
fn recorded_connection_url_cases_match() {
    let stats = replay_with_expected_wildcards(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/connection-url"
        ),
        1,
        |function, args| match function {
            "createExecutorSecret" => Ok(json!(create_executor_secret().unwrap())),
            "parseConnectionUrl" => {
                let url = required_text(function, args.first())?;
                Ok(validation(
                    parse_connection_url(url).map_err(domain_validation),
                ))
            }
            "validateExecutorSocketUrl" => {
                let url = required_text(function, args.first())?;
                let options = round_tripped(function, args.get(1))?;
                let options = options
                    .as_deref()
                    .and_then(Value::as_object)
                    .ok_or_else(|| CaseError::undeliverable("expected socket URL options"))?;
                let flag = |name: &str, default: Option<bool>| {
                    match options.get(name) {
                        Some(value) => value.as_bool(),
                        None => default,
                    }
                    .ok_or_else(|| CaseError::undeliverable(format!("expected a boolean {name}")))
                };
                Ok(validation(
                    validate_executor_socket_url(
                        url,
                        ExecutorSocketUrlOptions {
                            no_tls: flag("noTls", None)?,
                            allow_placeholder: flag("allowPlaceholder", Some(false))?,
                        },
                    )
                    .map_err(domain_validation),
                ))
            }
            "executorConnectionUrl" => {
                let url = required_text(function, args.first())?;
                let secret = required_text(function, args.get(1))?;
                Ok(match executor_connection_url(url, secret) {
                    Ok(value) => json!(value),
                    Err(error) => json!({
                        "$": "error",
                        "name": "TypeError",
                        "message": error.to_string(),
                        "properties": { "code": "ERR_INVALID_URL", "input": error.input },
                    }),
                })
            }
            "isExecutorSecret" => Ok(json!(is_executor_secret(
                unknown(function, args.first())?.as_ref()
            ))),
            _ => Err(CaseError::unhandled(function)),
        },
    );
    assert_eq!(stats.with_wildcards, 1);
}

#[test]
fn required_text_rejects_nonstrings_instead_of_adapting_them() {
    for value in [None, Some(Value::Null), Some(undefined()), Some(json!(1))] {
        assert!(required_text("executorConnectionUrl", value.as_ref()).is_err());
    }
    assert_eq!(
        required_text("executorConnectionUrl", Some(&json!(""))).unwrap(),
        ""
    );
}

#[test]
fn recorded_failure_reason_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/failure-reason"
        ),
        |function, args| {
            if function != "failureReason" {
                return Err(CaseError::unhandled(function));
            }
            let kind = required_text(function, args.first())?;
            let message = required_text(function, args.get(1))?;
            let reason = match kind {
                "error" => {
                    let error = std::io::Error::other(message.to_owned());
                    failure_reason(Failure::Error(&error))
                }
                _ => failure_reason(Failure::Text(message)),
            };
            Ok(json!(reason))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn recorded_rpc_lane_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/rpc-lane"
        ),
        |function, args| {
            let value = unknown(function, args.first())?;
            match function {
                "isSessionId" => Ok(json!(is_session_id(&value))),
                "parseBulkControl" => Ok(match parse_bulk_control(&value) {
                    Ok(control) => {
                        let wire = serde_json::to_string(&control).unwrap();
                        garcon_js::json::parse(&wire).unwrap()
                    }
                    Err(error) => json!({
                        "$": "error", "name": "Error", "message": error.to_string(), "properties": {}
                    }),
                }),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[tokio::test]
async fn recorded_queue_and_limits_cases_match() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let stats = replay(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/cases/transport/queue-and-limits"
                ),
                |function, _| match function {
                    "transportLimits" => Ok(json!({
                        "BULK_ACQUIRE_TIMEOUT_MS": BULK_ACQUIRE_TIMEOUT_MS,
                        "BULK_CONTROL_BYTES": BULK_CONTROL_BYTES,
                        "BULK_CONTROL_RESERVE_BYTES": BULK_CONTROL_RESERVE_BYTES,
                        "BULK_CONTROL_RESERVE_MESSAGES": BULK_CONTROL_RESERVE_MESSAGES,
                        "BULK_JOURNAL_BYTES": BULK_JOURNAL_BYTES,
                        "BULK_QUEUE_BYTES": BULK_QUEUE_BYTES,
                        "BULK_QUEUE_MESSAGES": BULK_QUEUE_MESSAGES,
                        "BULK_RPC_CALL_LIMIT": BULK_RPC_CALL_LIMIT,
                        "BULK_SETUP_TIMEOUT_MS": BULK_SETUP_TIMEOUT_MS,
                        "EXECUTOR_RECONNECT_GRACE_MS": EXECUTOR_RECONNECT_GRACE_MS,
                        "PRIMARY_SMALL_RPC_BYTES": PRIMARY_SMALL_RPC_BYTES,
                        "RPC_CALL_LIMIT": RPC_CALL_LIMIT,
                        "RPC_INSTALLATION_CALL_LIMIT": RPC_INSTALLATION_CALL_LIMIT,
                        "RPC_JOURNAL_BYTES": RPC_JOURNAL_BYTES,
                        "RPC_QUEUE_BYTES": RPC_QUEUE_BYTES,
                        "RPC_QUEUE_MESSAGES": RPC_QUEUE_MESSAGES,
                    })),
                    "queueBudget" => Ok(queue_budget()),
                    _ => Err(CaseError::unhandled(function)),
                },
            );
            assert_eq!(stats.with_wildcards, 0);
        })
        .await;
}

fn queue_budget() -> Value {
    let budget = MessageQueueBudget::new(MessageQueueLimits {
        bytes: 1000,
        messages: 8,
        bulk_bytes: 600,
        bulk_messages: 4,
        control_bytes: 200,
        control_messages: 2,
    });
    let bulk = budget.reserve(RpcLane::Bulk, 600).unwrap();
    let primary = budget.reserve(RpcLane::Primary, 200).unwrap();
    let control = budget.reserve_control(100).unwrap();
    let second = budget.reserve_control(100).unwrap();
    let admits = |control_bytes| {
        [
            budget.can_admit(RpcLane::Bulk, 1),
            budget.can_admit(RpcLane::Primary, 1),
            budget.can_admit_control(control_bytes),
        ]
    };
    let full = admits(1);
    let counts = [budget.queued_bytes(), budget.queued_messages()];
    bulk.release();
    bulk.release();
    let freed = admits(0);
    primary.release();
    control.release();
    second.release();
    json!({ "full": full, "counts": counts, "freed": freed, "final": budget.snapshot() })
}

#[test]
fn recorded_rpc_routing_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/rpc-routing"
        ),
        |function, args| {
            if function != "rpcLane" {
                return Err(CaseError::unhandled(function));
            }
            let method = required_text(function, args.first())?;
            let request = unknown(function, args.get(1))?;
            let lane = match round_tripped(function, args.get(2))?.as_deref() {
                None => RpcLane::Primary,
                Some(value) => lane(
                    value
                        .as_str()
                        .ok_or_else(|| CaseError::undeliverable("expected a lane string"))?,
                )?,
            };
            let routed = RpcMethod::parse(method).map_or_else(
                || Err(unknown_rpc_method().into()),
                |method| rpc_lane(method, &request, lane),
            );
            Ok(match routed {
                Ok(lane) => serialized(lane),
                Err(error) => {
                    if let Some(domain) = error.downcast_ref::<DomainError>() {
                        domain_failure(domain)
                    } else if let Some(agent) = error.downcast_ref::<AgentCallError>() {
                        json!({
                            "$": "error", "name": "AgentCallError", "message": agent.message,
                            "properties": {
                                "code": agent.code.as_str(), "retryable": agent.retryable,
                                "details": agent.details.as_ref().map_or_else(undefined, serialized),
                                "outcome": agent.outcome.as_str(),
                            }
                        })
                    } else {
                        panic!("unhandled error: {error}");
                    }
                }
            })
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn recorded_rpc_continuity_matches_every_classified_method() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/rpc-continuity"
        ),
        |function, args| {
            if function != "rpcContinuity" {
                return Err(CaseError::unhandled(function));
            }
            let method = required_text(function, args.first())?;
            let method = RpcMethod::parse(method)
                .ok_or_else(|| CaseError::undeliverable("undeclared RPC method"))?;
            Ok(serialized(method.continuity()))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn cli_documents_and_search_rebuild_keep_their_long_pool_and_deadlines() {
    for (method, path, timeout, mutation) in [
        ("GET", "/api/v1/chats/export", Some(120_000), false),
        (
            "GET",
            "/api/v1/chats/handoff-artifact",
            Some(120_000),
            false,
        ),
        ("POST", "/api/v1/chats/search/rebuild", None, true),
    ] {
        let route = cli_route(method, path).unwrap();
        let policy = cli_policy(route.operation, &Value::Null);
        assert_eq!(policy.pool, CliPool::Long, "{method} {path}");
        assert_eq!(policy.timeout_ms, timeout, "{method} {path}");
        assert_eq!(policy.mutation, mutation, "{method} {path}");
        assert_eq!(policy.lane, RpcLane::Bulk, "{method} {path}");
    }
}

#[test]
fn only_chat_run_with_a_truthy_handoff_gets_the_extended_policy() {
    for (operation, body, timeout, pool) in [
        (
            "POST /api/v1/chats/run",
            json!({"handoff":{}}),
            600_000,
            CliPool::Long,
        ),
        (
            "POST /api/v1/chats/run",
            json!({"handoff":false}),
            30_000,
            CliPool::Short,
        ),
        (
            "POST /api/v1/chats/run",
            Value::Null,
            30_000,
            CliPool::Short,
        ),
        (
            "POST /api/v1/chats/start",
            json!({"handoff":{}}),
            30_000,
            CliPool::Short,
        ),
    ] {
        let operation = CliOperation::parse(operation).unwrap();
        let policy = cli_policy(operation, &body);
        assert_eq!(policy.timeout_ms, Some(timeout), "{operation:?}: {body}");
        assert_eq!(policy.pool, pool, "{operation:?}: {body}");
    }
}

#[test]
fn cli_requests_allow_exactly_the_lane_byte_limit_and_get_never_accepts_a_body() {
    let mut request = json!({
        "expectedServerInstanceId":"fixture",
        "http":{"operation":"POST /api/v1/chats/run","query":[],"body":{"payload":""}}
    });
    let limit = cli_request_bytes(RpcLane::Bulk);
    let overhead = garcon_js::json::stringify(&request).len() + CLI_ENVELOPE_BYTES;
    for extra in [0, 1] {
        request["http"]["body"]["payload"] = json!("x".repeat(limit - overhead + extra));
        let result = parse_controller_cli_request(&request);
        if extra == 0 {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err().code, ErrorCode::CLI_REQUEST_TOO_LARGE);
        }
    }

    request["http"]["operation"] = json!("GET /api/v1/preambles");
    request["http"]["body"] = json!({});
    assert_eq!(
        parse_controller_cli_request(&request).unwrap_err().code,
        ErrorCode::VALIDATION_FAILED
    );
    request["http"]["body"] = Value::Null;
    assert!(parse_controller_cli_request(&request).is_ok());
}

#[test]
fn provider_assignment_queries_require_both_valid_ids() {
    for operation in [
        "PUT /api/v1/api-provider-assignments",
        "DELETE /api/v1/api-provider-assignments",
    ] {
        for (executor, profile, valid) in [
            ("local", "fixture-provider", true),
            ("not-an-executor", "fixture-provider", false),
            ("local", "Not a Profile", false),
        ] {
            let request = json!({
                "expectedServerInstanceId":"fixture",
                "http":{
                    "operation":operation,"query":[["executorId",executor],["apiProviderId",profile]],
                    "body":null,
                }
            });
            let result = parse_controller_cli_request(&request);
            if valid {
                assert!(result.is_ok(), "{operation}");
            } else {
                assert_eq!(
                    result.unwrap_err().code,
                    ErrorCode::VALIDATION_FAILED,
                    "{operation}"
                );
            }
        }
    }
}

#[test]
fn cli_replies_reserve_envelope_bytes_at_the_hard_limit() {
    let mut reply = json!({"status":200,"body":""});
    let limit = cli_reply_bytes(RpcLane::Bulk);
    let overhead = garcon_js::json::stringify(&reply).len() + CLI_ENVELOPE_BYTES;
    for extra in [0, 1] {
        reply["body"] = json!("x".repeat(limit - overhead + extra));
        let result = parse_cli_http_response(&reply);
        if extra == 0 {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err().code, ErrorCode::CLI_OUTCOME_UNKNOWN);
        }
    }
}

#[test]
fn recorded_cli_protocol_cases_match() {
    let stats = replay_with_expected_wildcards(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/cli-protocol"
        ),
        129,
        |function, args| {
            if matches!(function, "cliOperation" | "cliRoute") {
                let method = required_text(function, args.first())?;
                let path = required_text(function, args.get(1))?;
                return Ok(if function == "cliRoute" {
                    validation(cli_route(method, path))
                } else {
                    validation(cli_operation(method, path))
                });
            }
            let value = unknown(function, args.first())?;
            let read_lane = || lane(required_text(function, args.first())?);
            Ok(match function {
                "cliPolicy" => {
                    let operation = required_text(function, value.get("operation"))?;
                    let operation = CliOperation::parse(operation).ok_or_else(|| {
                        CaseError::undeliverable("expected a known CLI operation")
                    })?;
                    let body = value
                        .get("body")
                        .ok_or_else(|| CaseError::undeliverable("missing CLI request body"))?;
                    serialized(cli_policy(operation, body))
                }
                "cliRequestBytes" => json!(cli_request_bytes(read_lane()?)),
                "cliReplyBytes" => json!(cli_reply_bytes(read_lane()?)),
                "cliRequestTooLarge" => domain_failure(&cli_request_too_large(read_lane()?)),
                "parseControllerCliRequest" => validation(parse_controller_cli_request(&value)),
                "parseCliHttpResponse" => validation(parse_cli_http_response(&value)),
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
    assert_eq!(stats.with_wildcards, 129);
}

#[test]
fn validated_cli_request_serializes_in_its_original_key_order() {
    let original = r#"{"http":{"body":null,"query":[["executorId","local"]],"operation":"GET /api/v1/models"},"expectedServerInstanceId":"synthetic"}"#;
    let value = garcon_js::json::parse(original).unwrap();
    let parsed = parse_controller_cli_request(&value).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), original);
}

#[test]
fn validated_cli_reply_serializes_in_its_original_key_order() {
    let original = r#"{"1":true,"extra":1,"body":null,"status":200}"#;
    let value = garcon_js::json::parse(original).unwrap();
    let parsed = parse_cli_http_response(&value).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), original);
}

#[test]
fn recorded_file_protocol_cases_match() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/file-protocol"
        ),
        |function, args| {
            let value = unknown(function, args.first())?;
            Ok(match function {
                "decodeFileData" => match decode_file_data(&value) {
                    Ok(data) => {
                        json!({ "$": "bytes", "value": STANDARD.encode(data), "buffer": true })
                    }
                    Err(error) => domain_failure(&error),
                },
                "decodeFileText" => validation(decode_file_text(&value)),
                "validateFileRpcRequest" => {
                    let method = required_text(function, args.first())?;
                    let input = unknown(function, args.get(1))?;
                    match validate_file_rpc_request(method, &input) {
                        Ok(()) => undefined(),
                        Err(error) => domain_failure(&error),
                    }
                }
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn recorded_git_protocol_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/git-protocol"
        ),
        |function, args| {
            if function != "isGitRpcMethod" {
                return Err(CaseError::unhandled(function));
            }
            let method = RpcMethod::parse(required_text(function, args.first())?);
            Ok(json!(matches!(
                method,
                Some(RpcMethod::Git(_) | RpcMethod::Gh(_))
            )))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

fn terminal_failure(error: &TerminalError) -> Value {
    json!({
        "$": "error", "name": "TerminalError", "message": error.message,
        "properties": { "code": error.code.as_str(), "status": error.status },
    })
}

#[test]
fn recorded_terminal_protocol_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/transport/terminal-protocol"
        ),
        |function, args| {
            let value = unknown(function, args.first())?;
            Ok(match function {
                "validateTerminalRpc" => match validate_terminal_rpc(
                    required_text(function, value.get("method"))?,
                    value.get("request").unwrap_or(&Value::Null),
                ) {
                    Ok(()) => undefined(),
                    Err(error) => terminal_failure(&error),
                },
                "parseTerminalNotification" => match parse_terminal_notification(&value) {
                    Ok(notification) => serialized(notification),
                    Err(error) => terminal_failure(&error),
                },
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}
