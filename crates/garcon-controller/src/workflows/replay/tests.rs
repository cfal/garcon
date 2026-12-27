use garcon_contract::workflows::{WorkflowCause, WorkflowData, WorkflowTraceOperation};
use garcon_workflows::OperationRequest;
use serde_json::json;

use super::*;

fn domain() -> Domain {
    Domain::Live {
        run_id: "test".into(),
        launch_digest: "launch".into(),
    }
}

fn recorded() -> OperationRecord {
    OperationRecord {
        id: "run/test/1".into(),
        origin: OperationOrigin::Program,
        branch_path: Vec::new(),
        sequence: 1,
        action_id: "write".into(),
        occurrence: 1,
        kind: WorkflowOperationKind::Agent,
        status: WorkflowOperationStatus::Completed,
        intent_digest: "digest".into(),
        data: WorkflowData::new(),
        fork_source: None,
        causes: vec![WorkflowCause::Entry],
        source: None,
        attempts: 1,
        result_sequence: Some(1),
        created_version: 2,
    }
}

fn event(sequence: u64, event: JournalEventKind) -> JournalEvent {
    JournalEvent {
        sequence,
        version: sequence + 2,
        at: "timestamp".into(),
        event,
    }
}

fn succeeded() -> JournalEvent {
    event(
        1,
        JournalEventKind::Succeeded {
            operation_id: recorded().id,
            attempt: 1,
            result: json!({"text":"Synthetic draft"}),
            checkpoint_id: Some("run/test/1/checkpoint/1".into()),
            reconciled: false,
        },
    )
}

fn evaluated(op: &OperationRecord) -> EvaluatedOperation {
    EvaluatedOperation {
        key: key(op),
        intent: IntentDigest(op.intent_digest.clone()),
        request: OperationRequest {
            kind: op.kind,
            action_id: op.action_id.clone(),
            occurrence: op.occurrence,
            data: op.data.clone(),
            fork_source: None,
            subscription: None,
        },
        accepts: vec![],
        next_attempt: 1,
        checkpoint: None,
        delivery: None,
        trace: WorkflowTraceOperation {
            answered_by: None,
            resolved_settings: None,
            turn: None,
            receipt: None,
            id: op.id.clone(),
            kind: op.kind,
            branch_path: op.branch_path.clone(),
            action_id: op.action_id.clone(),
            occurrence: op.occurrence,
            status: op.status,
            data: op.data.clone(),
            result: None,
            attempts: vec![],
            causes: op.causes.clone(),
            fork_from: None,
            source: None,
        },
    }
}

fn evaluation(operations: Vec<EvaluatedOperation>) -> Evaluation {
    Evaluation {
        bundle_digest: "bundle".into(),
        program: None,
        status: EvaluationStatus::Waiting,
        operations,
        deliveries: vec![],
        applied: 1,
        diagnostics: vec![],
        result: None,
    }
}

#[test]
fn accepted_evidence_keeps_exact_attempt_and_does_not_create_a_new_dispatch() {
    let ops = [recorded()];
    let h = history(&domain(), &ops, &[succeeded()]).unwrap();
    let [entry] = h.prefix.journal.as_slice() else {
        panic!("expected one observation")
    };
    assert_eq!(entry.attempt, 1);
    assert_eq!(entry.checkpoint.as_deref(), Some("run/test/1/checkpoint/1"));
    assert_eq!(
        entry.observation,
        WorkflowObservation::Agent {
            text: "Synthetic draft".into()
        }
    );
    assert!(
        commit_frontier(&domain(), 3, &h, &evaluation(vec![evaluated(&ops[0])]))
            .unwrap()
            .is_none()
    );
}

#[test]
fn missing_evidence_and_changed_calls_cannot_admit_even_an_independent_sibling() {
    let ops = [recorded()];
    let mut gap = succeeded();
    gap.sequence = 2;
    assert!(history(&domain(), &ops, &[gap]).is_err());
    let h = history(&domain(), &ops, &[succeeded()]).unwrap();
    let mut changed = evaluated(&ops[0]);
    changed.request.action_id = "different".into();
    let mut sibling = evaluated(&ops[0]);
    sibling.key.sequence += 1;
    sibling.trace.id = domain().operation_id(&sibling.key);
    assert!(commit_frontier(&domain(), 3, &h, &evaluation(vec![sibling, changed])).is_err());
    assert!(history(&Domain::Simulation, &ops, &[]).is_err());
}

#[test]
fn agent_and_shell_settlement_require_their_distinct_proofs() {
    assert!(success(WorkflowOperationKind::Fork, &json!({"text":"draft"}), false).is_err());
    assert!(success(WorkflowOperationKind::Agent, &json!({}), true).is_err());
    assert!(success(WorkflowOperationKind::Agent, &json!({"text":""}), true).is_ok());
    assert!(
        success(
            WorkflowOperationKind::Shell,
            &json!({"exit_code":0,"complete":false,"output":"partial"}),
            false
        )
        .is_err()
    );
    assert!(
        success(
            WorkflowOperationKind::Shell,
            &json!({"exit_code":1,"complete":true,"output":"error"}),
            false
        )
        .is_err()
    );
    assert!(
        success(
            WorkflowOperationKind::UserDecision,
            &json!({"text":"yes"}),
            true
        )
        .is_err()
    );
}

#[test]
fn a_waiting_sibling_cannot_turn_a_limited_operation_into_a_claimable_intent() {
    let h = history(&domain(), &[], &[]).unwrap();
    let mut waiting = evaluated(&recorded());
    waiting.trace.status = WorkflowOperationStatus::Pending;
    let mut limited = evaluated(&recorded());
    limited.key.branch_path.push("other".into());
    limited.trace.id = domain().operation_id(&limited.key);
    limited
        .trace
        .branch_path
        .clone_from(&limited.key.branch_path);
    limited.trace.status = WorkflowOperationStatus::BudgetLimited;
    let mut outcome = evaluation(vec![waiting, limited]);
    outcome.applied = 0;
    assert!(
        commit_frontier(&domain(), 1, &h, &outcome)
            .unwrap_err()
            .message
            .contains("1000")
    );
    let diagnostic = WorkflowDiagnostic {
        severity: WorkflowSeverity::Warning,
        code: garcon_workflows::DiagnosticCode::OperationBudget
            .as_str()
            .into(),
        message: "The workflow exceeds 1000 operations.".into(),
        source: None,
    };
    outcome.diagnostics.push(diagnostic.clone());
    assert_eq!(
        commit_frontier(&domain(), 1, &h, &outcome).unwrap_err(),
        diagnostic
    );
}

#[test]
fn replay_rejects_a_success_that_substitutes_a_different_accepted_turn() {
    use garcon_contract::workflows::{WorkflowDelivery, WorkflowTurnKind, WorkflowTurnReceipt};
    let mut op = recorded();
    op.kind = WorkflowOperationKind::StartAgent;
    let receipt = WorkflowTurnReceipt {
        chat_id: "1700000000000001".into(),
        turn_id: "first".into(),
        receipt_id: "request".into(),
        kind: WorkflowTurnKind::Chat,
        delivery: WorkflowDelivery::Started,
    };
    let first = event(
        1,
        JournalEventKind::TurnConfirmed {
            operation_id: op.id.clone(),
            attempt: 1,
            receipt: receipt.clone(),
        },
    );
    let saved = |turn: &str| {
        event(
            2,
            JournalEventKind::Succeeded {
                operation_id: op.id.clone(),
                attempt: 1,
                result: json!(WorkflowTurnReceipt {
                    turn_id: turn.into(),
                    ..receipt.clone()
                }),
                checkpoint_id: None,
                reconciled: false,
            },
        )
    };
    let ops = [op.clone()];
    let matched = history(&domain(), &ops, &[first.clone(), saved("first")]).unwrap();
    assert_eq!(matched.prefix.journal.len(), 1);
    assert!(history(&domain(), &ops, &[first, saved("second")]).is_err());
}
