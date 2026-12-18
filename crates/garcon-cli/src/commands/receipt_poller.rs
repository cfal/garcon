use std::time::Duration;

use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt, chat_command_contracts::AgentTurnAcknowledgement,
};
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::{Cancelled, abortable_delay},
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode},
};

const INITIAL_POLL_DELAY: Duration = Duration::from_millis(250);
const MAX_POLL_DELAY: Duration = Duration::from_secs(2);
const MAX_CONSECUTIVE_TRANSPORT_FAILURES: u8 = 8;
const MAX_TRANSPORT_RECOVERY: Duration = Duration::from_secs(30);

#[async_trait::async_trait(?Send)]
pub trait ReceiptClient {
    async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError>;
}

#[async_trait::async_trait(?Send)]
impl ReceiptClient for GarconClient {
    async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError> {
        Self::get_turn_receipt(self, chat_id, turn_id, signal).await
    }
}

#[async_trait::async_trait(?Send)]
pub trait ReceiptPollerDependencies {
    fn now_ms(&self) -> i64;
    fn random(&self) -> f64;
    async fn delay(&self, ms: u64, signal: Option<&CancellationToken>) -> Result<(), Cancelled>;
}

pub struct SystemReceiptPollerDependencies;

#[async_trait::async_trait(?Send)]
impl ReceiptPollerDependencies for SystemReceiptPollerDependencies {
    fn now_ms(&self) -> i64 {
        garcon_js::Clock::now_ms(&garcon_js::SystemClock)
    }

    fn random(&self) -> f64 {
        getrandom::u64().map_or(0.5, |bits| (bits >> 11) as f64 / ((1_u64 << 53) as f64))
    }

    async fn delay(&self, ms: u64, signal: Option<&CancellationToken>) -> Result<(), Cancelled> {
        abortable_delay(Duration::from_millis(ms), signal).await
    }
}

fn is_retryable(error: &GarconClientError) -> bool {
    match error {
        GarconClientError::Transport(_) => true,
        GarconClientError::BeforeDispatch(_) => error.is_retryable_before_dispatch(),
        GarconClientError::Cli(_) => false,
        GarconClientError::Http(error) => {
            error.retryable || matches!(error.status, 408 | 425 | 429 | 502 | 503 | 504)
        }
    }
}

pub(crate) async fn poll_accepted_turn(
    client: &dyn ReceiptClient,
    accepted: &AgentTurnAcknowledgement,
    signal: Option<&CancellationToken>,
    dependencies: &dyn ReceiptPollerDependencies,
) -> Result<AgentTurnReceipt, GarconClientError> {
    poll_turn_receipt(
        client,
        accepted.chat_id.as_str(),
        &accepted.turn_id,
        &accepted.client_request_id,
        signal,
        dependencies,
    )
    .await
    .map_err(|mut error| {
        let controller_changed = error
            .diagnostic()
            .cause
            .as_deref()
            .and_then(|cause| cause.downcast_ref::<GarconClientError>())
            .is_some_and(GarconClientError::is_generation_mismatch);
        if controller_changed || signal.is_some_and(CancellationToken::is_cancelled) {
            return error;
        }
        let diagnostic = match &mut error {
            GarconClientError::Cli(error) | GarconClientError::BeforeDispatch(error) => error,
            GarconClientError::Http(error) => &mut error.diagnostic,
            GarconClientError::Transport(error) => &mut error.0,
        };
        diagnostic.message = format!(
            "{}. Garcon accepted chatId={} turnId={}. Execution may continue. Inspect this exact turn before resubmitting.",
            diagnostic.message, accepted.chat_id, accepted.turn_id
        );
        error
    })
}

pub async fn poll_turn_receipt(
    client: &dyn ReceiptClient,
    chat_id: &str,
    turn_id: &str,
    client_request_id: &str,
    signal: Option<&CancellationToken>,
    dependencies: &dyn ReceiptPollerDependencies,
) -> Result<AgentTurnReceipt, GarconClientError> {
    poll_correlated_turn_receipt(
        client,
        chat_id,
        turn_id,
        Some(client_request_id),
        signal,
        dependencies,
    )
    .await
}

pub async fn poll_existing_turn_receipt(
    client: &dyn ReceiptClient,
    chat_id: &str,
    turn_id: &str,
    signal: Option<&CancellationToken>,
    dependencies: &dyn ReceiptPollerDependencies,
) -> Result<AgentTurnReceipt, GarconClientError> {
    poll_correlated_turn_receipt(client, chat_id, turn_id, None, signal, dependencies).await
}

async fn poll_correlated_turn_receipt(
    client: &dyn ReceiptClient,
    chat_id: &str,
    turn_id: &str,
    expected_client_request_id: Option<&str>,
    signal: Option<&CancellationToken>,
    dependencies: &dyn ReceiptPollerDependencies,
) -> Result<AgentTurnReceipt, GarconClientError> {
    let mut identity = expected_client_request_id.map(str::to_owned);
    let mut poll_delay = INITIAL_POLL_DELAY;
    let mut consecutive_failures = 0;
    let mut recovery_started_at = None;

    loop {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(interrupted());
        }
        let read = async {
            let receipt = client.get_turn_receipt(chat_id, turn_id, signal).await?;
            consecutive_failures = 0;
            recovery_started_at = None;
            let base = match &receipt {
                AgentTurnReceipt::Pending(receipt) => &receipt.base,
                AgentTurnReceipt::Completed(receipt) => &receipt.base,
                AgentTurnReceipt::Failed(receipt) => &receipt.base,
                AgentTurnReceipt::Interrupted(receipt) => &receipt.base,
            };
            if base.chat_id != chat_id
                || base.turn_id != turn_id
                || identity
                    .as_ref()
                    .is_some_and(|id| id != &base.client_request_id)
            {
                return Err(polling_error("server returned a receipt for a different turn").into());
            }
            identity.get_or_insert_with(|| base.client_request_id.clone());
            if !matches!(receipt, AgentTurnReceipt::Pending(_)) {
                return Ok(Some(receipt));
            }
            Ok(None)
        }
        .await;
        let mut retry_after = Duration::ZERO;
        match read {
            Ok(Some(receipt)) => return Ok(receipt),
            Ok(None) => {}
            Err(error) => {
                if signal.is_some_and(CancellationToken::is_cancelled) {
                    return Err(error);
                }
                if error.is_generation_mismatch() {
                    return Err(restarted(error));
                }
                if let GarconClientError::Http(http) = &error {
                    match (http.status, http.error_code.as_deref()) {
                        (401 | 403, _) => return Err(error),
                        (404, Some("TURN_RECEIPT_NOT_FOUND")) => {
                            return Err(polling_error("the accepted turn receipt is unavailable on the verified Garcon instance").with_cause(error).into());
                        }
                        (410, Some("TURN_RESULT_EXPIRED")) => return Err(
                            polling_error("the turn result expired before the CLI could read it; view the complete transcript in Garcon").with_cause(error).into(),
                        ),
                        _ => retry_after = Duration::from_millis(http.retry_after_ms.unwrap_or(0)),
                    }
                }
                if !is_retryable(&error) {
                    return Err(error);
                }
                consecutive_failures += 1;
                recovery_started_at.get_or_insert_with(|| dependencies.now_ms());
                if consecutive_failures >= MAX_CONSECUTIVE_TRANSPORT_FAILURES {
                    return Err(recovery_failure().with_cause(error).into());
                }
            }
        }
        let jittered =
            (poll_delay.as_millis() as f64 * (0.9 + dependencies.random() * 0.2)).round() as u64;
        let next = Duration::from_millis(jittered)
            .min(MAX_POLL_DELAY)
            .max(retry_after)
            .as_millis() as u64;
        if recovery_started_at.is_some_and(|start| {
            dependencies.now_ms() + next as i64 - start >= MAX_TRANSPORT_RECOVERY.as_millis() as i64
        }) {
            return Err(recovery_failure().into());
        }
        dependencies
            .delay(next, signal)
            .await
            .map_err(|_| interrupted())?;
        poll_delay = (poll_delay * 2).min(MAX_POLL_DELAY);
    }
}

fn recovery_failure() -> CliError {
    CliError::new(
        CliErrorPhase::TransportRecovery,
        "the accepted chat may still be running in Garcon, but its turn result could not be reached",
        CliExitCode::ConnectionFailure,
    )
}

fn restarted(cause: GarconClientError) -> GarconClientError {
    CliError::new(
        CliErrorPhase::TransportRecovery,
        "Garcon restarted while the turn was running",
        CliExitCode::ConnectionFailure,
    )
    .with_cause(cause)
    .into()
}

fn polling_error(message: &str) -> CliError {
    CliError::new(
        CliErrorPhase::ReceiptPolling,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn interrupted() -> GarconClientError {
    CliError::new(
        CliErrorPhase::ReceiptPolling,
        "terminal interrupted",
        CliExitCode::Interrupted,
    )
    .into()
}
