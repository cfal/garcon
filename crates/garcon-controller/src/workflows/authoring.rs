use std::{error::Error, sync::Arc, time::Duration};

use async_trait::async_trait;
use garcon_contract::{
    error_codes::ErrorCode,
    workflows::{WorkflowSimulateRequest, WorkflowValidateRequest},
};
use garcon_http::{
    json_codec::{
        EncodeError, EncodedJson, JsonBody, SendError, decode_json_body, encode_json_bounded,
    },
    routes::workflows::{REPLY_LIMIT, WorkflowAuthoring, WorkflowRequest, reply_too_large},
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_workflows::{Interrupt, Limits};
use serde::Serialize;

use super::{
    evaluation_worker::{EvaluationBudget, EvaluationWorker},
    evaluator::WorkflowEvaluator,
};

pub(crate) const AUTHORING_BUDGET: EvaluationBudget = EvaluationBudget {
    queue_wait: Duration::from_secs(2),
    deadline: Duration::from_secs(Limits::SERVER.wall_clock.as_secs() + 1),
    grace: Duration::from_secs(2),
    queued: 4,
};

pub(crate) const MAX_INPUT_BYTES: usize = 256 << 10;
pub(crate) const MAX_FIXTURE_BYTES: usize = 256 << 10;
pub(crate) const MAX_SCENARIO_BYTES: usize = 1 << 20;
pub(crate) const MAX_FIXTURES: usize = 1024;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct RequestTooLarge(String);

enum AuthoringJob {
    Validate(JsonBody),
    Simulate(JsonBody),
}

type AuthoringReply = Result<EncodedJson, SendError>;

fn encoded_len<T: Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |encoded| encoded.len())
}

fn check_simulation(request: &WorkflowSimulateRequest) -> Result<(), RequestTooLarge> {
    if encoded_len(&request.inputs) > MAX_INPUT_BYTES {
        return Err(RequestTooLarge(format!(
            "Workflow inputs can be at most {MAX_INPUT_BYTES} bytes."
        )));
    }
    if request.scenario.len() > MAX_FIXTURES {
        return Err(RequestTooLarge(format!(
            "A scenario can have at most {MAX_FIXTURES} fixtures."
        )));
    }
    let mut total = 0usize;
    for fixture in &request.scenario {
        let bytes = encoded_len(fixture);
        if bytes > MAX_FIXTURE_BYTES {
            return Err(RequestTooLarge(format!(
                "A scenario fixture can be at most {MAX_FIXTURE_BYTES} bytes."
            )));
        }
        total = total.saturating_add(bytes);
    }
    if total > MAX_SCENARIO_BYTES {
        return Err(RequestTooLarge(format!(
            "A scenario can be at most {MAX_SCENARIO_BYTES} bytes."
        )));
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("Workflow evaluator unavailable")]
struct Unavailable;
fn evaluate(
    evaluator: &dyn WorkflowEvaluator,
    job: AuthoringJob,
    interrupt: &Interrupt,
) -> AuthoringReply {
    let code = ErrorCode::WORKFLOW_VALIDATION_FAILED.as_str();
    match job {
        AuthoringJob::Validate(body) => {
            let request: WorkflowValidateRequest = decode_json_body(&body, code)?;
            drop(body);
            let response = evaluator.validate(&request, None, None, interrupt);
            drop(request);
            if super::evaluator::unavailable(&response.diagnostics) {
                return Err(Unavailable.into());
            }
            Ok(encode_json_bounded(&response, REPLY_LIMIT.bytes)?)
        }
        AuthoringJob::Simulate(body) => {
            let request: WorkflowSimulateRequest = decode_json_body(&body, code)?;
            drop(body);
            check_simulation(&request)?;
            let response = evaluator.simulate(&request, interrupt);
            drop(request);
            if super::evaluator::unavailable(&response.diagnostics) {
                return Err(Unavailable.into());
            }
            Ok(encode_json_bounded(&response, REPLY_LIMIT.bytes)?)
        }
    }
}

fn reply_error(error: SendError) -> Box<dyn Error> {
    if error.is::<Unavailable>() {
        return super::evaluation_worker::unavailable().into();
    }
    if let Some(EncodeError::TooLarge { .. }) = error.downcast_ref::<EncodeError>() {
        return reply_too_large(REPLY_LIMIT.bytes).into();
    }
    if let Some(RequestTooLarge(message)) = error.downcast_ref::<RequestTooLarge>() {
        return DomainError::new(ErrorCode::WORKFLOW_REQUEST_TOO_LARGE, message, 413, false).into();
    }
    error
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
                move |job, interrupt| evaluate(evaluator.as_ref(), job, interrupt),
            ),
        }
    }

    pub(crate) async fn close(&self) {
        self.worker.close_and_join().await;
    }

    async fn run(
        &self,
        request: &WorkflowRequest,
        job: AuthoringJob,
    ) -> ExecutorResult<EncodedJson> {
        self.worker
            .run(job, request.signal())
            .await?
            .map_err(reply_error)
    }
}

#[async_trait(?Send)]
impl WorkflowAuthoring for WorkflowAuthoringService {
    async fn validate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson> {
        self.run(request, AuthoringJob::Validate(body)).await
    }

    async fn simulate(
        &self,
        request: &WorkflowRequest,
        body: JsonBody,
    ) -> ExecutorResult<EncodedJson> {
        self.run(request, AuthoringJob::Simulate(body)).await
    }
}

#[cfg(test)]
mod tests;
