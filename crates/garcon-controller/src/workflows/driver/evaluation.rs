use std::collections::BTreeMap;

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowData, WorkflowDiagnostic, WorkflowObservationKind,
    WorkflowOperationStatus, WorkflowSemanticsVersion, WorkflowSeverity,
};
use garcon_stores::workflows::records::{JournalCommit, JournalEvent, OperationRecord};
use garcon_workflows::{Bundle, Domain, EvaluationRequest, EvaluationStatus, Interrupt, Limits};

use super::super::replay::{commit_frontier, history};

pub(super) struct LiveJob {
    pub(super) domain: Domain,
    pub(super) evaluator_version: String,
    pub(super) version: u64,
    pub(super) bundle_digest: String,
    pub(super) pinned_digest: String,
    pub(super) bundle: WorkflowBundle,
    pub(super) inputs: WorkflowData,
    pub(super) operations: Vec<OperationRecord>,
    pub(super) events: Vec<JournalEvent>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Frontier {
    pub(super) commit: Option<JournalCommit>,
    pub(super) signals: BTreeMap<String, String>,
    pub(super) closable: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub(super) enum LiveReply {
    Frontier(Frontier),
    Blocked(WorkflowDiagnostic),
    Interrupted,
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
            bundle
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
    let evaluation = garcon_workflows::evaluate(EvaluationRequest {
        bundle: &bundle,
        inputs: &job.inputs,
        domain: job.domain.clone(),
        prefix: &history.prefix,
        limits: &Limits::SERVER,
        interrupt,
    });
    if interrupt.is_cancelled() || evaluation.status == EvaluationStatus::Cancelled {
        return LiveReply::Interrupted;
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
        {
            frontier.closable.push(id.clone());
        }
        frontier.signals.insert(id, subscription.signal_id.clone());
    }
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
