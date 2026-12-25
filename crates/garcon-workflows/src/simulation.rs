use std::{borrow::Cow, collections::BTreeMap};

pub use garcon_contract::workflows::WORKFLOW_MAX_PENDING_BYTES as MAX_PENDING_BYTES;
use garcon_contract::workflows::{
    WORKFLOW_PENDING_ENTRY_BYTES, WorkflowChoice, WorkflowOperationKind, WorkflowOperationStatus,
    WorkflowPendingFixture, WorkflowSimulateRequest, WorkflowSimulateResponse,
    WorkflowSimulationKind, WorkflowSimulationStatus, WorkflowUnusedFixture, workflow_json_digest,
};
use serde_json::json;

use crate::bundle::Bundle;
use crate::diagnostics::{DiagnosticCode, error, warning};
use crate::engine::Engine;
use crate::identity::Domain;
use crate::journal::{Evaluation, EvaluationStatus, JournalEntry, ReplayPrefix};
use crate::limits::{Interrupt, Limits};

pub struct SimulationRun {
    pub response: WorkflowSimulateResponse,
    pub evaluation: Evaluation,
    pub prefix: ReplayPrefix,
}

pub fn simulation_status(status: EvaluationStatus) -> WorkflowSimulationStatus {
    match status {
        EvaluationStatus::Completed => WorkflowSimulationStatus::Completed,
        EvaluationStatus::Waiting => WorkflowSimulationStatus::AwaitingFixture,
        EvaluationStatus::Failed => WorkflowSimulationStatus::Failed,
        EvaluationStatus::Unknown => WorkflowSimulationStatus::Unknown,
        EvaluationStatus::Stopped => WorkflowSimulationStatus::Stopped,
        EvaluationStatus::BudgetLimited => WorkflowSimulationStatus::BudgetLimited,
        EvaluationStatus::Error => WorkflowSimulationStatus::Error,
        EvaluationStatus::Invalid => WorkflowSimulationStatus::Invalid,
        EvaluationStatus::Cancelled => WorkflowSimulationStatus::Cancelled,
    }
}

pub fn scenario_digest(request: &WorkflowSimulateRequest) -> String {
    let scenario = serde_json::to_value(&request.scenario).unwrap_or_default();
    let limits = serde_json::to_value(&request.limits).unwrap_or_default();
    workflow_json_digest(json!({
        "semantics": request.bundle.semantics_version.as_str(),
        "inputs": request.inputs,
        "scenario": scenario,
        "limits": limits,
    }))
}

pub fn simulate(
    request: &WorkflowSimulateRequest,
    interrupt: &Interrupt,
) -> WorkflowSimulateResponse {
    let (evaluation, unused) = evaluate_scenario(request, interrupt, None);
    respond(request, Cow::Owned(evaluation), unused)
}

pub fn run_simulation(request: &WorkflowSimulateRequest, interrupt: &Interrupt) -> SimulationRun {
    let mut journal = Vec::new();
    let (evaluation, unused) = evaluate_scenario(request, interrupt, Some(&mut journal));
    let intents = evaluation
        .operations
        .iter()
        .map(|operation| (operation.key.clone(), operation.intent.clone()))
        .collect();
    SimulationRun {
        response: respond(request, Cow::Borrowed(&evaluation), unused),
        evaluation,
        prefix: ReplayPrefix { intents, journal },
    }
}

fn evaluate_scenario(
    request: &WorkflowSimulateRequest,
    interrupt: &Interrupt,
    journal: Option<&mut Vec<JournalEntry>>,
) -> (Evaluation, Vec<WorkflowUnusedFixture>) {
    let limits = Limits::with_max_operations(request.limits.max_operations);
    let mut unused = Vec::new();
    let evaluation = match Bundle::capture(&request.bundle, &limits) {
        Err(rejected) => Evaluation {
            bundle_digest: rejected.digest,
            program: None,
            status: EvaluationStatus::Invalid,
            operations: Vec::new(),
            deliveries: Vec::new(),
            applied: 0,
            diagnostics: rejected.diagnostics,
            result: None,
        },
        Ok(bundle) => match Engine::load(
            &bundle,
            Domain::Simulation,
            &request.inputs,
            &limits,
            interrupt,
        ) {
            Err(halt) => halt.into_evaluation(bundle.digest()),
            Ok(mut engine) => {
                let applied = if request.scenario.len() > limits.max_fixtures {
                    engine.halt(
                        EvaluationStatus::Invalid,
                        error(
                            DiagnosticCode::FixtureLimit,
                            format!(
                                "The scenario has {} fixtures; at most {} are allowed.",
                                request.scenario.len(),
                                limits.max_fixtures
                            ),
                            None,
                        ),
                    );
                    0
                } else {
                    simulate_fixtures(&mut engine, request, journal, &mut unused)
                };
                engine.finish(applied)
            }
        },
    };
    (evaluation, unused)
}

fn simulate_fixtures(
    engine: &mut Engine,
    request: &WorkflowSimulateRequest,
    mut journal: Option<&mut Vec<JournalEntry>>,
    unused: &mut Vec<WorkflowUnusedFixture>,
) -> usize {
    engine.begin(&request.inputs, None, Default::default());
    engine.drive();
    let mut applied = 0;
    for (index, fixture) in request.scenario.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        if engine.is_halted() {
            unused.push(WorkflowUnusedFixture {
                index: position,
                reason: "The simulation stopped before this fixture.".to_owned(),
            });
            continue;
        }
        if engine.is_finished() {
            unused.push(WorkflowUnusedFixture {
                index: position,
                reason: "The workflow finished before this fixture.".to_owned(),
            });
            continue;
        }
        let target =
            engine.locate_fixture(&fixture.branch_path, &fixture.action_id, fixture.occurrence);
        if let Some((_, _, _, WorkflowOperationStatus::BudgetLimited)) = target {
            unused.push(WorkflowUnusedFixture {
                index: position,
                reason:
                    "The operation was not started because the run reached its operation budget."
                        .to_owned(),
            });
            continue;
        }
        let Some((operation, intent, attempt, _)) = target else {
            let reason = if unused.is_empty() {
                format!(
                    "No pending operation matches {} occurrence {} on this branch; check the fixture order.",
                    fixture.action_id, fixture.occurrence
                )
            } else {
                "An earlier fixture was not applied.".to_owned()
            };
            unused.push(WorkflowUnusedFixture {
                index: position,
                reason,
            });
            continue;
        };
        if !unused.is_empty() {
            unused.push(WorkflowUnusedFixture {
                index: position,
                reason: "An earlier fixture was not applied.".to_owned(),
            });
            continue;
        }
        let entry = JournalEntry {
            operation,
            intent,
            attempt,
            observation: fixture.observation.clone(),
            agent_chat_id: None,
            admitted_turn_id: None,
            checkpoint: None,
            occurrence_id: None,
        };
        match engine.apply(&entry) {
            Ok(()) => {
                applied += 1;
                if let Some(journal) = journal.as_mut() {
                    journal.push(entry);
                }
                engine.restart_subscriber_count();
                engine.drive();
            }
            Err(rejection) => {
                engine.reject(rejection, &format!("Fixture {index}: "));
            }
        }
    }
    applied
}

fn respond(
    request: &WorkflowSimulateRequest,
    evaluation: Cow<'_, Evaluation>,
    unused_fixtures: Vec<WorkflowUnusedFixture>,
) -> WorkflowSimulateResponse {
    let program = evaluation.program.as_ref();
    let mut choice_bytes: BTreeMap<&str, usize> = BTreeMap::new();
    let mut remaining = MAX_PENDING_BYTES;
    let mut pending = Vec::new();
    let mut truncated = false;
    for operation in evaluation.frontier() {
        let choices: &[WorkflowChoice] = match operation.request.kind {
            WorkflowOperationKind::UserDecision => program
                .and_then(|program| {
                    program
                        .actions
                        .iter()
                        .find(|action| action.id == operation.request.action_id)
                })
                .map_or(&[], |action| action.choices.as_slice()),
            _ => &[],
        };
        let shared = if choices.is_empty() {
            0
        } else {
            *choice_bytes
                .entry(operation.request.action_id.as_str())
                .or_insert_with(|| {
                    serde_json::to_string(choices).map_or(usize::MAX, |encoded| encoded.len())
                })
        };
        let prompt = operation
            .request
            .data
            .get("prompt")
            .and_then(serde_json::Value::as_str);
        let cost = WORKFLOW_PENDING_ENTRY_BYTES
            .saturating_add(prompt.map_or(0, |s| {
                serde_json::to_string(s).map_or(usize::MAX, |s| s.len())
            }))
            .saturating_add(operation.trace.id.len())
            .saturating_add(operation.key.branch_path.iter().map(String::len).sum())
            .saturating_add(operation.request.action_id.len())
            .saturating_add(shared);
        if cost > remaining {
            truncated = true;
            break;
        }
        remaining -= cost;
        pending.push(WorkflowPendingFixture {
            prompt: prompt.map(str::to_owned),
            pending_bypass: None,
            operation_id: operation.trace.id.clone(),
            branch_path: operation.key.branch_path.clone(),
            action_id: operation.request.action_id.clone(),
            occurrence: operation.request.occurrence,
            kind: operation.request.kind,
            choices: choices.to_vec(),
            accepts: operation.accepts.clone(),
        });
    }
    let status = simulation_status(evaluation.status);
    let (bundle_digest, trace, mut diagnostics, result) = match evaluation {
        Cow::Owned(evaluation) => (
            evaluation.bundle_digest,
            evaluation
                .operations
                .into_iter()
                .map(|operation| operation.trace)
                .collect(),
            evaluation.diagnostics,
            evaluation.result,
        ),
        Cow::Borrowed(evaluation) => (
            evaluation.bundle_digest.clone(),
            evaluation
                .operations
                .iter()
                .map(|operation| operation.trace.clone())
                .collect(),
            evaluation.diagnostics.clone(),
            evaluation.result.clone(),
        ),
    };
    if truncated {
        diagnostics.push(warning(
            DiagnosticCode::PendingTruncated,
            format!(
                "Only the first {} pending operations are listed; supply fixtures for them to see the rest.",
                pending.len()
            ),
            None,
        ));
    }
    WorkflowSimulateResponse {
        kind: WorkflowSimulationKind::Simulation,
        draft_revision: request.draft_revision,
        bundle_digest,
        scenario_digest: scenario_digest(request),
        status,
        pending,
        trace,
        diagnostics,
        unused_fixtures,
        truncated,
        result,
    }
}
