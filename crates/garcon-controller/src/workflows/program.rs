use std::sync::Arc;

use garcon_contract::workflows::{
    WorkflowBundle, WorkflowData, WorkflowTarget, WorkflowValidateRequest, WorkflowValidateResponse,
};
use garcon_interface::resources::ExecutorResult;
use tokio_util::sync::CancellationToken;

use super::{
    authoring::AUTHORING_BUDGET, evaluation_worker::EvaluationWorker, evaluator::WorkflowEvaluator,
};

pub(crate) type Inspection = Vec<(
    String,
    Result<Vec<garcon_contract::workflows::calls::WorkflowCall>, (u32, String)>,
)>;

struct Validation {
    inspect: bool,
    request: WorkflowValidateRequest,
    target: Option<WorkflowTarget>,
    inputs: Option<WorkflowData>,
}

pub(crate) struct ProgramValidator {
    pub(super) input_schemas: std::cell::RefCell<
        std::collections::BTreeMap<String, garcon_contract::workflows::WorkflowSchema>,
    >,
    worker: EvaluationWorker<Validation, (WorkflowValidateResponse, WorkflowBundle, Inspection)>,
}

impl ProgramValidator {
    pub(crate) fn new(evaluator: Arc<dyn WorkflowEvaluator>) -> Self {
        Self {
            input_schemas: Default::default(),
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
                    let mut calls = Vec::new();
                    if job.inspect {
                        for (file, source) in &job.request.bundle.files {
                            if file.ends_with(".py") {
                                calls.push((
                                    file.clone(),
                                    garcon_contract::workflows::calls::inspect(source),
                                ));
                            }
                        }
                    }
                    (response, job.request.bundle, calls)
                },
            ),
        }
    }

    pub(crate) async fn validate(
        &self,
        bundle: WorkflowBundle,
        launch: Option<(&WorkflowTarget, &WorkflowData)>,
        signal: &CancellationToken,
        inspect: bool,
    ) -> ExecutorResult<(WorkflowValidateResponse, WorkflowBundle, Inspection)> {
        let mut result = self
            .worker
            .run(
                Validation {
                    inspect,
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
        if super::runs::first_error(&result.0.diagnostics).is_some() {
            result.0.program = None;
        }
        Ok(result)
    }

    pub(crate) async fn close(&self) {
        self.worker.close_and_join().await;
    }
}
