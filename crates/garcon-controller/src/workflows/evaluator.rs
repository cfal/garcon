use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowValidateRequest,
    WorkflowValidateResponse,
};
use garcon_workflows::Interrupt;

pub(crate) trait WorkflowEvaluator: Send + Sync {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowValidateResponse;

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowSimulateResponse;
}

pub(crate) struct LuaWorkflowEvaluator;

impl WorkflowEvaluator for LuaWorkflowEvaluator {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowValidateResponse {
        garcon_workflows::validate(request, interrupt)
    }

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        interrupt: &Interrupt,
    ) -> WorkflowSimulateResponse {
        garcon_workflows::simulate(request, interrupt)
    }
}
