//! Chooses the lane for each RPC method and enforces request and reply sizes.

use std::error::Error;

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::git::GitMethod;
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use serde_json::Value;

use crate::cli_protocol::{cli_policy, parse_controller_cli_request};
use crate::git_protocol::is_git_rpc_method;
use crate::limits::PRIMARY_SMALL_RPC_BYTES;
use crate::rpc_lane::RpcLane;
use crate::rpc_protocol::{RpcLanePolicy, method, rpc_method_policy};

type RoutingError = Box<dyn Error>;

pub fn rpc_lane(
    method: &str,
    request: &Value,
    calling_lane: RpcLane,
) -> Result<RpcLane, RoutingError> {
    if let Some((_, policy)) = rpc_method_policy(method) {
        return Ok(match policy {
            RpcLanePolicy::Fixed(lane) => lane,
            RpcLanePolicy::CallingLane => calling_lane,
            RpcLanePolicy::CliOperation => {
                parse_controller_cli_request(request)?
                    .http
                    .operation
                    .policy()
                    .lane
            }
        });
    }
    if is_git_rpc_method(method) {
        return Ok(if is_git_quick_summary(method) {
            RpcLane::Primary
        } else {
            RpcLane::Bulk
        });
    }
    Err(Box::new(AgentCallError::new(
        AgentDeliveryOutcome::Rejected,
        "Unknown executor RPC method",
    )))
}

fn is_git_quick_summary(method: &str) -> bool {
    method.strip_prefix("git.") == Some(GitMethod::GetQuickSummary.as_str())
}

pub fn assert_rpc_lane(method: &str, request: &Value, lane: RpcLane) -> Result<(), RoutingError> {
    if rpc_lane(method, request, lane)? != lane {
        return Err(Box::new(AgentCallError::new(
            AgentDeliveryOutcome::NotDispatched,
            "Executor request arrived on the wrong lane",
        )));
    }
    Ok(())
}

pub fn assert_rpc_request_size(
    method: &str,
    lane: RpcLane,
    bytes: usize,
) -> Result<(), RoutingError> {
    if lane != RpcLane::Primary || bytes <= PRIMARY_SMALL_RPC_BYTES {
        return Ok(());
    }
    match method {
        method if is_git_quick_summary(method) => Err(Box::new(GitServiceError::new(
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE,
            "Git summary request exceeds 64 KiB",
        ))),
        method::CONTROLLER_CLI_REQUEST | method::CONTROLLER_CLI_DESCRIBE => {
            Err(Box::new(DomainError::new(
                ErrorCode::CLI_REQUEST_TOO_LARGE,
                "Primary CLI request exceeds 64 KiB",
                413,
                false,
            )))
        }
        _ => Ok(()),
    }
}

pub fn assert_rpc_reply_size(
    method: &str,
    request: &Value,
    lane: RpcLane,
    bytes: usize,
) -> Result<(), RoutingError> {
    if lane != RpcLane::Primary || bytes <= PRIMARY_SMALL_RPC_BYTES {
        return Ok(());
    }
    match method {
        method if is_git_quick_summary(method) => Err(Box::new(GitServiceError::new(
            GitServiceErrorCode::GIT_RESULT_TOO_LARGE,
            "Git summary result exceeds 64 KiB",
        ))),
        method::CONTROLLER_CLI_REQUEST | method::CONTROLLER_CLI_DESCRIBE => {
            let mutating = if method == method::CONTROLLER_CLI_REQUEST {
                let http = parse_controller_cli_request(request)?.http;
                cli_policy(http.operation, &http.body).mutation
            } else {
                false
            };
            if mutating {
                return Err(Box::new(DomainError::new(
                    ErrorCode::CLI_OUTCOME_UNKNOWN,
                    "Primary CLI mutation reply exceeded 64 KiB; its outcome is unknown",
                    503,
                    false,
                )));
            }
            Err(Box::new(DomainError::new(
                ErrorCode::CLI_RESULT_TOO_LARGE,
                "Primary CLI result exceeds 64 KiB",
                413,
                false,
            )))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use garcon_contract::{gh::GH_METHODS, git::GIT_METHODS};
    use serde_json::json;

    use super::*;
    use crate::rpc_protocol::{RPC_METHODS, RpcContinuity, rpc_continuity};

    #[test]
    fn declared_methods_have_unique_names_and_route_with_their_continuity_policy() {
        let stop = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/stop", "query": [], "body": {}}
        });
        let start = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/start", "query": [],
                     "body": {"executorId": "local"}}
        });
        let mut names = HashSet::new();
        for &method in RPC_METHODS {
            assert!(names.insert(method), "Duplicate RPC method {method}");
            let (continuity, policy) = rpc_method_policy(method).unwrap();
            assert_eq!(rpc_continuity(method), continuity, "{method}");
            for calling_lane in [RpcLane::Primary, RpcLane::Bulk] {
                let lane = match policy {
                    RpcLanePolicy::Fixed(lane) => lane,
                    RpcLanePolicy::CallingLane => calling_lane,
                    RpcLanePolicy::CliOperation => RpcLane::Primary,
                };
                assert_eq!(
                    rpc_lane(method, &stop, calling_lane).unwrap(),
                    lane,
                    "{method}"
                );
            }
        }
        assert_eq!(
            rpc_lane(method::CONTROLLER_CLI_REQUEST, &start, RpcLane::Primary).unwrap(),
            RpcLane::Bulk
        );
        assert!(
            rpc_lane(
                method::CONTROLLER_CLI_REQUEST,
                &Value::Null,
                RpcLane::Primary
            )
            .is_err()
        );

        let git = GIT_METHODS.iter().map(|method| {
            let lane = if *method == GitMethod::GetQuickSummary {
                RpcLane::Primary
            } else {
                RpcLane::Bulk
            };
            (format!("git.{}", method.as_str()), lane)
        });
        let gh = GH_METHODS
            .iter()
            .map(|method| (format!("gh.{}", method.as_str()), RpcLane::Bulk));
        for (name, lane) in git.chain(gh) {
            assert!(
                !names.contains(name.as_str()),
                "Duplicate RPC method {name}"
            );
            assert_eq!(rpc_continuity(&name), RpcContinuity::Journaled, "{name}");
            assert_eq!(
                rpc_lane(&name, &Value::Null, RpcLane::Primary).unwrap(),
                lane,
                "{name}"
            );
        }

        for method in ["unknown", "files.unknown", "git.unknown", "gh.unknown"] {
            assert!(
                rpc_lane(method, &Value::Null, RpcLane::Primary).is_err(),
                "{method}"
            );
        }
        // Unknown file methods retain their old continuity classification but never route.
        assert_eq!(rpc_continuity("files.unknown"), RpcContinuity::Journaled);
    }

    #[test]
    fn primary_small_call_caps_preserve_git_and_cli_mutation_error_contracts() {
        let size = PRIMARY_SMALL_RPC_BYTES + 1;
        assert!(assert_rpc_request_size("git.getQuickSummary", RpcLane::Primary, size - 1).is_ok());
        let request =
            assert_rpc_request_size("git.getQuickSummary", RpcLane::Primary, size).unwrap_err();
        assert_eq!(
            request.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE
        );
        let reply =
            assert_rpc_reply_size("git.getQuickSummary", &Value::Null, RpcLane::Primary, size)
                .unwrap_err();
        assert_eq!(
            reply.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_RESULT_TOO_LARGE
        );

        let stop = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/stop", "query": [], "body": {}}
        });
        let reply = assert_rpc_reply_size("controllerCli.request", &stop, RpcLane::Primary, size)
            .unwrap_err();
        assert_eq!(
            reply.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::CLI_OUTCOME_UNKNOWN
        );
        assert!(assert_rpc_reply_size("controllerCli.request", &stop, RpcLane::Bulk, size).is_ok());
    }
}
