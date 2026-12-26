use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowData, WorkflowDiagnostic, WorkflowObservationKind,
    WorkflowOperationKind, WorkflowOperationStatus, WorkflowProgram, WorkflowSemanticsVersion,
    WorkflowSeverity,
};
use garcon_stores::workflows::records::{JournalCommit, JournalEvent, OperationRecord};
use garcon_workflows::{Bundle, Domain, EvaluationRequest, EvaluationStatus, Interrupt, Limits};

use super::super::replay::{commit_frontier, history};

pub(super) struct LiveJob {
    pub(super) target: Option<garcon_contract::workflows::WorkflowTarget>,
    pub(super) domain: Domain,
    pub(super) evaluator_version: String,
    pub(super) version: u64,
    pub(super) bundle_digest: String,
    pub(super) pinned_digest: String,
    pub(super) bundle: WorkflowBundle,
    pub(super) approved_program: WorkflowProgram,
    pub(super) inputs: WorkflowData,
    pub(super) operations: Vec<OperationRecord>,
    pub(super) events: Vec<JournalEvent>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Frontier {
    pub(super) commit: Option<JournalCommit>,
    pub(super) pending: Vec<OperationRecord>,
    pub(super) pending_with_receipt: BTreeSet<String>,
    pub(super) approved_commands: BTreeSet<String>,
    pub(super) signals: BTreeMap<String, String>,
    pub(super) closable: Vec<ClosableIntake>,
}

#[derive(Debug, PartialEq)]
pub(super) struct ClosableIntake {
    pub(super) producer: String,
    pub(super) attempt: u32,
    pub(super) signal: String,
}

#[derive(Debug, PartialEq)]
pub(super) enum LiveReply {
    Frontier(Frontier),
    Blocked(WorkflowDiagnostic),
    Interrupted,
    Unavailable,
}

pub(super) fn evaluate_live(job: LiveJob, interrupt: &Interrupt) -> LiveReply {
    let Some(semantics) = WorkflowSemanticsVersion::from_tag(&job.evaluator_version) else {
        return LiveReply::Blocked(blocked(
            "The run was launched with a workflow evaluator this controller does not support.",
        ));
    };
    if job.bundle.semantics_version != semantics {
        return LiveReply::Blocked(blocked(
            "The pinned workflow bundle and run disagree about evaluator semantics.",
        ));
    }
    let bundle = match Bundle::capture(&job.bundle, &Limits::SERVER) {
        Ok(bundle)
            if bundle.digest() == job.bundle_digest && job.bundle_digest == job.pinned_digest =>
        {
            bundle.with_target(job.target).with_inputs(&job.inputs)
        }
        Ok(_) => {
            return LiveReply::Blocked(blocked(
                "The stored workflow source does not match the run's pinned digest.",
            ));
        }
        Err(rejected) => {
            return LiveReply::Blocked(rejected.diagnostics.into_iter().next().unwrap_or_else(
                || blocked("The pinned workflow source can no longer be loaded."),
            ));
        }
    };
    let history = match history(&job.domain, &job.operations, &job.events) {
        Ok(history) => history,
        Err(diagnostic) => return LiveReply::Blocked(diagnostic),
    };
    let evaluation = garcon_workflows::evaluate_approved(
        EvaluationRequest {
            bundle: &bundle,
            inputs: &job.inputs,
            domain: job.domain.clone(),
            prefix: &history.prefix,
            limits: &Limits::SERVER,
            interrupt,
        },
        &job.approved_program,
    );
    if interrupt.is_cancelled()
        || evaluation.status == EvaluationStatus::Cancelled
        || evaluation
            .diagnostics
            .iter()
            .any(|d| d.code == garcon_workflows::DiagnosticCode::DeadlineExceeded.as_str())
    {
        return LiveReply::Interrupted;
    }
    if super::super::evaluator::unavailable(&evaluation.diagnostics) {
        return LiveReply::Unavailable;
    }
    if evaluation.program.as_ref() != Some(&job.approved_program) {
        return LiveReply::Blocked(blocked(
            "The replayed workflow declarations differ from the approved program.",
        ));
    }
    let commit = match commit_frontier(&job.domain, job.version, &history, &evaluation) {
        Ok(commit) => commit,
        Err(diagnostic) => return LiveReply::Blocked(diagnostic),
    };
    let mut frontier = Frontier {
        commit,
        ..Frontier::default()
    };
    for operation in &evaluation.operations {
        let Some(subscription) = &operation.request.subscription else {
            continue;
        };
        let id = job.domain.operation_id(&operation.key);
        if operation.trace.status == WorkflowOperationStatus::Completed
            && operation.accepts.contains(&WorkflowObservationKind::Close)
            && let Some(attempt) = history.recorded_attempts(&operation.key)
        {
            frontier.closable.push(ClosableIntake {
                producer: id.clone(),
                attempt,
                signal: subscription.signal_id.clone(),
            });
        }
        frontier.signals.insert(id, subscription.signal_id.clone());
    }
    frontier.pending_with_receipt = history.pending_with_receipt;
    frontier.approved_commands = history.approved_commands;
    frontier.pending = job
        .operations
        .into_iter()
        .filter(|operation| {
            operation.status == WorkflowOperationStatus::Pending
                && (operation.kind.launches()
                    || matches!(
                        operation.kind,
                        WorkflowOperationKind::Workspace | WorkflowOperationKind::GetTurn
                    ))
        })
        .collect();
    LiveReply::Frontier(frontier)
}

fn blocked(message: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: "workflow-run-blocked".into(),
        message: message.into(),
        source: None,
    }
}
