use std::path::Path;

use garcon_cases::CaseError;
use garcon_contract::workflows::WorkflowSimulateRequest;
use garcon_workflows::{Interrupt, simulate};
use serde_json::{Map, Value, json};

fn field(value: &Value, name: &str) -> Value {
    value.get(name).cloned().unwrap_or(Value::Null)
}

fn project(response: Value) -> Value {
    let trace: Vec<Value> = field(&response, "trace")
        .as_array()
        .into_iter()
        .flatten()
        .map(|operation| {
            let mut operation = operation.as_object().cloned().unwrap_or_default();
            operation.shift_remove("source");
            Value::Object(operation)
        })
        .collect();
    let pending: Vec<Value> = field(&response, "pending")
        .as_array()
        .into_iter()
        .flatten()
        .map(|pending| {
            json!({
                "operationId": field(pending, "operationId"),
                "accepts": field(pending, "accepts"),
            })
        })
        .collect();
    let diagnostics: Vec<Value> = field(&response, "diagnostics")
        .as_array()
        .into_iter()
        .flatten()
        .map(|diagnostic| {
            json!({
                "severity": field(diagnostic, "severity"),
                "code": field(diagnostic, "code"),
            })
        })
        .collect();
    let unused: Vec<Value> = field(&response, "unusedFixtures")
        .as_array()
        .into_iter()
        .flatten()
        .map(|unused| field(unused, "index"))
        .collect();
    let mut projected = Map::new();
    projected.insert("status".to_owned(), field(&response, "status"));
    projected.insert("trace".to_owned(), Value::Array(trace));
    projected.insert("pending".to_owned(), Value::Array(pending));
    projected.insert("diagnostics".to_owned(), Value::Array(diagnostics));
    projected.insert("unusedFixtures".to_owned(), Value::Array(unused));
    if let Some(result) = response.get("result") {
        projected.insert("result".to_owned(), result.clone());
    }
    Value::Object(projected)
}

fn simulate_topology(arguments: &[Value]) -> Result<Value, CaseError> {
    let [files, inputs, scenario, max_operations] = arguments else {
        return Err(CaseError::undeliverable(
            "simulateTopology takes four arguments",
        ));
    };
    let request: WorkflowSimulateRequest = serde_json::from_value(json!({
        "draftRevision": 1,
        "bundle": { "semanticsVersion": "garcon-workflows/3 monty-1.7.0", "entry": "main.py", "files": files },
        "inputs": inputs,
        "scenario": scenario,
        "limits": { "maxOperations": max_operations },
    }))
    .map_err(|error| CaseError::undeliverable(error.to_string()))?;
    let response = simulate(&request, &Interrupt::new());
    serde_json::to_value(&response)
        .map(project)
        .map_err(|error| CaseError::undeliverable(error.to_string()))
}

#[test]
fn historical_workflow_fixtures_replay_as_synthetic_simulation_traces() {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/simulate");
    let stats = garcon_cases::replay(corpus, |function, arguments| match function {
        "simulateTopology" => simulate_topology(arguments),
        other => Err(CaseError::unhandled(other)),
    });
    assert_eq!(stats.passed, stats.total);
}
