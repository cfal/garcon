use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowValidateRequest,
    WorkflowValidateResponse,
};
use garcon_workflows::Interrupt;

pub(super) fn unavailable(diagnostics: &[garcon_contract::workflows::WorkflowDiagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|d| d.code == garcon_workflows::DiagnosticCode::EvaluatorUnavailable.as_str())
}

pub(crate) trait WorkflowEvaluator: Send + Sync {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        target: Option<garcon_contract::workflows::WorkflowTarget>,
        inputs: Option<&garcon_contract::workflows::WorkflowData>,
        interrupt: &Interrupt,
    ) -> WorkflowValidateResponse;

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowSimulateResponse;
}

pub(crate) struct MontyWorkflowEvaluator;

impl WorkflowEvaluator for MontyWorkflowEvaluator {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        target: Option<garcon_contract::workflows::WorkflowTarget>,
        inputs: Option<&garcon_contract::workflows::WorkflowData>,
        interrupt: &Interrupt,
    ) -> WorkflowValidateResponse {
        garcon_workflows::validate_for_target(request, target, inputs, interrupt)
    }

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowSimulateResponse {
        garcon_workflows::simulate(request, interrupt)
    }
}
