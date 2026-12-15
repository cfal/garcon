use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowSimulationStatus,
    WorkflowTraceOperation,
};
use garcon_workflows::{Interrupt, SimulationRun, run_simulation};
use serde_json::{Value, json};

pub(crate) const REVIEW_LOOP: &str = r#"
writer = agent(name="write", prompt="Draft a release note about the supplied topic.")
fixer = agent(name="fix", prompt="Revise the draft using the supplied feedback.")
review = user_decision(name="review", prompt="Approve the note or request edits.", choices=[
    {"id": "approved"},
    {"id": "changes_requested", "fields": {"feedback": "text"}}
])

async def run(wf, inputs):
    draft = await wf.run(writer, {"topic": inputs["topic"]})
    while True:
        verdict = await wf.ask(review, {"text": draft["text"]})
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(fixer, draft["checkpoint"], {"feedback": verdict["feedback"]})

workflow(name="Review a release note", run=run, inputs={"topic": "text"})
"#;

pub(crate) const FAN_OUT: &str = r#"
research = agent(name="research", prompt="Find claims.", signals={"finding": {"claim": "text"}})
verifier = agent(name="verify", prompt="Verify the finding.")
auditor = agent(name="audit", prompt="Audit the finding.")
summary = agent(name="summary", prompt="Summarize the checked findings.")

async def run(wf, inputs):
    async def verify(branch, item):
        return (await branch.run(verifier, {"finding": item["data"]}))["text"]

    async def audit(branch, item):
        return (await branch.run(auditor, {"finding": item["data"]}))["text"]

    checked = await wf.each(research, "finding", inputs, {"verify": verify, "audit": audit})
    return await wf.run(summary, {"verified": checked["verify"], "audited": checked["audit"]})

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
        "bundle": { "semanticsVersion": "garcon-workflows/3 monty-1.7.0", "entry": "main.py", "files": { "main.py": source } },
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
