use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
    time::Duration,
};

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
    pub(crate) queue_wait: Duration,
    pub(crate) deadline: Duration,
    pub(crate) grace: Duration,
    pub(crate) queued: usize,
}

const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const FINISHED: u8 = 2;
const ABANDONED: u8 = 3;

struct EvaluationJob<J> {
    job: J,
    interrupt: Interrupt,
    state: Arc<AtomicU8>,
    started: oneshot::Sender<()>,
}

struct CompletionOnDrop {
    state: Arc<AtomicU8>,
    stuck: Arc<AtomicUsize>,
}

impl Drop for CompletionOnDrop {
    fn drop(&mut self) {
        if self.state.swap(FINISHED, Ordering::SeqCst) == ABANDONED {
            self.stuck.fetch_sub(1, Ordering::SeqCst);
        }
    }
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
    stuck: Arc<AtomicUsize>,
}

impl<J: Send + 'static, O: Send + 'static> EvaluationWorker<J, O> {
    pub(crate) fn new(
        thread_name: &str,
        label: &str,
        budget: EvaluationBudget,
        evaluate: impl Fn(J, &Interrupt) -> O + Send + Sync + 'static,
    ) -> Self {
        let stuck = Arc::new(AtomicUsize::new(0));
        let released = stuck.clone();
        let worker = TaskWorker::new(
            thread_name,
            label,
            move |job: EvaluationJob<J>, _: Vec<()>, _: &CancellationToken| {
                let _completion = CompletionOnDrop {
                    state: job.state.clone(),
                    stuck: released.clone(),
                };
                job.state.store(RUNNING, Ordering::SeqCst);
                let _ = job.started.send(());
                Ok(evaluate(job.job, &job.interrupt))
            },
        );
        Self {
            worker,
            admission: Semaphore::new(budget.queued),
            budget,
            stuck,
        }
    }

    fn abandon(&self, state: &AtomicU8) {
        self.stuck.fetch_add(1, Ordering::SeqCst);
        if state
            .compare_exchange(RUNNING, ABANDONED, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.stuck.fetch_sub(1, Ordering::SeqCst);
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
        if self.stuck.load(Ordering::SeqCst) > 0 {
            return Err(recovering().into());
        }
        let _admitted = match self.admission.try_acquire() {
            Ok(permit) => permit,
            Err(TryAcquireError::NoPermits) => return Err(busy().into()),
            Err(TryAcquireError::Closed) => return Err(unavailable().into()),
        };
        let (started, running) = oneshot::channel();
        let interrupt = InterruptOnDrop(Interrupt::new());
        let state = Arc::new(AtomicU8::new(QUEUED));
        let run = self.worker.run_with_abort_reason(
            EvaluationJob {
                job,
                interrupt: interrupt.0.clone(),
                state: state.clone(),
                started,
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
            () = tokio::time::sleep(self.budget.queue_wait) => return Err(busy().into()),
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
                        match tokio::time::timeout(self.budget.grace, &mut run).await {
                            Ok(result) => result,
                            Err(_) => {
                                self.abandon(&state);
                                Err(unresponsive().into())
                            }
                        }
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

fn recovering() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
        "Workflow evaluation is recovering from an evaluation that missed its deadline.",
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
