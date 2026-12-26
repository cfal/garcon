use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowSimulationStatus,
    WorkflowTraceOperation,
};
use garcon_workflows::{Interrupt, SimulationRun, run_simulation};
use serde_json::{Value, json};

pub(crate) const REVIEW_LOOP: &str = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft a release note about the supplied topic.", name="write", data={"topic": inputs["topic"]})
    while True:
        verdict = await wf.ask("Approve the note or request edits.", name="review", choices=[
            {"id": "approved"},
            {"id": "changes_requested", "fields": {"feedback": "text"}}
        ], data={"text": draft["text"]})
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(draft["checkpoint"], "Revise the draft using the supplied feedback.", name="fix", data={"feedback": verdict["feedback"]})

workflow(name="Review a release note", run=run, inputs={"topic": "text"})
"#;

pub(crate) const FAN_OUT: &str = r#"
async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.start_chat_blocking("Verify the finding.", name="verify", data={"finding": item["data"]}))["text"]

    async def audit(branch, item):
        return (await branch.start_chat_blocking("Audit the finding.", name="audit", data={"finding": item["data"]}))["text"]

    checked = await wf.each("Find claims.", name="research", signal="finding", schema={"claim": "text"}, subscribers={"verify": verify, "audit": audit}, data=inputs)
    return await wf.start_chat_blocking("Summarize the checked findings.", name="summary", data={"verified": checked["verify"], "audited": checked["audit"]})

workflow(name="Check findings", run=run, inputs={"topic": "text"})
"#;

pub(crate) fn request(source: &str, inputs: Value, scenario: Value) -> WorkflowSimulateRequest {
    request_with_limit(source, inputs, scenario, 200)
}

pub(crate) fn request_with_limit(
    source: &str,
    inputs: Value,
    scenario: Value,
    max_operations: u32,
) -> WorkflowSimulateRequest {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    serde_json::from_value(json!({
        "draftRevision": 1,
        "bundle": { "semanticsVersion": "garcon-workflows/5 monty-1.7.0", "entry": "main.py", "files": { "main.py": source } },
        "inputs": inputs,
        "scenario": scenario,
        "limits": { "maxOperations": max_operations },
    }))
    .expect("the test request is well formed")
}

pub(crate) fn fixture(branch: &[&str], action: &str, occurrence: u32, observation: Value) -> Value {
    json!({
        "branchPath": branch,
        "actionId": action,
        "occurrence": occurrence,
        "observation": observation,
    })
}

pub(crate) fn agent(text: &str) -> Value {
    json!({ "agent": { "text": text } })
}

pub(crate) fn decision(choice: &str, fields: Value) -> Value {
    json!({ "decision": { "choice": choice, "fields": fields } })
}

pub(crate) fn signal(signal: &str, key: &str, data: Value) -> Value {
    json!({ "signal": { "signalId": signal, "key": key, "data": data } })
}

pub(crate) fn close(signal: &str) -> Value {
    json!({ "close": { "signalId": signal } })
}

pub(crate) fn failure(message: &str) -> Value {
    json!({ "failure": { "message": message } })
}

pub(crate) fn unknown(message: &str) -> Value {
    json!({ "unknown": { "message": message } })
}

pub(crate) fn simulate(request: &WorkflowSimulateRequest) -> SimulationRun {
    run_simulation(request, &Interrupt::new())
}

pub(crate) fn operation<'a>(
    response: &'a WorkflowSimulateResponse,
    id: &str,
) -> &'a WorkflowTraceOperation {
    response
        .trace
        .iter()
        .find(|operation| operation.id == id)
        .unwrap_or_else(|| panic!("no operation {id} in {:#?}", response.trace))
}

pub(crate) fn ids(response: &WorkflowSimulateResponse) -> Vec<String> {
    response
        .trace
        .iter()
        .map(|operation| operation.id.clone())
        .collect()
}

pub(crate) fn assert_status(response: &WorkflowSimulateResponse, status: WorkflowSimulationStatus) {
    assert_eq!(
        response.status, status,
        "diagnostics: {:#?}\nunused: {:#?}\ntrace: {:#?}",
        response.diagnostics, response.unused_fixtures, response.trace
    );
}

pub(crate) fn codes(response: &WorkflowSimulateResponse) -> Vec<String> {
    response
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.clone())
        .collect()
}

pub(crate) fn parallel_members(count: usize, callback: &str) -> String {
    (0..count)
        .map(|i| format!("'m{i}': {callback}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn receipt(chat: &str, turn: &str, delivery: &str, id: &str) -> Value {
    json!({"receipt":{"receipt":{"kind":"chat","chatId":chat,"turnId":turn,"delivery":delivery,"receiptId":id}}})
}
