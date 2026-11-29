use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::chat_command_contracts::parse_agent_stop_command_request;
use garcon_execution::{
    command_validation_error::CommandValidationError, types::ExecutionOperationResult,
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::{fixture, queue_commands::CHAT, session_commands::commands};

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
        let input = parse_agent_stop_command_request(&body)?;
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
