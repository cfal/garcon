use std::time::Duration;

use garcon_contract::{
    chat_command_contracts::{
        AgentRunCommandRequest, AgentStopCommandRequest, AgentStopResponse,
        AgentTurnCommandResponse, CommandRoutingOverrides, SteerCommandRequest,
    },
    chat_id::ChatId,
    chat_snapshot::ChatSnapshotTranscript,
    chat_stop::ChatStopOutcome,
    run_or_steer::{
        RUN_OR_STEER_MAX_ATTEMPTS, RUN_OR_STEER_RETRY_DELAY_MS, RunOrSteerRoute,
        next_run_or_steer_route,
    },
    user_message_presentation::UserMessagePresentation,
};
use garcon_js::OptionalNullable;
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::abortable_delay,
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::AsyncDelivery,
};

pub(crate) struct ResumeChatAsyncInput<'a> {
    pub chat_id: &'a ChatId,
    pub content: &'a str,
    pub allow_steer: bool,
    pub user_message_presentation: Option<UserMessagePresentation>,
}

pub(crate) struct ResumeChatAsyncResult {
    pub delivery: AsyncDelivery,
    pub response: AgentTurnCommandResponse,
}

pub(crate) async fn resume_chat_async(
    input: ResumeChatAsyncInput<'_>,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    create_id: impl Fn() -> String,
) -> Result<ResumeChatAsyncResult, GarconClientError> {
    let chat_id = input.chat_id;
    let snapshot = client
        .get_chat_snapshot(chat_id.as_str(), 1, signal)
        .await?;
    let ChatSnapshotTranscript::Available(transcript) = snapshot.transcript else {
        return Err(submission_failure(format!(
            "chat {chat_id} transcript is unavailable; retry after transcript access is restored"
        ))
        .into());
    };
    let run = AgentRunCommandRequest {
        client_request_id: create_id(),
        client_message_id: create_id(),
        chat_id: chat_id.clone(),
        transcript_view_id: transcript.transcript_view_id,
        command: input.content.to_owned(),
        excluded_resend_ordinals: None,
        images: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        model: None,
        routing: CommandRoutingOverrides {
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            model_protocol: OptionalNullable::ABSENT,
        },
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        tags_to_add: None,
        permission_fallback_policy: None,
        handoff: None,
        user_message_presentation: input.user_message_presentation,
        question_reply: None,
        add_preamble_ids: None,
    };
    let mut route = RunOrSteerRoute::Run;
    let mut last_state_flip = None;
    for attempt in 0..RUN_OR_STEER_MAX_ATTEMPTS {
        let result = match route {
            RunOrSteerRoute::Run => {
                client
                    .run_chat(&run, signal)
                    .await
                    .map(|response| ResumeChatAsyncResult {
                        delivery: AsyncDelivery::NewTurn,
                        response,
                    })
            }
            RunOrSteerRoute::Steer => {
                let steer = SteerCommandRequest {
                    client_request_id: create_id(),
                    client_message_id: create_id(),
                    chat_id: chat_id.clone(),
                    transcript_view_id: run.transcript_view_id.clone(),
                    content: input.content.to_owned(),
                    question_reply: None,
                    add_preamble_ids: None,
                    expected_agent_id: None,
                    expected_agent_ownership_epoch: None,
                    user_message_presentation: run.user_message_presentation.clone(),
                    when_turn_unavailable: None,
                };
                client
                    .steer_chat(&steer, signal)
                    .await
                    .map(|(response, acknowledgement)| ResumeChatAsyncResult {
                        delivery: AsyncDelivery::Steer(acknowledgement),
                        response,
                    })
            }
        };
        let error = match result {
            Ok(response) => return Ok(response),
            Err(GarconClientError::Http(error)) => error,
            Err(error) => return Err(error),
        };
        let Some(next) =
            next_run_or_steer_route(route, f64::from(error.status), error.error_code.as_deref())
        else {
            return Err(error.into());
        };
        if next == RunOrSteerRoute::Steer && !input.allow_steer {
            return Err(submission_failure(format!(
                "chat {chat_id} cannot accept a new turn: {error}; wait for the active turn, pass --allow-steer to steer it, or resolve paused or queued work in Garcon"
            )).with_cause(error).into());
        }
        last_state_flip = Some(error);
        route = next;
        if attempt + 1 < RUN_OR_STEER_MAX_ATTEMPTS {
            abortable_delay(Duration::from_millis(RUN_OR_STEER_RETRY_DELAY_MS), signal)
                .await
                .map_err(|_| {
                    CliError::new(
                        CliErrorPhase::Submission,
                        "terminal interrupted",
                        CliExitCode::Interrupted,
                    )
                })?;
        }
    }
    let last_result = last_state_flip
        .as_ref()
        .map_or("execution state conflict", |error| {
            &error.diagnostic.message
        });
    let error = submission_failure(format!(
        "chat {chat_id} could not find a valid delivery route; the message was not sent after {RUN_OR_STEER_MAX_ATTEMPTS} attempts; inspect its active turn and paused or queued work in Garcon before retrying; last result: {last_result}"
    ));
    Err(match last_state_flip {
        Some(cause) => error.with_cause(cause),
        None => error,
    }
    .into())
}

pub(crate) async fn stop_chat(
    chat_id: &ChatId,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    create_id: impl FnOnce() -> String,
) -> Result<AgentStopResponse, GarconClientError> {
    let response = client
        .stop_chat(
            &AgentStopCommandRequest {
                client_request_id: create_id(),
                chat_id: chat_id.clone(),
                agent_id: None,
            },
            signal,
        )
        .await?;
    if response.outcome == ChatStopOutcome::Failed {
        return Err(submission_failure(format!("Garcon could not stop chat {chat_id}")).into());
    }
    Ok(response)
}

fn submission_failure(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        message,
        CliExitCode::ConnectionFailure,
    )
}

#[cfg(test)]
mod tests;
