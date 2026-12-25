use std::error::Error;

use garcon_contract::error_codes::ErrorCode;
use garcon_contract::git::GitMethod;
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome},
};
use serde_json::Value;

use crate::cli_protocol::{cli_policy, parse_controller_cli_request};
use crate::limits::PRIMARY_SMALL_RPC_BYTES;
use crate::rpc_lane::RpcLane;
use crate::rpc_protocol::{RpcLanePolicy, RpcMethod};

type RoutingError = Box<dyn Error>;

pub fn rpc_lane(
    method: RpcMethod,
    request: &Value,
    calling_lane: RpcLane,
) -> Result<RpcLane, RoutingError> {
    Ok(match method.policy().1 {
        RpcLanePolicy::Fixed(lane) => lane,
        RpcLanePolicy::CallingLane => calling_lane,
        RpcLanePolicy::CliOperation => {
            parse_controller_cli_request(request)?
                .http
                .operation
                .policy()
                .lane
        }
    })
}

pub(crate) fn assert_rpc_lane(
    method: RpcMethod,
    request: &Value,
    lane: RpcLane,
) -> Result<(), RoutingError> {
    if rpc_lane(method, request, lane)? != lane {
        return Err(Box::new(AgentCallError::new(
            AgentDeliveryOutcome::NotDispatched,
            "Executor request arrived on the wrong lane",
        )));
    }
    Ok(())
}

pub fn assert_rpc_request_size(
    method: RpcMethod,
    lane: RpcLane,
    bytes: usize,
) -> Result<(), RoutingError> {
    if lane != RpcLane::Primary || bytes <= PRIMARY_SMALL_RPC_BYTES {
        return Ok(());
    }
    match method {
        RpcMethod::Git(GitMethod::GetQuickSummary) => Err(Box::new(GitServiceError::new(
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE,
            "Git summary request exceeds 64 KiB",
        ))),
        RpcMethod::ControllerCliRequest | RpcMethod::ControllerCliDescribe => {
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
    method: RpcMethod,
    request: &Value,
    lane: RpcLane,
    bytes: usize,
) -> Result<(), RoutingError> {
    if lane != RpcLane::Primary || bytes <= PRIMARY_SMALL_RPC_BYTES {
        return Ok(());
    }
    match method {
        RpcMethod::Git(GitMethod::GetQuickSummary) => Err(Box::new(GitServiceError::new(
            GitServiceErrorCode::GIT_RESULT_TOO_LARGE,
            "Git summary result exceeds 64 KiB",
        ))),
        RpcMethod::ControllerCliRequest | RpcMethod::ControllerCliDescribe => {
            let mutating = if method == RpcMethod::ControllerCliRequest {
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

    use garcon_contract::gh::{GH_METHODS, GhMethod};
    use garcon_contract::git::GIT_METHODS;
    use serde_json::json;

    use super::*;
    use crate::rpc_protocol::RpcContinuity;

    #[test]
    fn script_operations_belong_only_to_their_bulk_session() {
        for (method, wire) in [
            (RpcMethod::ScriptStep, "script.step"),
            (RpcMethod::ScriptExportWrite, "script.exportWrite"),
            (RpcMethod::ScriptExportRemove, "script.exportRemove"),
        ] {
            assert_eq!(method.as_str(), wire);
            assert_eq!(
                method.policy(),
                (RpcContinuity::Session, RpcLanePolicy::Fixed(RpcLane::Bulk))
            );
            assert!(assert_rpc_lane(method, &Value::Null, RpcLane::Primary).is_err());
            assert!(assert_rpc_lane(method, &Value::Null, RpcLane::Bulk).is_ok());
        }
    }

    #[test]
    fn every_method_parses_from_its_unique_wire_name_and_routes_by_its_policy() {
        let stop = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/stop", "query": [], "body": {}}
        });
        let start = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/start", "query": [],
                     "body": {"executorId": "local"}}
        });
        let git = GIT_METHODS.iter().map(|method| RpcMethod::Git(*method));
        let gh = GH_METHODS.iter().map(|method| RpcMethod::Gh(*method));
        let mut names = HashSet::new();
        for method in RpcMethod::DECLARED.iter().copied().chain(git).chain(gh) {
            let name = method.as_str();
            assert!(names.insert(name), "Duplicate RPC method {name}");
            assert_eq!(RpcMethod::parse(name), Some(method), "{name}");
            for calling_lane in [RpcLane::Primary, RpcLane::Bulk] {
                let lane = match method.policy().1 {
                    RpcLanePolicy::Fixed(lane) => lane,
                    RpcLanePolicy::CallingLane => calling_lane,
                    RpcLanePolicy::CliOperation => RpcLane::Primary,
                };
                assert_eq!(
                    rpc_lane(method, &stop, calling_lane).unwrap(),
                    lane,
                    "{name}"
                );
            }
        }
        assert_eq!(
            RpcMethod::Git(GitMethod::GetQuickSummary).policy(),
            (
                RpcContinuity::Journaled,
                RpcLanePolicy::Fixed(RpcLane::Primary)
            )
        );
        for method in [
            RpcMethod::Git(GitMethod::GetStatus),
            RpcMethod::Gh(GhMethod::GetStatus),
        ] {
            assert_eq!(
                method.policy(),
                (
                    RpcContinuity::Journaled,
                    RpcLanePolicy::Fixed(RpcLane::Bulk)
                )
            );
        }
        assert_eq!(
            rpc_lane(RpcMethod::ControllerCliRequest, &start, RpcLane::Primary).unwrap(),
            RpcLane::Bulk
        );
        assert!(
            rpc_lane(
                RpcMethod::ControllerCliRequest,
                &Value::Null,
                RpcLane::Primary
            )
            .is_err()
        );
        for name in [
            "",
            "unknown",
            "files.unknown",
            "git.unknown",
            "gh.unknown",
            "getStatus",
            "git.",
            "GIT.getStatus",
        ] {
            assert_eq!(RpcMethod::parse(name), None, "{name}");
        }
    }

    #[test]
    fn primary_small_call_caps_preserve_git_and_cli_mutation_error_contracts() {
        let summary = RpcMethod::Git(GitMethod::GetQuickSummary);
        let size = PRIMARY_SMALL_RPC_BYTES + 1;
        assert!(assert_rpc_request_size(summary, RpcLane::Primary, size - 1).is_ok());
        let request = assert_rpc_request_size(summary, RpcLane::Primary, size).unwrap_err();
        assert_eq!(
            request.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_REQUEST_TOO_LARGE
        );
        let reply =
            assert_rpc_reply_size(summary, &Value::Null, RpcLane::Primary, size).unwrap_err();
        assert_eq!(
            reply.downcast_ref::<GitServiceError>().unwrap().code,
            GitServiceErrorCode::GIT_RESULT_TOO_LARGE
        );

        let stop = json!({
            "expectedServerInstanceId": "synthetic",
            "http": {"operation": "POST /api/v1/chats/stop", "query": [], "body": {}}
        });
        let cli = RpcMethod::ControllerCliRequest;
        let reply = assert_rpc_reply_size(cli, &stop, RpcLane::Primary, size).unwrap_err();
        assert_eq!(
            reply.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::CLI_OUTCOME_UNKNOWN
        );
        assert!(assert_rpc_reply_size(cli, &stop, RpcLane::Bulk, size).is_ok());
    }
}
