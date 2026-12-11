mod bundle;
mod canonical;
mod diagnostics;
mod identity;
mod journal;
mod limits;

use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowSimulationKind,
    WorkflowSimulationStatus, WorkflowValidateRequest, WorkflowValidateResponse,
};

pub use bundle::{Bundle, BundleRejected, bundle_digest};
pub use diagnostics::DiagnosticCode;
pub use identity::{
    Checkpoint, CheckpointOrigin, Domain, IntentDigest, OperationKey, each_segment,
    parallel_segment,
};
pub use journal::{
    EvaluatedOperation, Evaluation, EvaluationRequest, EvaluationStatus, JournalEntry,
    OperationRequest, ReplayPrefix, Subscription,
};
pub use limits::{Interrupt, Limits};

pub const SEMANTICS_VERSION: &str = "garcon-workflows/1 lua-5.4";

pub fn validate(request: &WorkflowValidateRequest, _interrupt: &Interrupt) -> WorkflowValidateResponse {
    let diagnostics = match Bundle::capture(&request.bundle, &Limits::SERVER) {
        Ok(_) => Vec::new(),
        Err(rejected) => rejected.diagnostics,
    };
    WorkflowValidateResponse {
        draft_revision: request.draft_revision,
        bundle_digest: bundle_digest(&request.bundle),
        program: None,
        diagnostics,
    }
}

pub fn simulate(request: &WorkflowSimulateRequest, _interrupt: &Interrupt) -> WorkflowSimulateResponse {
    WorkflowSimulateResponse {
        kind: WorkflowSimulationKind::Simulation,
        draft_revision: request.draft_revision,
        bundle_digest: bundle_digest(&request.bundle),
        scenario_digest: String::new(),
        status: WorkflowSimulationStatus::Invalid,
        pending: Vec::new(),
        trace: Vec::new(),
        diagnostics: Vec::new(),
        unused_fixtures: Vec::new(),
        truncated: false,
        result: None,
    }
}

pub fn evaluate(request: EvaluationRequest<'_>) -> Evaluation {
    Evaluation {
        bundle_digest: request.bundle.digest().to_owned(),
        program: None,
        status: EvaluationStatus::Invalid,
        operations: Vec::new(),
        applied: 0,
        diagnostics: Vec::new(),
        result: None,
    }
}
