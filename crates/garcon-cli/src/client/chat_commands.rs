use garcon_contract::{
    chat_command_contracts::{
        AgentRunCommandRequest, AgentStopCommandRequest, AgentStopResponse,
        AgentTurnCommandResponse, CommandAcceptedResponse, ForkChatCommandRequest,
        ForkChatResponse, ForkRunCommandRequest, ForkRunCommandResponse,
        PermissionDecisionCommandRequest, StartChatCommandRequest, StartChatCommandResponse,
        SteerAcknowledgement, SteerCommandRequest,
    },
    chat_parentage::ChatLineageKind,
};
use garcon_js::json;
use http::Method;
use tokio_util::sync::CancellationToken;

use crate::errors::CliErrorPhase;

use super::{
    CorrelatedSubmission, GarconClient, GarconClientError, HANDOFF_REQUEST_TIMEOUT,
    REQUEST_TIMEOUT,
    command_responses::{self, parse_run_response, parse_start_response, submission_error},
    is_ambiguous_permission_submission_error, is_ambiguous_steer_submission_error,
    is_ambiguous_submission_error, submission_recovery_error,
};

impl GarconClient {
    pub async fn start_chat(
        &self,
        request: &StartChatCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<StartChatCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/start",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_start_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "chat-start",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn run_chat(
        &self,
        request: &AgentRunCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/run",
            timeout: Some(if request.handoff.is_some() {
                HANDOFF_REQUEST_TIMEOUT
            } else {
                REQUEST_TIMEOUT
            }),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_run_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "agent-run",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn steer_chat(
        &self,
        request: &SteerCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<(AgentTurnCommandResponse, Option<SteerAcknowledgement>), GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/steer",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_steer_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = parse_run_response(value)?;
            command_responses::require_correlation(
                &response.accepted,
                "steer",
                &request.client_request_id,
                &request.chat_id,
            )?;
            let acknowledgement = value
                .get("steerAcknowledgement")
                .map(garcon_contract::strict_json::decode)
                .transpose()
                .map_err(|_| {
                    submission_error("server returned an invalid steering acknowledgement")
                })?;
            Ok((response, acknowledgement))
        })
        .await
    }

    pub async fn stop_chat(
        &self,
        request: &AgentStopCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentStopResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/stop",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the stop command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_stop_response(value)?;
            command_responses::require_command_correlation(
                &response.accepted,
                "agent-stop",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn decide_permission(
        &self,
        request: &PermissionDecisionCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<CommandAcceptedResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/permissions/decision",
            timeout: Some(REQUEST_TIMEOUT),
            description: format!("the permission decision for chat {}", request.chat_id),
            ambiguous: is_ambiguous_permission_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_command_accepted(value)?;
            command_responses::require_command_correlation(
                &response,
                "permission-decision",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }

    pub async fn fork_chat(
        &self,
        request: &ForkChatCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ForkChatResponse, GarconClientError> {
        let body = serde_json::to_value(request)
            .map(json::Opaque::from)
            .map_err(|error| {
                submission_error("could not encode the submitted command").with_cause(error)
            })?;
        let result = self
            .request(
                CliErrorPhase::Submission,
                Method::POST,
                "/api/v1/chats/fork",
                Some(&body),
                signal,
                None,
            )
            .await
            .and_then(|value| {
                let response = command_responses::parse_fork_response(&value)?;
                if response.chat.id != request.chat_id
                    || response.chat.lineage.as_ref().is_none_or(|lineage| {
                        lineage.kind != ChatLineageKind::Fork
                            || lineage.source_chat_id != request.source_chat_id
                    })
                {
                    return Err(
                        submission_error("server returned an uncorrelated forked chat").into(),
                    );
                }
                Ok(response)
            });
        match result {
            Err(error) if !signal.is_some_and(CancellationToken::is_cancelled) && is_ambiguous_submission_error(&error) => {
                Err(submission_recovery_error(format!("the fork into chat {} may have reached Garcon; inspect that chat before retrying", request.chat_id))
                    .with_cause(error).into())
            }
            result => result,
        }
    }

    pub async fn fork_run(
        &self,
        request: &ForkRunCommandRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<ForkRunCommandResponse, GarconClientError> {
        let submit = CorrelatedSubmission {
            route: "/api/v1/chats/fork-run",
            timeout: None,
            description: format!("the command for chat {}", request.chat_id),
            ambiguous: is_ambiguous_submission_error,
        };
        self.submit_correlated(submit, request, signal, |value| {
            let response = command_responses::parse_fork_run_response(value)?;
            if response.chat.id != request.chat_id
                || response.chat.lineage.as_ref().is_none_or(|lineage| {
                    lineage.kind != ChatLineageKind::Fork
                        || lineage.source_chat_id != request.source_chat_id
                })
                || response.relationships.lineage.as_option() != response.chat.lineage.as_ref()
            {
                return Err(submission_error(
                    "server returned an uncorrelated fork-run response",
                ));
            }
            command_responses::require_correlation(
                &response.accepted,
                "fork-run",
                &request.client_request_id,
                &request.chat_id,
            )?;
            Ok(response)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
