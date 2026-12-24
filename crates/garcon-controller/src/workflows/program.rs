use std::sync::Arc;

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowData, WorkflowTarget, WorkflowValidateRequest, WorkflowValidateResponse,
};
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

use super::{
    authoring::AUTHORING_BUDGET, evaluation_worker::EvaluationWorker, evaluator::WorkflowEvaluator,
};

struct Validation {
    request: WorkflowValidateRequest,
    target: Option<WorkflowTarget>,
    inputs: Option<WorkflowData>,
}

pub(crate) struct ProgramValidator {
    worker: EvaluationWorker<Validation, (WorkflowValidateResponse, WorkflowBundle)>,
}

impl ProgramValidator {
    pub(crate) fn new(evaluator: Arc<dyn WorkflowEvaluator>) -> Self {
        Self {
            worker: EvaluationWorker::new(
                "workflow-launch-program",
                "Workflow launch validation",
                AUTHORING_BUDGET,
                move |job: Validation, interrupt| {
                    let response = evaluator.validate(
                        &job.request,
                        job.target,
                        job.inputs.as_ref(),
                        interrupt,
                    );
                    (response, job.request.bundle)
                },
            ),
        }
    }

    pub(crate) async fn validate(
        &self,
        bundle: WorkflowBundle,
        launch: Option<(&WorkflowTarget, &WorkflowData)>,
        signal: &CancellationToken,
    ) -> ExecutorResult<(WorkflowValidateResponse, WorkflowBundle)> {
        let result = self
            .worker
            .run(
                Validation {
                    request: WorkflowValidateRequest {
                        draft_revision: 0,
                        bundle,
                    },
                    target: launch.map(|(target, _)| target.clone()),
                    inputs: launch.map(|(_, inputs)| inputs.clone()),
                },
                signal,
            )
            .await?;
        if super::evaluator::unavailable(&result.0.diagnostics) {
            return Err(super::evaluation_worker::unavailable().into());
        }
        Ok(result)
    }

    pub(crate) async fn close(&self) {
        self.worker.close_and_join().await;
    }
}
