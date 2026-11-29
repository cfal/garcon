use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use garcon_cli::{
    abortable_delay::Cancelled,
    errors::{CliError, CliErrorPhase, CliExitCode},
    garcon_client::{GarconClientError, GarconHttpError},
    receipt_poller::{ReceiptClient, ReceiptPollerDependencies, poll_turn_receipt},
};
use garcon_contract::agent_turn_receipt::{
    AgentTurnOutput, AgentTurnOutputAvailable, AgentTurnOutputCompleteness, AgentTurnReceipt,
    AgentTurnReceiptBase, CompletedAgentTurnReceipt,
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
        Ok(true)
    }
}

fn completed() -> AgentTurnReceipt {
    AgentTurnReceipt::Completed(CompletedAgentTurnReceipt::new(
        AgentTurnReceiptBase {
            chat_id: CHAT.into(),
            turn_id: TURN.into(),
            client_request_id: REQUEST.into(),
            accepted_at: TIMESTAMP.into(),
            updated_at: TIMESTAMP.into(),
        },
        TIMESTAMP.into(),
        AgentTurnOutput::Available(AgentTurnOutputAvailable::new(
            AgentTurnOutputCompleteness::Complete,
            "Done".into(),
        )),
    ))
}

fn http(status: u16, retry_after_ms: Option<u64>) -> GarconClientError {
    Box::new(GarconHttpError {
        diagnostic: CliError::new(
            CliErrorPhase::ReceiptPolling,
            "Synthetic failure",
            CliExitCode::ConnectionFailure,
        ),
        status,
        error_code: None,
        retryable: status >= 500,
        retry_after_ms,
        response_error: None,
    })
    .into()
}

#[tokio::test]
async fn retries_408_and_425_responses_and_honors_retry_after() {
    let client = Client {
        responses: RefCell::new(
            [
                Err(http(425, Some(3_000))),
                Err(http(408, None)),
                Ok(completed()),
            ]
            .into(),
        ),
        verifications: Cell::new(0),
    };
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
        let client = Client {
            responses: RefCell::new(
                (0..verifications)
                    .map(|_| Err(http(503, retry_after)))
                    .collect(),
            ),
            verifications: Cell::new(0),
        };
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
