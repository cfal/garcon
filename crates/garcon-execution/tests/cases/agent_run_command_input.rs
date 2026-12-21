use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::chat_command_contracts::AgentRunCommandRequest;
use garcon_execution::agent_run_command_input::agent_run_command_payload;
use serde_json::json;

#[test]
fn replays_the_command_payload_before_model_selection() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/agent-run-command-input");
    replay(dir, |name, args| {
        if name != "agentRunCommandPayloadTrace" {
            return Err(CaseError::unhandled(name));
        }
        let overrides = round_tripped(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("missing agent-run fixture"))?;
        let mut raw = json!({
            "chatId": "1783725900000000", "transcriptViewId": "view-1", "command": "synthetic prompt",
            "clientRequestId": "request", "clientMessageId": "message",
        });
        raw.as_object_mut()
            .unwrap()
            .extend(overrides.as_object().expect("fixture overrides").clone());
        let input: AgentRunCommandRequest =
            serde_json::from_value(raw).expect("valid agent-run fixture");
        let payload = agent_run_command_payload(&input, &input.client_message_id).unwrap();
        Ok(json!({"payload":payload.as_value(), "wire": serde_json::to_string(&payload).unwrap()}))
    });
}
