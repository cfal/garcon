use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::chat_execution_command_parsing::parse_agent_handoff_command_request;
use garcon_execution::agent_handoff_command::{
    AgentHandoffReplayDisposition, agent_handoff_replay_disposition,
};
use serde_json::{Value, json};

#[test]
fn replays_handoff_retry_disposition_against_the_current_agent_and_ownership_epoch() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/agent-handoff-command");
    let fixture = parse_agent_handoff_command_request(&json!({
        "chatId":"1795810498301000",
        "clientRequestId":"fixture-request",
        "handoff": {
            "target":{"agentId":"codex","model":"fixture-model"},
            "expectedAgentOwnershipEpoch":"source-epoch"
        }
    }))
    .unwrap();
    replay(dir, |name, args| {
        if name != "replayDisposition" {
            return Err(CaseError::unhandled(name));
        }
        let [handoff, agent, epoch, status, failed]: [Value; 5] = std::array::from_fn(|i| {
            round_tripped(name, args.get(i))
                .unwrap()
                .map(std::borrow::Cow::into_owned)
                .unwrap_or(Value::Null)
        });
        let result = agent_handoff_replay_disposition(
            handoff.as_bool().unwrap().then_some(&fixture.handoff),
            agent.as_str(),
            epoch.as_str(),
            serde_json::from_value(status).unwrap(),
            failed.as_bool().unwrap(),
        );
        Ok(json!(match result {
            AgentHandoffReplayDisposition::Continue => "continue",
            AgentHandoffReplayDisposition::Retry => "retry",
            AgentHandoffReplayDisposition::ReturnDuplicate => "return-duplicate",
        }))
    });
}
