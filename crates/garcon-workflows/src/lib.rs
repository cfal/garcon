mod bundle;
mod data;
mod declarations;
mod diagnostics;
mod engine;
mod identity;
mod journal;
mod limits;
mod output;
mod sandbox;
mod simulation;

use garcon_contract::workflows::{
    WorkflowData, WorkflowProgram, WorkflowSemanticsVersion, WorkflowSimulateRequest,
    WorkflowSimulateResponse, WorkflowValidateRequest, WorkflowValidateResponse,
};

pub use bundle::{Bundle, BundleRejected, bundle_digest};
pub use diagnostics::DiagnosticCode;
pub use identity::{
    Checkpoint, CheckpointOrigin, Domain, IntentDigest, OperationKey, each_segment,
    parallel_segment,
};
pub use journal::{
    Delivery, EvaluatedOperation, Evaluation, EvaluationRequest, EvaluationStatus, JournalEntry,
    OperationRequest, ReplayPrefix, Subscription,
};
pub use limits::{Interrupt, Limits};
pub use output::SuccessfulOutput;
pub use simulation::{
    MAX_PENDING_BYTES, SimulationRun, run_simulation, scenario_digest, simulation_status,
};

use engine::Engine;

pub const SEMANTICS_VERSION: &str = WorkflowSemanticsVersion::V1.as_str();

pub fn check_signal(
    program: &WorkflowProgram,
    action_id: &str,
    signal_id: &str,
    item_key: &str,
    data: &WorkflowData,
) -> Result<(), String> {
    engine::check_signal_item(
        program,
        action_id,
        signal_id,
        item_key,
        data,
        Limits::SERVER.max_value_bytes,
    )
}

pub fn validate(
    request: &WorkflowValidateRequest,
    interrupt: &Interrupt,
) -> WorkflowValidateResponse {
    let (bundle_digest, program, diagnostics) =
        match Bundle::capture(&request.bundle, &Limits::SERVER) {
            Err(rejected) => (rejected.digest, None, rejected.diagnostics),
            Ok(bundle) => {
                let (program, diagnostics) =
                    match Engine::load(&bundle, Domain::Simulation, &Limits::SERVER, interrupt) {
                        Ok(engine) => (Some(engine.into_program()), Vec::new()),
                        Err(halt) => (halt.program, halt.diagnostics),
                    };
                (bundle.digest().to_owned(), program, diagnostics)
            }
        };
    WorkflowValidateResponse {
        draft_revision: request.draft_revision,
        bundle_digest,
        program,
        diagnostics,
    }
}

pub fn simulate(
    request: &WorkflowSimulateRequest,
    interrupt: &Interrupt,
) -> WorkflowSimulateResponse {
    run_simulation(request, interrupt).response
}

pub fn evaluate(request: EvaluationRequest<'_>) -> Evaluation {
    let limits = request.limits.clamped();
    let mut engine = match Engine::load(request.bundle, request.domain, &limits, request.interrupt)
    {
        Ok(engine) => engine,
        Err(halt) => return halt.into_evaluation(request.bundle.digest()),
    };
    engine.begin(request.inputs, request.prefix.intents.clone());
    engine.drive();
    let mut applied = 0;
    for entry in &request.prefix.journal {
        if engine.is_halted() {
            break;
        }
        match engine.apply(entry) {
            Ok(()) => {
                applied += 1;
                engine.drive();
            }
            Err(rejection) => {
                engine.reject(rejection, &format!("Journal entry {applied}: "));
                break;
            }
        }
    }
    engine.finish(applied)
}
