use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    errors::{CliErrorPhase, CliExitCode},
    output::{
        CliOutput,
        terminal_receipt::{require_completed_turn_receipt, write_terminal_result},
    },
};
use garcon_contract::{agent_turn_receipt::AgentTurnReceipt, strict_json};
use serde_json::{Value, json};

#[test]
fn terminal_receipt_diagnostics_match_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/terminal-receipt"),
        |function, args| {
            if function != "requireCompletedTurnReceipt" {
                return Err(CaseError::unhandled(function));
            }
            let raw = unknown(function, args.first())?;
            let receipt = strict_json::decode::<AgentTurnReceipt>(&raw)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            require_completed_turn_receipt(&receipt).map_err(|error| {
                CaseError::new("CliError", error.message)
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })?;
            Ok(serde_json::to_value(receipt).unwrap())
        },
    );
}

fn completed() -> Value {
    json!({
        "state":"completed", "chatId":"1785337200123456", "turnId":"turn-1",
        "clientRequestId":"request-1", "acceptedAt":"2026-08-04T12:00:00.000Z",
        "updatedAt":"2026-08-04T12:00:01.000Z", "settledAt":"2026-08-04T12:00:01.000Z",
        "output":{"availability":"available", "completeness":"complete", "text":""},
    })
}

#[test]
fn distinguishes_an_explicit_empty_final_from_a_missing_final() {
    let mut raw = completed();
    let mut stdout = Vec::new();
    let mut output = CliOutput::new(&mut stdout, std::io::sink(), false);
    write_terminal_result(
        &strict_json::decode::<AgentTurnReceipt>(&raw).unwrap(),
        &mut output,
    )
    .unwrap();
    assert!(stdout.is_empty());
    raw["output"] = json!({"availability":"unavailable", "reason":"no-final-response"});
    let error =
        require_completed_turn_receipt(&strict_json::decode::<AgentTurnReceipt>(&raw).unwrap())
            .unwrap_err();
    assert_eq!(
        error.message,
        "the turn completed, but the provider did not expose a final response; view the complete transcript in Garcon"
    );
    assert_eq!(error.exit_code, CliExitCode::ConnectionFailure);
}

#[test]
fn includes_the_structured_code_when_a_turn_fails() {
    let mut raw = completed();
    raw["state"] = json!("failed");
    raw["error"] = json!("compaction failed");
    raw["errorCode"] = json!("CARRYOVER_COMPACTION_FAILED");
    raw["output"] = json!({"availability":"unavailable", "reason":"no-final-response"});
    let error =
        require_completed_turn_receipt(&strict_json::decode::<AgentTurnReceipt>(&raw).unwrap())
            .unwrap_err();
    assert_eq!(error.phase, CliErrorPhase::ReceiptPolling);
    assert_eq!(error.exit_code, CliExitCode::Failure);
    assert_eq!(
        error.message,
        "agent turn failed [CARRYOVER_COMPACTION_FAILED]: compaction failed"
    );
}
