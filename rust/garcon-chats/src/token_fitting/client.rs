//! Carryover client of `token-fitting/client.ts`. The shares-export unit
//! adds the separate handoff-artifact rendering operation.

use std::sync::Arc;

use async_trait::async_trait;
use garcon_base::task_worker::{TaskWorker, TaskWorkerResult};
use garcon_contract::{chat_types::ChatMessage, transcript_seed::CarriedContext};
use tokio_util::sync::CancellationToken;

use super::{
    carryover::{CarryoverAssessment, CompactionDestination, CompactionPromptFit},
    tasks::{TokenFittingJob, TokenFittingResult, TokenFittingTask, run_token_fitting_task},
};

pub type TokenFittingError = Box<dyn std::error::Error>;

#[async_trait(?Send)]
pub trait TokenFitting {
    async fn assess_carryover(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        signal: Option<&CancellationToken>,
    ) -> Result<CarryoverAssessment, TokenFittingError>;

    async fn fit_compaction_prompt(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        destination: CompactionDestination,
        context_window_tokens: f64,
        maximum_entry_budget_tokens: Option<f64>,
        signal: Option<&CancellationToken>,
    ) -> Result<CompactionPromptFit, TokenFittingError>;

    async fn project_compacted_carryover(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        summary: String,
        signal: Option<&CancellationToken>,
    ) -> Result<CarriedContext, TokenFittingError>;
}

pub struct TokenFittingWorker {
    worker: TaskWorker<TokenFittingJob, (), TokenFittingResult>,
}

impl Default for TokenFittingWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenFittingWorker {
    pub fn new() -> Self {
        Self {
            worker: TaskWorker::new("garcon-token-fitting", "Token fitting", |job, _, stop| {
                run_token_fitting_task(job, stop)
            }),
        }
    }

    pub fn close(&self) {
        self.worker.close();
    }

    async fn run(
        &self,
        task: TokenFittingTask,
        messages: Arc<Vec<ChatMessage>>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<TokenFittingResult> {
        // Every attempt reads the same immutable transcript without cloning its rows.
        self.worker
            .run(TokenFittingJob { task, messages }, Vec::new(), signal)
            .await
    }
}

#[async_trait(?Send)]
impl TokenFitting for TokenFittingWorker {
    async fn assess_carryover(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        signal: Option<&CancellationToken>,
    ) -> Result<CarryoverAssessment, TokenFittingError> {
        match self
            .run(TokenFittingTask::AssessCarryover, messages, signal)
            .await?
        {
            TokenFittingResult::Assessment(assessment) => Ok(assessment),
            _ => Err("Token fitting worker sent an invalid event".into()),
        }
    }

    async fn fit_compaction_prompt(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        destination: CompactionDestination,
        context_window_tokens: f64,
        maximum_entry_budget_tokens: Option<f64>,
        signal: Option<&CancellationToken>,
    ) -> Result<CompactionPromptFit, TokenFittingError> {
        let task = TokenFittingTask::FitCompactionPrompt {
            destination,
            context_window_tokens,
            maximum_entry_budget_tokens,
        };
        match self.run(task, messages, signal).await? {
            TokenFittingResult::Prompt(prompt) => Ok(prompt),
            _ => Err("Token fitting worker sent an invalid event".into()),
        }
    }

    async fn project_compacted_carryover(
        &self,
        messages: Arc<Vec<ChatMessage>>,
        summary: String,
        signal: Option<&CancellationToken>,
    ) -> Result<CarriedContext, TokenFittingError> {
        let task = TokenFittingTask::ProjectCompactedCarryover { summary };
        match self.run(task, messages, signal).await? {
            TokenFittingResult::Context(context) => Ok(context),
            _ => Err("Token fitting worker sent an invalid event".into()),
        }
    }
}
