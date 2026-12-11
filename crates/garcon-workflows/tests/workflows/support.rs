use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowSimulationStatus,
    WorkflowTraceOperation,
};
use garcon_workflows::{Interrupt, SimulationRun, run_simulation};
use serde_json::{Value, json};

pub const REVIEW_LOOP: &str = r#"
local writer = agent {
  id = "write", prompt = "Draft a release note about the supplied topic."
}
local fixer = agent {
  id = "fix", fork_sources = { "write", "fix" },
  prompt = "Revise the draft using the supplied feedback."
}
local review = user_decision {
  id = "review", prompt = "Approve the note or request edits.",
  choices = {
    { id = "approved" },
    { id = "changes_requested", fields = { feedback = "text" } }
  }
}

return workflow {
  name = "Review a release note",
  inputs = { topic = "text" },
  run = function(wf, inputs)
    local draft = writer:run { topic = inputs.topic }
    while true do
      local verdict = review:ask { text = draft.text }
      if verdict.choice == "approved" then return draft end
      draft = fixer:fork(draft.checkpoint, { feedback = verdict.feedback })
    end
  end
}
"#;

pub const FAN_OUT: &str = r#"
local research = agent {
  id = "research", prompt = "Find claims about the topic.",
  signals = { finding = { claim = "text" } }
}
local verifier = agent { id = "verify", prompt = "Verify the finding." }
local auditor = agent { id = "audit", prompt = "Audit the finding." }
local summary = agent { id = "summary", prompt = "Summarize the checked findings." }

return workflow {
  name = "Check findings",
  inputs = { topic = "text" },
  run = function(wf, inputs)
    local checked = wf:each {
      producer = research, data = { topic = inputs.topic }, signal = "finding",
      consumers = {
        verify = function(item) return verifier:run({ finding = item.data }).text end,
        audit = function(item) return auditor:run({ finding = item.data }).text end
      }
    }
    return summary:run { verified = checked.verify, audited = checked.audit }
  end
}
"#;

pub fn request(source: &str, inputs: Value, scenario: Value) -> WorkflowSimulateRequest {
    request_with_limit(source, inputs, scenario, 200)
}

pub fn request_with_limit(
    source: &str,
    inputs: Value,
    scenario: Value,
    max_operations: u32,
) -> WorkflowSimulateRequest {
    serde_json::from_value(json!({
        "draftRevision": 1,
        "bundle": { "entry": "main.lua", "files": { "main.lua": source } },
        "inputs": inputs,
        "scenario": scenario,
        "limits": { "maxOperations": max_operations },
    }))
    .expect("the test request is well formed")
}

pub fn fixture(branch: &[&str], action: &str, occurrence: u32, observation: Value) -> Value {
    json!({
        "branchPath": branch,
        "actionId": action,
        "occurrence": occurrence,
        "observation": observation,
    })
}

pub fn agent(text: &str) -> Value {
    json!({ "agent": { "text": text } })
}

pub fn decision(choice: &str, fields: Value) -> Value {
    json!({ "decision": { "choice": choice, "fields": fields } })
}

pub fn signal(signal: &str, key: &str, data: Value) -> Value {
    json!({ "signal": { "signalId": signal, "key": key, "data": data } })
}

pub fn close(signal: &str) -> Value {
    json!({ "close": { "signalId": signal } })
}

pub fn failure(message: &str) -> Value {
    json!({ "failure": { "message": message } })
}

pub fn unknown(message: &str) -> Value {
    json!({ "unknown": { "message": message } })
}

pub fn simulate(request: &WorkflowSimulateRequest) -> SimulationRun {
    run_simulation(request, &Interrupt::new())
}

pub fn operation<'a>(
    response: &'a WorkflowSimulateResponse,
    id: &str,
) -> &'a WorkflowTraceOperation {
    response
        .trace
        .iter()
        .find(|operation| operation.id == id)
        .unwrap_or_else(|| panic!("no operation {id} in {:#?}", response.trace))
}

pub fn ids(response: &WorkflowSimulateResponse) -> Vec<String> {
    response
        .trace
        .iter()
        .map(|operation| operation.id.clone())
        .collect()
}

pub fn assert_status(response: &WorkflowSimulateResponse, status: WorkflowSimulationStatus) {
    assert_eq!(
        response.status, status,
        "diagnostics: {:#?}\nunused: {:#?}\ntrace: {:#?}",
        response.diagnostics, response.unused_fixtures, response.trace
    );
}

pub fn codes(response: &WorkflowSimulateResponse) -> Vec<String> {
    response
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.clone())
        .collect()
}
