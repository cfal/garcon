use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowValidateRequest,
    WorkflowValidateResponse,
};

use super::evaluation_worker::EvaluationInterrupt;

pub(crate) trait WorkflowEvaluator: Send + Sync {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        interrupt: &EvaluationInterrupt<'_>,
    ) -> WorkflowValidateResponse;

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        interrupt: &EvaluationInterrupt<'_>,
    ) -> WorkflowSimulateResponse;
}
