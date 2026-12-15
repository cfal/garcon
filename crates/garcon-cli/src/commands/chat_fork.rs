use std::future::Future;

use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt,
    chat_command_contracts::{
        CommandRoutingOverrides, ForkChatCommandRequest, ForkChatResponse, ForkRunCommandRequest,
        ForkRunCommandResponse,
    },
    chat_id::{ChatId, InvalidChatIdError},
};
use garcon_js::{OptionalNullable, trim};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    client::{GarconClient, GarconClientError},
    commands::receipt_poller::{
        ReceiptPollerDependencies, SystemReceiptPollerDependencies, poll_turn_receipt,
    },
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
};

const FORK_CHAT_ID_ATTEMPTS: usize = 3;

pub(crate) struct ChatForkDependencies<'a> {
    pub create_id: &'a dyn Fn() -> String,
    pub create_chat_id: &'a dyn Fn(&GarconClient) -> Result<ChatId, InvalidChatIdError>,
    pub poller: &'a dyn ReceiptPollerDependencies,
}

impl Default for ChatForkDependencies<'_> {
    fn default() -> Self {
        Self {
            create_id: &|| Uuid::new_v4().to_string(),
            create_chat_id: &GarconClient::create_chat_id,
            poller: &SystemReceiptPollerDependencies,
        }
    }
}

pub(crate) struct ForkRunResult {
    pub source_chat_id: ChatId,
    pub accepted: ForkRunCommandResponse,
    pub turn_receipt: AgentTurnReceipt,
}

async fn submit_with_unique_target_chat_id<T, F>(
    create_chat_id: &dyn Fn() -> Result<ChatId, InvalidChatIdError>,
    mut on_target_chat_id: impl FnMut(&ChatId),
    mut submit: impl FnMut(ChatId) -> F,
) -> Result<T, GarconClientError>
where
    F: Future<Output = Result<T, GarconClientError>>,
{
    let mut last_collision = None;
    for _ in 0..FORK_CHAT_ID_ATTEMPTS {
        let chat_id = create_chat_id()
            .map_err(|error| submission_error(error.to_string()).with_cause(error))?;
        on_target_chat_id(&chat_id);
        match submit(chat_id).await {
            Err(GarconClientError::Http(error))
                if error.status == 409
                    && error.error_code.as_deref() == Some("CHAT_ID_COLLISION") =>
            {
                last_collision = Some(error);
            }
            result => return result,
        }
    }
    let error = submission_error(format!(
        "could not allocate a unique fork chat ID after {FORK_CHAT_ID_ATTEMPTS} attempts"
    ));
    Err(match last_collision {
        Some(cause) => error.with_cause(cause),
        None => error,
    }
    .into())
}

pub(crate) async fn create_fork(
    source_chat_id: &ChatId,
    allow_handoff_fork: bool,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ChatForkDependencies<'_>,
    on_target_chat_id: impl FnMut(&ChatId),
) -> Result<ForkChatResponse, GarconClientError> {
    submit_with_unique_target_chat_id(
        &|| (dependencies.create_chat_id)(client),
        on_target_chat_id,
        |chat_id| async move {
            client
                .fork_chat(
                    &ForkChatCommandRequest {
                        source_chat_id: source_chat_id.clone(),
                        chat_id,
                        up_to_ordinal: None,
                        allow_handoff_fork: allow_handoff_fork.then_some(true),
                        transcript_view_id: None,
                        client_request_id: None,
                    },
                    signal,
                )
                .await
        },
    )
    .await
}

pub(crate) async fn submit_fork_run(
    source_chat_id: &ChatId,
    allow_handoff_fork: bool,
    content: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    dependencies: &ChatForkDependencies<'_>,
    on_target_chat_id: impl FnMut(&ChatId),
) -> Result<ForkRunCommandResponse, GarconClientError> {
    if trim(content).is_empty() {
        return Err(argument_error("the fork message must not be empty").into());
    }
    submit_with_unique_target_chat_id(
        &|| (dependencies.create_chat_id)(client),
        on_target_chat_id,
        |chat_id| async move {
            client
                .fork_run(
                    &ForkRunCommandRequest {
                        client_request_id: (dependencies.create_id)(),
                        client_message_id: (dependencies.create_id)(),
                        source_chat_id: source_chat_id.clone(),
                        chat_id,
                        command: content.into(),
                        allow_handoff_fork: allow_handoff_fork.then_some(true),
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
                    },
                    signal,
                )
                .await
        },
    )
    .await
}

pub(crate) async fn settle_fork_run(
    source_chat_id: ChatId,
    accepted: ForkRunCommandResponse,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    poller: &dyn ReceiptPollerDependencies,
) -> Result<ForkRunResult, GarconClientError> {
    let turn = &accepted.accepted;
    let turn_receipt = poll_turn_receipt(
        client,
        turn.chat_id.as_str(),
        &turn.turn_id,
        &turn.client_request_id,
        signal,
        poller,
    )
    .await?;
    Ok(ForkRunResult {
        source_chat_id,
        accepted,
        turn_receipt,
    })
}

fn submission_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        message,
        CliExitCode::ConnectionFailure,
    )
}

#[cfg(test)]
mod tests;
