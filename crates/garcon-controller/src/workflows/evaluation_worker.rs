use std::{
    error::Error,
    rc::Rc,
    sync::Mutex,
    time::{Duration, Instant},
};

use garcon_base::{domain_error::DomainError, errors::abort_error, task_worker::TaskWorker};
use garcon_contract::error_codes::ErrorCode;
use tokio::sync::{Semaphore, TryAcquireError, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy)]
pub(crate) struct EvaluationBudget {
    pub(crate) deadline: Duration,
    pub(crate) grace: Duration,
    pub(crate) queued: usize,
}

pub(crate) struct EvaluationInterrupt<'a> {
    worker: &'a CancellationToken,
    deadline: Instant,
}

impl EvaluationInterrupt<'_> {
    pub(crate) fn is_interrupted(&self) -> bool {
        self.worker.is_cancelled() || Instant::now() >= self.deadline
    }
}

struct EvaluationJob<J> {
    job: J,
    started: Mutex<Option<oneshot::Sender<()>>>,
}

pub(crate) struct EvaluationWorker<J, O> {
    worker: TaskWorker<EvaluationJob<J>, (), O>,
    admission: Rc<Semaphore>,
    budget: EvaluationBudget,
}

impl<J: Send + 'static, O: Send + 'static> EvaluationWorker<J, O> {
    pub(crate) fn new(
        thread_name: &str,
        label: &str,
        budget: EvaluationBudget,
        evaluate: impl Fn(J, &EvaluationInterrupt<'_>) -> O + Send + Sync + 'static,
    ) -> Self {
        let deadline = budget.deadline;
        let worker = TaskWorker::new(
            thread_name,
            label,
            move |job: EvaluationJob<J>, _: Vec<()>, token: &CancellationToken| {
                let deadline = Instant::now() + deadline;
                if let Some(started) = job
                    .started
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    let _ = started.send(());
                }
                Ok(evaluate(
                    job.job,
                    &EvaluationInterrupt {
                        worker: token,
                        deadline,
                    },
                ))
            },
        );
        Self {
            worker,
            admission: Rc::new(Semaphore::new(budget.queued)),
            budget,
        }
    }

    pub(crate) async fn run(&self, job: J, signal: &CancellationToken) -> Result<O, Box<dyn Error>> {
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        let _admitted = match self.admission.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(TryAcquireError::NoPermits) => return Err(busy().into()),
            Err(TryAcquireError::Closed) => return Err(unavailable().into()),
        };
        let (started, running) = oneshot::channel();
        let run = self.worker.run_with_abort_reason(
            EvaluationJob {
                job,
                started: Mutex::new(Some(started)),
            },
            Vec::new(),
            Some(signal),
            abort_error,
        );
        tokio::pin!(run);
        let result = tokio::select! {
            biased;
            result = &mut run => Some(result),
            _ = running => None,
        };
        let result = match result {
            Some(result) => result,
            None => tokio::time::timeout(self.budget.deadline + self.budget.grace, run)
                .await
                .unwrap_or_else(|_| Err(unresponsive().into())),
        };
        result.map_err(|error| {
            if garcon_base::errors::is_abort_error(error.as_ref())
                || error.downcast_ref::<DomainError>().is_some()
            {
                error
            } else {
                unavailable().into()
            }
        })
    }

    pub(crate) async fn close_and_join(&self) {
        self.admission.close();
        self.worker.close_and_join().await;
    }
}

fn busy() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_BUSY,
        "Workflow evaluation is busy. Try again later.",
        503,
        true,
    )
}

fn unresponsive() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
        "Workflow evaluation did not stop at its deadline.",
        503,
        true,
    )
}

pub(crate) fn unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
        "Workflow evaluation is unavailable.",
        503,
        true,
    )
}

#[cfg(test)]
mod tests;
