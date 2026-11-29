use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use garcon_cli::{
    abortable_delay::Cancelled,
    errors::{CliError, CliErrorPhase, CliExitCode},
    garcon_client::{GarconClientError, GarconHttpError, GarconTransportError},
    receipt_poller::{
        ReceiptClient, ReceiptPollerDependencies, poll_existing_turn_receipt, poll_turn_receipt,
    },
};
use garcon_contract::agent_turn_receipt::{
    AgentTurnOutput, AgentTurnOutputAvailable, AgentTurnOutputCompleteness, AgentTurnReceipt,
    AgentTurnReceiptBase, CompletedAgentTurnReceipt, PendingAgentTurnReceipt,
};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1785337200123456";
const TURN: &str = "turn-1";
const REQUEST: &str = "request-1";
const TIMESTAMP: &str = "2026-01-01T00:00:00.000Z";

#[derive(Default)]
struct Time {
    now: Cell<i64>,
    delays: RefCell<Vec<u64>>,
}

#[async_trait::async_trait(?Send)]
impl ReceiptPollerDependencies for Time {
    fn now_ms(&self) -> i64 {
        self.now.get()
    }
    fn random(&self) -> f64 {
        0.5
    }
    async fn delay(&self, ms: u64, _: Option<&CancellationToken>) -> Result<(), Cancelled> {
        self.delays.borrow_mut().push(ms);
        self.now.set(self.now.get() + ms as i64);
        Ok(())
    }
}

struct Client {
    responses: RefCell<VecDeque<Result<AgentTurnReceipt, GarconClientError>>>,
    verifications: Cell<usize>,
    restarted: bool,
}

impl Client {
    fn new(
        responses: impl IntoIterator<Item = Result<AgentTurnReceipt, GarconClientError>>,
    ) -> Self {
        Self {
            responses: RefCell::new(responses.into_iter().collect()),
            verifications: Cell::new(0),
            restarted: false,
        }
    }
}

#[async_trait::async_trait(?Send)]
impl ReceiptClient for Client {
    async fn get_turn_receipt(
        &self,
        chat_id: &str,
        turn_id: &str,
        _: Option<&CancellationToken>,
    ) -> Result<AgentTurnReceipt, GarconClientError> {
        assert_eq!((chat_id, turn_id), (CHAT, TURN));
        self.responses
            .borrow_mut()
            .pop_front()
            .expect("unexpected read")
    }

    async fn verify_runtime(
        &self,
        _: Option<&CancellationToken>,
    ) -> Result<bool, GarconClientError> {
        self.verifications.set(self.verifications.get() + 1);
        Ok(!self.restarted)
    }
}

fn base() -> AgentTurnReceiptBase {
    AgentTurnReceiptBase {
        chat_id: CHAT.into(),
        turn_id: TURN.into(),
        client_request_id: REQUEST.into(),
        accepted_at: TIMESTAMP.into(),
        updated_at: TIMESTAMP.into(),
    }
}

fn pending() -> AgentTurnReceipt {
    AgentTurnReceipt::Pending(PendingAgentTurnReceipt::new(base()))
}

fn completed() -> AgentTurnReceipt {
    AgentTurnReceipt::Completed(CompletedAgentTurnReceipt::new(
        base(),
        TIMESTAMP.into(),
        AgentTurnOutput::Available(AgentTurnOutputAvailable::new(
            AgentTurnOutputCompleteness::Complete,
            "Done".into(),
        )),
    ))
}

fn http(status: u16, retry_after_ms: Option<u64>) -> GarconClientError {
    http_code(status, retry_after_ms, None)
}

fn http_code(status: u16, retry_after_ms: Option<u64>, code: Option<&str>) -> GarconClientError {
    Box::new(GarconHttpError {
        diagnostic: CliError::new(
            CliErrorPhase::ReceiptPolling,
            "Synthetic failure",
            CliExitCode::ConnectionFailure,
        ),
        status,
        error_code: code.map(str::to_owned),
        retryable: status >= 500,
        retry_after_ms,
        response_error: None,
    })
    .into()
}

fn reset() -> GarconClientError {
    GarconTransportError(CliError::new(
        CliErrorPhase::ReceiptPolling,
        "reset",
        CliExitCode::ConnectionFailure,
    ))
    .into()
}

#[tokio::test]
async fn retries_408_and_425_responses_and_honors_retry_after() {
    let client = Client::new([
        Err(http(425, Some(3_000))),
        Err(http(408, None)),
        Ok(completed()),
    ]);
    let time = Time::default();
    assert_eq!(
        poll_turn_receipt(&client, CHAT, TURN, REQUEST, None, &time)
            .await
            .unwrap(),
        completed()
    );
    assert_eq!(*time.delays.borrow(), [3_000, 500]);
    assert_eq!(client.verifications.get(), 2);
}

#[tokio::test]
async fn bounds_recovery_by_elapsed_time_as_well_as_failure_count() {
    for (retry_after, verifications, delays) in [(None, 8, 7), (Some(5_000), 6, 5)] {
        let client = Client::new((0..verifications).map(|_| Err(http(503, retry_after))));
        let time = Time::default();
        let error = poll_turn_receipt(&client, CHAT, TURN, REQUEST, None, &time)
            .await
            .unwrap_err();
        assert_eq!(error.diagnostic().phase, CliErrorPhase::TransportRecovery);
        assert_eq!(
            error.to_string(),
            "the accepted chat may still be running in Garcon, but its turn result could not be reached"
        );
        assert_eq!(client.verifications.get(), verifications);
        assert_eq!(time.delays.borrow().len(), delays);
        assert!(time.now.get() < 30_000);
    }
}

#[tokio::test]
async fn pending_receipts_back_off_and_pin_the_first_identity() {
    for identity in [None, Some(REQUEST)] {
        let client = Client::new([Ok(pending()), Ok(completed())]);
        let time = Time::default();
        let result = match identity {
            Some(id) => poll_turn_receipt(&client, CHAT, TURN, id, None, &time).await,
            None => poll_existing_turn_receipt(&client, CHAT, TURN, None, &time).await,
        };
        assert_eq!(result.unwrap(), completed());
        assert_eq!(*time.delays.borrow(), [250]);
        assert!(client.responses.borrow().is_empty());
    }
}

#[tokio::test]
async fn rejects_changed_receipt_identity_even_after_reattachment() {
    for (chat_id, turn_id, request_id) in [
        ("1785337200123457", TURN, REQUEST),
        (CHAT, "other", REQUEST),
        (CHAT, TURN, "other"),
    ] {
        let mut terminal = completed();
        let AgentTurnReceipt::Completed(receipt) = &mut terminal else {
            unreachable!()
        };
        receipt.base.chat_id = chat_id.into();
        receipt.base.turn_id = turn_id.into();
        receipt.base.client_request_id = request_id.into();
        for identity in [None, Some(REQUEST)] {
            let client = Client::new([Ok(pending()), Ok(terminal.clone())]);
            let time = Time::default();
            let result = match identity {
                Some(id) => poll_turn_receipt(&client, CHAT, TURN, id, None, &time).await,
                None => poll_existing_turn_receipt(&client, CHAT, TURN, None, &time).await,
            };
            let error = result.unwrap_err();
            assert_eq!(
                error.to_string(),
                "server returned a receipt for a different turn"
            );
            assert_eq!(error.diagnostic().phase, CliErrorPhase::ReceiptPolling);
            assert_eq!(*time.delays.borrow(), [250]);
        }
    }
}

#[tokio::test]
async fn verifies_a_connection_reset_before_polling_again() {
    let client = Client::new([Err(reset()), Ok(completed())]);
    let time = Time::default();
    assert_eq!(
        poll_turn_receipt(&client, CHAT, TURN, REQUEST, None, &time)
            .await
            .unwrap(),
        completed()
    );
    assert_eq!(client.verifications.get(), 1);
    assert_eq!(*time.delays.borrow(), [250]);
}

#[tokio::test]
async fn distinguishes_restarts_from_missing_and_expired_results() {
    for (error, restarted, message, checks) in [
        (
            reset(),
            true,
            "Garcon restarted while the turn was running",
            1,
        ),
        (
            http(401, None),
            true,
            "Garcon restarted while the turn was running",
            1,
        ),
        (
            http_code(404, None, Some("TURN_RECEIPT_NOT_FOUND")),
            true,
            "Garcon restarted while the turn was running",
            1,
        ),
        (
            http_code(404, None, Some("TURN_RECEIPT_NOT_FOUND")),
            false,
            "the accepted turn receipt is unavailable on the verified Garcon instance",
            1,
        ),
        (
            http_code(410, None, Some("TURN_RESULT_EXPIRED")),
            false,
            "the turn result expired before the CLI could read it; view the complete transcript in Garcon",
            0,
        ),
    ] {
        let mut client = Client::new([Err(error)]);
        client.restarted = restarted;
        let time = Time::default();
        let error = poll_turn_receipt(&client, CHAT, TURN, REQUEST, None, &time)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_eq!(error.diagnostic().exit_code, CliExitCode::ConnectionFailure);
        assert_eq!(
            error.diagnostic().phase,
            if restarted {
                CliErrorPhase::TransportRecovery
            } else {
                CliErrorPhase::ReceiptPolling
            }
        );
        assert_eq!(client.verifications.get(), checks);
        assert!(time.delays.borrow().is_empty());
    }
}
