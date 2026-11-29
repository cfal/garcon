use std::time::Duration;

use garcon_contract::agent_turn_receipt::AgentTurnReceipt;
use tokio_util::sync::CancellationToken;

use crate::{
    abortable_delay::{Cancelled, abortable_delay},
    errors::{CliError, CliErrorPhase, CliExitCode},
    garcon_client::{GarconClient, GarconClientError},
};

const INITIAL_POLL_DELAY_MS: u64 = 250;
const MAX_POLL_DELAY_MS: u64 = 2_000;
const MAX_CONSECUTIVE_TRANSPORT_FAILURES: u8 = 8;
const MAX_TRANSPORT_RECOVERY_MS: u64 = 30_000;
const RUNTIME_RECHECK_INTERVAL_MS: u64 = 30_000;

#[async_trait::async_trait(?Send)]
pub trait ReceiptClient {
    async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError>;

    async fn verify_runtime(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<bool, GarconClientError>;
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

    async fn verify_runtime(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<bool, GarconClientError> {
        Self::verify_runtime(self, signal).await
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
        GarconClientError::Cli(error) => error.phase == CliErrorPhase::RuntimeVerification,
        GarconClientError::Http(error) => {
            error.retryable || matches!(error.status, 408 | 425 | 429 | 502 | 503 | 504)
        }
    }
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
    let mut poll_delay = INITIAL_POLL_DELAY_MS;
    let mut consecutive_failures = 0;
    let mut recovery_started_at = None;
    let mut last_runtime_check = dependencies.now_ms();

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
            if dependencies.now_ms() - last_runtime_check >= RUNTIME_RECHECK_INTERVAL_MS as i64 {
                if !client.verify_runtime(signal).await? {
                    return Err(restarted());
                }
                last_runtime_check = dependencies.now_ms();
            }
            Ok(None)
        }
        .await;
        let mut retry_after = 0;
        match read {
            Ok(Some(receipt)) => return Ok(receipt),
            Ok(None) => {}
            Err(error) => {
                if signal.is_some_and(CancellationToken::is_cancelled) {
                    return Err(error);
                }
                if let GarconClientError::Http(http) = &error {
                    match (http.status, http.error_code.as_deref()) {
                        (401 | 403, _) => {
                            verify_runtime(client, signal).await?;
                            return Err(error);
                        }
                        (404, Some("TURN_RECEIPT_NOT_FOUND")) => {
                            let same = client.verify_runtime(signal).await.map_err(|cause| {
                                CliError::new(CliErrorPhase::TransportRecovery,
                                    "the accepted chat may still be running, but Garcon could not be verified after its turn receipt disappeared",
                                    CliExitCode::ConnectionFailure).with_cause(cause)
                            })?;
                            return Err(if same {
                                polling_error("the accepted turn receipt is unavailable on the verified Garcon instance").with_cause(error).into()
                            } else {
                                restarted()
                            });
                        }
                        (410, Some("TURN_RESULT_EXPIRED")) => return Err(
                            polling_error("the turn result expired before the CLI could read it; view the complete transcript in Garcon").with_cause(error).into(),
                        ),
                        _ => retry_after = http.retry_after_ms.unwrap_or(0),
                    }
                }
                if !is_retryable(&error) {
                    return Err(error);
                }
                consecutive_failures += 1;
                recovery_started_at.get_or_insert_with(|| dependencies.now_ms());
                if verify_runtime(client, signal).await? {
                    last_runtime_check = dependencies.now_ms();
                }
                if consecutive_failures >= MAX_CONSECUTIVE_TRANSPORT_FAILURES {
                    return Err(recovery_failure().with_cause(error).into());
                }
            }
        }
        let jittered = (poll_delay as f64 * (0.9 + dependencies.random() * 0.2)).round() as u64;
        let next = jittered.min(MAX_POLL_DELAY_MS).max(retry_after);
        if recovery_started_at.is_some_and(|start| {
            dependencies.now_ms() + next as i64 - start >= MAX_TRANSPORT_RECOVERY_MS as i64
        }) {
            return Err(recovery_failure().into());
        }
        dependencies
            .delay(next, signal)
            .await
            .map_err(|_| interrupted())?;
        poll_delay = (poll_delay * 2).min(MAX_POLL_DELAY_MS);
    }
}

async fn verify_runtime(
    client: &dyn ReceiptClient,
    signal: Option<&CancellationToken>,
) -> Result<bool, GarconClientError> {
    match client.verify_runtime(signal).await {
        Ok(true) => Ok(true),
        Ok(false) => Err(restarted()),
        Err(GarconClientError::Cli(error)) if error.phase == CliErrorPhase::TransportRecovery => {
            Err(error.into())
        }
        Err(_) => Ok(false),
    }
}

fn recovery_failure() -> CliError {
    CliError::new(
        CliErrorPhase::TransportRecovery,
        "the accepted chat may still be running in Garcon, but its turn result could not be reached",
        CliExitCode::ConnectionFailure,
    )
}

fn restarted() -> GarconClientError {
    CliError::new(
        CliErrorPhase::TransportRecovery,
        "Garcon restarted while the turn was running",
        CliExitCode::ConnectionFailure,
    )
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
