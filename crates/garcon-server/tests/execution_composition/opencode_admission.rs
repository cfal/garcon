//! Compares stored Local OpenCode cancellation receipts with Bun.

use std::{error::Error, path::Path, process::Command, rc::Rc};

use garcon_agent_opencode::agents::opencode::{
    opencode::OpenCodeRuntime,
    runtime_options::OpenCodeRuntimeOptions,
    runtime_types::{OpenCodeExecutionRequest, OpenCodeResumeRequest, OpenCodeStartRequest},
};
use garcon_agents_common::execution::runtime_events::AgentRuntimeOperation;
use garcon_contract::chat_modes::PermissionMode;
use garcon_execution::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandLedger, CommandLedgerOptions, CommandLedgerStatus, LedgerAcceptInput},
    execution_attempt::QueueExecutionAttempt,
    execution_ownership::{AdmissionAbortReason, ExecutionOwnership},
    turn_identity::TurnIdentity,
    types::{AcceptedExecutionCommand, CommandSettlementPort},
};
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_js::{clock::ManualClock, json::Opaque};
use serde_json::{Value, json};
use tokio::task::LocalSet;

const CHAT: &str = "chat-1";
const TURN: &str = "turn-1";

#[derive(Clone, Copy, Debug)]
enum Operation {
    Start,
    Resume,
    Compact,
}

async fn cancelled_receipt(operation: Operation, reason: &str, shutting_down: bool) -> Value {
    let ledger = Rc::new(
        CommandLedger::new(
            CommandLedgerOptions::default(),
            Rc::new(ManualClock::new(0)),
        )
        .unwrap(),
    );
    let command = AcceptedExecutionCommand {
        key: "chat-start:chat-1:request".into(),
        chat_id: CHAT.into(),
        client_request_id: "request".into(),
        turn_id: Some(TURN.into()),
        entry_id: None,
    };
    ledger
        .accept(&LedgerAcceptInput {
            command_type: "chat-start".into(),
            chat_id: command.chat_id.clone(),
            client_request_id: command.client_request_id.clone(),
            payload: Opaque::from_value(json!({})),
            turn_id: command.turn_id.clone(),
            entry_id: None,
        })
        .await
        .unwrap();
    let ownership = ExecutionOwnership::new(|| "fixture".into());
    let admission = ownership
        .install_attempt(
            CHAT,
            Rc::new(QueueExecutionAttempt::new(
                TurnIdentity {
                    turn_id: Some(TURN.into()),
                    client_request_id: Some(command.client_request_id.clone()),
                },
                None,
            )),
        )
        .unwrap();
    let reason: AdmissionAbortReason = Rc::new(Box::<dyn Error>::from(reason));
    if shutting_down {
        assert_eq!(ownership.shutdown_candidates(), [CHAT]);
        assert!(!admission.signal().is_cancelled());
    }
    ownership.abort_admission(CHAT, &reason);
    let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
        create_instance: Some(Rc::new(|_| {
            panic!("cancelled admission must not start OpenCode")
        })),
        ..Default::default()
    });
    let request = OpenCodeStartRequest {
        execution: OpenCodeExecutionRequest {
            chat_id: CHAT.into(),
            project_path: "/fixture".into(),
            model: Some("fixture".into()),
            permission_mode: PermissionMode::Default,
            thinking_mode: None,
            execution_admission: Some(admission),
            operation: AgentRuntimeOperation {
                run_id: "fixture".into(),
                publish: Rc::new(|_| panic!("cancelled admission must not publish")),
            },
        },
        command: "synthetic".into(),
        images: Vec::new(),
        on_session_activated: None,
    };
    let failure = match operation {
        Operation::Start => runtime.start_session(request).await.unwrap_err(),
        Operation::Resume => runtime
            .run_turn(OpenCodeResumeRequest {
                start: request,
                agent_session_id: "session".into(),
            })
            .await
            .unwrap_err(),
        Operation::Compact => runtime
            .compact("session", request.execution)
            .await
            .unwrap_err(),
    };
    ChatCommandSettlement::new(ledger.clone())
        .settle_operation_failure(&command, failure.as_ref())
        .await
        .unwrap();
    let record = ledger.get_turn_record(CHAT, TURN).await.unwrap();
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    let record = serde_json::to_value(record).unwrap();
    json!({ "error": record["error"], "errorCode": record["errorCode"] })
}

#[tokio::test]
async fn cancelled_opencode_admission_receipts_match_bun() {
    let oracle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/opencode-admission-oracle.ts");
    let bun = Command::new("bun").arg(oracle).output().unwrap();
    assert!(
        bun.status.success(),
        "{}",
        String::from_utf8_lossy(&bun.stderr)
    );
    let expected: [[Value; 3]; 3] = garcon_js::json::from_slice(&bun.stdout).unwrap();
    let reasons = [
        ("Turn interrupted by the user", false),
        ("Turn interrupted because the server is shutting down", true),
        ("Turn interrupted because the chat was deleted", false),
    ];
    LocalSet::new()
        .run_until(async {
            for ((reason, shutting_down), expected) in reasons.into_iter().zip(expected) {
                for (operation, expected) in
                    [Operation::Start, Operation::Resume, Operation::Compact]
                        .into_iter()
                        .zip(expected)
                {
                    let actual = cancelled_receipt(operation, reason, shutting_down).await;
                    assert_eq!(actual, expected, "{operation:?}: {reason}");
                }
            }
        })
        .await;
}
