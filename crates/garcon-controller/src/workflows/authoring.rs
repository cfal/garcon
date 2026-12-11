use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use garcon_contract::workflows::{
    WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowValidateRequest,
    WorkflowValidateResponse,
};
use garcon_http::routes::workflows::{WorkflowAuthoring, WorkflowRequest};
use garcon_interface::resources::ExecutorResult;

use super::{
    evaluation_worker::{EvaluationBudget, EvaluationWorker, unavailable},
    evaluator::WorkflowEvaluator,
    limits::{MAX_SIMULATED_OPERATIONS, check_bundle, check_scenario_length},
};

pub(crate) const AUTHORING_BUDGET: EvaluationBudget = EvaluationBudget {
    deadline: Duration::from_secs(5),
    grace: Duration::from_secs(2),
    queued: 4,
};

enum AuthoringJob {
    Validate(WorkflowValidateRequest),
    Simulate(WorkflowSimulateRequest),
}

enum AuthoringReply {
    Validated(WorkflowValidateResponse),
    Simulated(WorkflowSimulateResponse),
}

pub(crate) struct WorkflowAuthoringService {
    worker: EvaluationWorker<AuthoringJob, AuthoringReply>,
}

impl WorkflowAuthoringService {
    pub(crate) fn new(evaluator: Arc<dyn WorkflowEvaluator>, budget: EvaluationBudget) -> Self {
        Self {
            worker: EvaluationWorker::new(
                "workflow-authoring",
                "Workflow authoring",
                budget,
                move |job, interrupt| match job {
                    AuthoringJob::Validate(request) => {
                        AuthoringReply::Validated(evaluator.validate(&request, interrupt))
                    }
                    AuthoringJob::Simulate(request) => {
                        AuthoringReply::Simulated(evaluator.simulate(&request, interrupt))
                    }
                },
            ),
        }
    }

    pub(crate) async fn close(&self) {
        self.worker.close_and_join().await;
    }
}

#[async_trait(?Send)]
impl WorkflowAuthoring for WorkflowAuthoringService {
    async fn validate(
        &self,
        request: &WorkflowRequest,
        body: WorkflowValidateRequest,
    ) -> ExecutorResult<WorkflowValidateResponse> {
        check_bundle(&body.bundle)?;
        match self
            .worker
            .run(AuthoringJob::Validate(body), request.signal())
            .await?
        {
            AuthoringReply::Validated(response) => Ok(response),
            AuthoringReply::Simulated(_) => Err(unavailable().into()),
        }
    }

    async fn simulate(
        &self,
        request: &WorkflowRequest,
        mut body: WorkflowSimulateRequest,
    ) -> ExecutorResult<WorkflowSimulateResponse> {
        check_bundle(&body.bundle)?;
        check_scenario_length(body.scenario.len())?;
        body.limits.max_operations = body.limits.max_operations.min(MAX_SIMULATED_OPERATIONS);
        match self
            .worker
            .run(AuthoringJob::Simulate(body), request.signal())
            .await?
        {
            AuthoringReply::Simulated(response) => Ok(response),
            AuthoringReply::Validated(_) => Err(unavailable().into()),
        }
    }
}

#[cfg(test)]
mod tests;
