use super::*;
use garcon_base::errors::abort_error;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::{
    agent_command_ports::terminal_outcome, agent_turn_receipt_projector::project_agent_turn_receipt,
};

const CHILD: &str = "1000000000000000";
const TURN: &str = "synthetic-child-turn";

struct Harness {
    ledger: CommandLedger,
}

impl Harness {
    fn new() -> Self {
        Self {
            ledger: ledger(CommandLedgerOptions {
                record_limit: Some(1.0),
                ..Default::default()
            }),
        }
    }

    async fn accept(&self, turn: &str) -> CommandLedgerRecord {
        let mut request = input("agent-run", turn, Some(turn));
        request.chat_id = CHILD.into();
        let LedgerAcceptResult::Accepted { record } = self.ledger.accept(&request).await.unwrap()
        else {
            panic!("fresh child command must be admitted");
        };
        record
    }

    async fn finish(
        &self,
        record: &CommandLedgerRecord,
        turn: &str,
        output: Option<&str>,
        status: CommandTerminalStatus,
        interruption: Option<InterruptionReason>,
    ) {
        let ledger = &self.ledger;
        let output = output.map(|text| AgentFinalResponse::Text { text: text.into() });
        ledger
            .set_turn_result(&record.chat_id, turn, output.as_ref())
            .await
            .unwrap()
            .unwrap();
        let changes = (status == CommandTerminalStatus::Failed).then(|| {
            Change::Detail(Detail::ErrorCode(Some(
                ErrorCode::INTERNAL_ERROR.as_str().into(),
            )))
        });
        ledger
            .settle_terminal(&record.key, status, changes)
            .await
            .unwrap()
            .unwrap();
        ledger
            .mark_public_terminal(&record.chat_id, turn, interruption)
            .await
            .unwrap()
            .unwrap();
    }

    async fn outcome(
        &self,
        status: CommandTerminalStatus,
        interruption: Option<InterruptionReason>,
        output: Option<&str>,
    ) -> Value {
        let child = self.accept(TURN).await;
        let pending =
            self.ledger
                .wait_for_turn_terminal(CHILD, TURN, &CancellationToken::new(), abort_error);
        self.finish(&child, TURN, output, status, interruption)
            .await;
        let record = pending.await.unwrap();
        json!(terminal_outcome(
            record.as_ref().map(project_agent_turn_receipt),
            CHILD.into()
        ))
    }
}

#[tokio::test]
async fn reports_public_failed_and_interrupted_receipts_without_partial_output() {
    for (status, interruption, expected) in [
        (CommandTerminalStatus::Failed, None, "failed"),
        (
            CommandTerminalStatus::Finished,
            Some(InterruptionReason::UserStop),
            "interrupted",
        ),
        (
            CommandTerminalStatus::Finished,
            Some(InterruptionReason::ChatDeleted),
            "interrupted",
        ),
    ] {
        let outcome = Harness::new()
            .outcome(status, interruption, Some("Synthetic partial output."))
            .await;
        assert_eq!(outcome["status"], expected);
        assert_eq!(
            outcome["output"],
            json!({"availability":"unavailable","reason":"no-final-response"})
        );
    }
}

#[tokio::test]
async fn preserves_empty_versus_missing_final_responses() {
    for (output, expected) in [
        (
            Some(""),
            json!({"availability":"available","completeness":"complete","text":""}),
        ),
        (
            None,
            json!({"availability":"unavailable","reason":"no-final-response"}),
        ),
    ] {
        let outcome = Harness::new()
            .outcome(CommandTerminalStatus::Finished, None, output)
            .await;
        assert_eq!(outcome["status"], "completed");
        assert_eq!(outcome["output"], expected);
    }
}

#[tokio::test]
async fn cancelling_a_script_waiter_preserves_the_exact_child_receipt() {
    let harness = Harness::new();
    let child = harness.accept(TURN).await;
    let signal = CancellationToken::new();
    let cancelled = harness
        .ledger
        .wait_for_turn_terminal(CHILD, TURN, &signal, abort_error);
    let retained =
        harness
            .ledger
            .wait_for_turn_terminal(CHILD, TURN, &CancellationToken::new(), abort_error);
    signal.cancel();
    assert!(cancelled.await.is_err());
    harness
        .finish(
            &child,
            TURN,
            Some("Synthetic result."),
            CommandTerminalStatus::Finished,
            None,
        )
        .await;
    harness.accept("another-turn").await;
    let record = retained.await.unwrap();
    let result = json!(terminal_outcome(
        record.as_ref().map(project_agent_turn_receipt),
        CHILD.into()
    ));
    assert_eq!(result["chatId"], CHILD);
    assert_eq!(result["output"]["text"], "Synthetic result.");
}
