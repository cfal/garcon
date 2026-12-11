use std::sync::Arc;

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowValidateRequest, WorkflowValidateResponse,
};
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

use super::{
    authoring::AUTHORING_BUDGET, evaluation_worker::EvaluationWorker, evaluator::WorkflowEvaluator,
};

pub(crate) struct ProgramValidator {
    worker: EvaluationWorker<WorkflowValidateRequest, (WorkflowValidateResponse, WorkflowBundle)>,
}

impl ProgramValidator {
    pub(crate) fn new(evaluator: Arc<dyn WorkflowEvaluator>) -> Self {
        Self {
            worker: EvaluationWorker::new(
                "workflow-launch-program",
                "Workflow launch validation",
                AUTHORING_BUDGET,
                move |request, interrupt| {
                    let response = evaluator.validate(&request, interrupt);
                    (response, request.bundle)
                },
            ),
        }
    }

    pub(crate) async fn validate(
        &self,
        bundle: WorkflowBundle,
        signal: &CancellationToken,
    ) -> ExecutorResult<(WorkflowValidateResponse, WorkflowBundle)> {
        self.worker
            .run(
                WorkflowValidateRequest {
                    draft_revision: 0,
                    bundle,
                },
                signal,
            )
            .await
    }

    pub(crate) async fn close(&self) {
        self.worker.close_and_join().await;
    }
}
