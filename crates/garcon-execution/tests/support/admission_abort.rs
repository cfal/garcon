use garcon_base::errors::abort_error;
use garcon_execution::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandLedger, CommandLedgerOptions, CommandLedgerStatus, LedgerAcceptInput},
    types::{AcceptedDirectInput, AcceptedExecutionCommand},
};
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use garcon_js::json::Opaque;

use super::*;

async fn accepted_receipt() -> (AcceptedExecutionCommand, Rc<CommandLedger>) {
    let ledger = Rc::new(
        CommandLedger::new(
            CommandLedgerOptions::default(),
            Rc::new(ManualClock::new(60_123)),
        )
        .unwrap(),
    );
    let command = AcceptedExecutionCommand {
        key: "chat-start:chat-1:request".into(),
        chat_id: CHAT.into(),
        client_request_id: "request".into(),
        turn_id: Some("first".into()),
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
    (command, ledger)
}

const LINK_DROP: &str = "The connection to the executor dropped before it replied.";

/// How the start fails. After its admission is aborted it reports the abort as
/// an integration that reads the reason does, or as an executor link that
/// forwards only the cancellation, or it fails with an unrelated provider
/// error. A link drop fails it without an abort.
#[derive(Clone, Copy)]
enum StartFailure {
    AbortReason,
    LinkCancellation,
    ProviderFailure,
    LinkDrop,
}

async fn receipt(cause: Option<&str>, start: StartFailure) -> Value {
    let (execution, _) = fixture("terminal");
    let (command, ledger) = accepted_receipt().await;
    let starting = Rc::new(Notify::new());
    let run = execution.run_initial_input(AcceptedDirectInput {
        command,
        content: "synthetic".into(),
        options: RunAgentTurnOptions {
            turn_id: Some("first".into()),
            client_request_id: Some("request".into()),
            ..Default::default()
        },
        settlement: Rc::new(ChatCommandSettlement::new(ledger.clone())),
        preparation: None,
        dispatch: Some(Box::new({
            let starting = starting.clone();
            move |admission| {
                Box::pin(async move {
                    starting.notify_one();
                    if let StartFailure::LinkDrop = start {
                        return Err(
                            AgentCallError::new(AgentDeliveryOutcome::Unknown, LINK_DROP).into(),
                        );
                    }
                    admission.signal().cancelled().await;
                    match start {
                        StartFailure::AbortReason => Err(admission
                            .abort_reason()
                            .map_or_else(abort_error, Into::into)),
                        StartFailure::LinkCancellation => Err(AgentCallError::new(
                            AgentDeliveryOutcome::Unknown,
                            "The request was cancelled after it was sent to the executor.",
                        )
                        .into()),
                        StartFailure::ProviderFailure => Err("synthetic provider failure".into()),
                        StartFailure::LinkDrop => unreachable!(),
                    }
                })
            }
        })),
        user_message_presentation: None,
        admission_deadline: None,
    });
    let interrupt = async {
        starting.notified().await;
        match cause {
            None => {}
            Some("stop") => {
                execution.stop_active_turn(CHAT).await.unwrap();
            }
            Some("shutdown") => {
                execution.begin_shutdown();
            }
            Some("deletion") => {
                execution.delete_chat_queue_file(CHAT).await.unwrap();
            }
            Some(_) => unreachable!(),
        }
    };
    let (run, ()) = tokio::join!(run, interrupt);
    let _ = run.unwrap_err();
    let record = ledger.get_turn_record(CHAT, "first").await.unwrap();
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    let record = serde_json::to_value(record).unwrap();
    json!({ "error": record["error"], "errorCode": record["errorCode"] })
}

#[tokio::test]
async fn initial_input_does_not_read_control_during_the_coordinators_first_poll() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("terminal");
            let (command, ledger) = accepted_receipt().await;
            let mut run = std::pin::pin!(execution.run_initial_input(AcceptedDirectInput {
                command,
                content: "synthetic".into(),
                options: RunAgentTurnOptions {
                    turn_id: Some("first".into()),
                    client_request_id: Some("request".into()),
                    ..Default::default()
                },
                settlement: Rc::new(ChatCommandSettlement::new(ledger)),
                preparation: None,
                dispatch: Some(Box::new(|_| panic!("the paused chat must not dispatch"))),
                user_message_presentation: None,
                admission_deadline: None,
            }));
            assert!(futures::poll!(&mut run).is_pending());
            assert!(execution.owns_execution(CHAT));
            assert_eq!(ports.project_checks.get(), 0);

            // This update completes without giving up the caller's poll.
            let mut control = ports.control_repository.load(CHAT);
            control.pause = Some(QueuePause {
                id: "pause".into(),
                kind: QueuePauseKind::Manual {
                    paused_at: TIME.into(),
                },
            });
            ports.control_repository.save(CHAT, &control).unwrap();

            let error = run.await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "Chat execution is blocked by pending control state"
            );
            assert_eq!(ports.project_checks.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn cancelled_start_command_receipts_match_bun() {
    let expected: [Value; 3] =
        garcon_js::json::from_str(include_str!("../fixtures/cancelled-start-receipts.json"))
            .unwrap();
    LocalSet::new()
        .run_until(async {
            for (cause, expected) in ["stop", "shutdown", "deletion"].into_iter().zip(expected) {
                for start in [StartFailure::AbortReason, StartFailure::LinkCancellation] {
                    let actual =
                        tokio::time::timeout(Duration::from_secs(2), receipt(Some(cause), start))
                            .await
                            .unwrap();
                    assert_eq!(actual, expected, "{cause}");
                }
            }
        })
        .await;
}

#[tokio::test]
async fn only_a_cancelled_in_flight_start_takes_its_abort_cause() {
    LocalSet::new()
        .run_until(async {
            let dropped = tokio::time::timeout(
                Duration::from_secs(2),
                receipt(None, StartFailure::LinkDrop),
            )
            .await
            .unwrap();
            assert_eq!(dropped["error"], LINK_DROP);
            for cause in ["stop", "shutdown", "deletion"] {
                let failed = tokio::time::timeout(
                    Duration::from_secs(2),
                    receipt(Some(cause), StartFailure::ProviderFailure),
                )
                .await
                .unwrap();
                assert_eq!(failed["error"], "synthetic provider failure", "{cause}");
            }
        })
        .await;
}
