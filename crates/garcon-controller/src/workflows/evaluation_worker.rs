use std::{error::Error, sync::Mutex, time::Duration};

use garcon_base::{
    domain_error::DomainError,
    errors::{abort_error, is_abort_error},
    task_worker::TaskWorker,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_workflows::Interrupt;
use tokio::sync::{Semaphore, TryAcquireError, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy)]
pub(crate) struct EvaluationBudget {
    pub(crate) deadline: Duration,
    pub(crate) grace: Duration,
    pub(crate) queued: usize,
}

struct EvaluationJob<J> {
    job: J,
    interrupt: Interrupt,
    started: Mutex<Option<oneshot::Sender<()>>>,
}

struct InterruptOnDrop(Interrupt);

impl Drop for InterruptOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) struct EvaluationWorker<J, O> {
    worker: TaskWorker<EvaluationJob<J>, (), O>,
    admission: Semaphore,
    budget: EvaluationBudget,
}

impl<J: Send + 'static, O: Send + 'static> EvaluationWorker<J, O> {
    pub(crate) fn new(
        thread_name: &str,
        label: &str,
        budget: EvaluationBudget,
        evaluate: impl Fn(J, &Interrupt) -> O + Send + Sync + 'static,
    ) -> Self {
        let worker = TaskWorker::new(
            thread_name,
            label,
            move |job: EvaluationJob<J>, _: Vec<()>, _: &CancellationToken| {
                if let Some(started) = job
                    .started
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    let _ = started.send(());
                }
                Ok(evaluate(job.job, &job.interrupt))
            },
        );
        Self {
            worker,
            admission: Semaphore::new(budget.queued),
            budget,
        }
    }

    pub(crate) async fn run(
        &self,
        job: J,
        signal: &CancellationToken,
    ) -> Result<O, Box<dyn Error>> {
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        let _admitted = match self.admission.try_acquire() {
            Ok(permit) => permit,
            Err(TryAcquireError::NoPermits) => return Err(busy().into()),
            Err(TryAcquireError::Closed) => return Err(unavailable().into()),
        };
        let (started, running) = oneshot::channel();
        let interrupt = InterruptOnDrop(Interrupt::new());
        let run = self.worker.run_with_abort_reason(
            EvaluationJob {
                job,
                interrupt: interrupt.0.clone(),
                started: Mutex::new(Some(started)),
            },
            Vec::new(),
            Some(signal),
            abort_error,
        );
        tokio::pin!(run);
        let finished = tokio::select! {
            biased;
            result = &mut run => Some(result),
            _ = running => None,
        };
        let result = match finished {
            Some(result) => result,
            None => {
                let within_deadline = tokio::select! {
                    biased;
                    result = &mut run => Some(result),
                    () = tokio::time::sleep(self.budget.deadline) => None,
                };
                match within_deadline {
                    Some(result) => result,
                    None => {
                        interrupt.0.cancel();
                        tokio::time::timeout(self.budget.grace, run)
                            .await
                            .unwrap_or_else(|_| Err(unresponsive().into()))
                    }
                }
            }
        };
        result.map_err(|error| {
            if is_abort_error(error.as_ref()) || error.downcast_ref::<DomainError>().is_some() {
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
