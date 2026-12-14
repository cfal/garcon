use std::time::Duration;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::{
    chat_command_contracts::AgentStopCommandRequest, chat_stop::ChatStopOutcome,
};
use garcon_execution::{
    command_ledger::command_ledger_key, command_validation_error::CommandValidationError,
    types::ExecutionOperationResult,
};
use garcon_interface::execution::AgentExecutionAdmission;
use serde_json::{Value, json};
use tokio::{task::LocalSet, time::timeout};

use super::{fixture, identity, queue_commands::CHAT, session_commands::commands};

#[tokio::test]
async fn admits_stop_before_yielding_and_reports_already_idle_for_the_waiting_stop() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (queue, ports) = fixture("coalesced");
            let commands = commands(root.path(), queue.clone()).await;
            let reservation = queue
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("turn"))
                .unwrap();
            let request = |id: &str| -> AgentStopCommandRequest {
                serde_json::from_value(json!({ "chatId": CHAT, "clientRequestId": id })).unwrap()
            };
            let key = |id| command_ledger_key("agent-stop", CHAT, id);
            let cancel_handoff = |_: &str| {};

            let mut first = std::pin::pin!(commands.submit_stop(request("first"), &cancel_handoff));
            assert!(futures::poll!(&mut first).is_pending());
            assert!(commands.ledger.get_record(&key("first")).await.is_some());

            let mut second =
                std::pin::pin!(commands.submit_stop(request("second"), &cancel_handoff));
            assert!(futures::poll!(&mut second).is_pending());
            assert!(commands.ledger.get_record(&key("second")).await.is_none());

            timeout(Duration::from_secs(3), async {
                ports.aborting.notified().await;
                ports.abort.notify_one();
                assert_eq!(
                    first.await.unwrap().outcome,
                    ChatStopOutcome::InterruptRequested
                );
                assert!(reservation.execution_admission.signal().is_cancelled());
                ports.aborting.notified().await;
                ports.abort.notify_one();
                assert_eq!(second.await.unwrap().outcome, ChatStopOutcome::AlreadyIdle);
            })
            .await
            .unwrap();
        })
        .await;
}

async fn trace(steps: Vec<Vec<String>>) -> ExecutionOperationResult<Value> {
    let root = tempfile::tempdir()?;
    let (queue, ports) = fixture("receipt");
    let commands = commands(root.path(), queue.clone()).await;
    let mut replies = Vec::new();
    for step in steps {
        let mut body = json!({
            "chatId": CHAT,
            "clientRequestId": step.get(1).ok_or("missing stop request identity")?,
        });
        if let Some(agent) = step.get(2) {
            body["agentId"] = json!(agent);
        }
        let input: AgentStopCommandRequest = serde_json::from_value(body)?;
        let cancel = |_: &str| ports.effect(json!(["cancel-handoff"]));
        let result = match step.first().map(String::as_str) {
            Some("stop") => commands.submit_stop(input, &cancel).await,
            Some("interrupt") => commands.submit_interrupt_and_send(input, &cancel).await,
            _ => return Err("unknown stop operation".into()),
        };
        replies.push(match result {
            Ok(response) => serde_json::to_value(response)?,
            Err(error) => {
                let failure = error
                    .downcast_ref::<CommandValidationError>()
                    .ok_or(error.to_string())?;
                json!({ "error": {
                    "code": failure.code.as_str(),
                    "message": failure.message,
                    "status": failure.status,
                    "retryable": failure.retryable,
                } })
            }
        });
    }
    queue.wait_for_execution_owners().await;
    let effects: Vec<_> = ports
        .effects
        .borrow()
        .iter()
        .map(|event| event[0].clone())
        .collect();
    Ok(json!({ "replies": replies, "effects": effects }))
}

#[test]
fn stop_and_interrupt_commands_match_bun() {
    let local = LocalSet::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/stop-commands"),
        |name, args| {
            if name != "stopCommandsTrace" {
                return Err(CaseError::unhandled(name));
            }
            let steps = round_tripped(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing stop steps"))?;
            let steps = serde_json::from_value(steps.into_owned())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            runtime
                .block_on(local.run_until(trace(steps)))
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}
