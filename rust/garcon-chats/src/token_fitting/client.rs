//! Worker client for carryover and handoff fitting.

use std::sync::Arc;

use async_trait::async_trait;
use garcon_base::task_worker::{TaskWorker, TaskWorkerResult};
use garcon_contract::{chat_types::ChatMessage, transcript_seed::CarriedContext};
use garcon_ledger::codec::StoredLedgerRow;
use tokio_util::sync::CancellationToken;

use crate::handoff_artifact::{HandoffFitting, HandoffRenderRequest, RenderedHandoffArtifact};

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
    worker: TaskWorker<TokenFittingJob, StoredLedgerRow, TokenFittingResult>,
}

impl Default for TokenFittingWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenFittingWorker {
    pub fn new() -> Self {
        Self {
            worker: TaskWorker::new(
                "garcon-token-fitting",
                "Token fitting",
                run_token_fitting_task,
            ),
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
            .run(
                TokenFittingJob::Carryover { task, messages },
                Vec::new(),
                signal,
            )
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

#[async_trait(?Send)]
impl HandoffFitting for TokenFittingWorker {
    async fn render_handoff_artifact(
        &self,
        request: HandoffRenderRequest,
        rows: Vec<StoredLedgerRow>,
        signal: Option<&CancellationToken>,
    ) -> TaskWorkerResult<Option<RenderedHandoffArtifact>> {
        match self
            .worker
            .run(TokenFittingJob::Handoff(request), rows, signal)
            .await?
        {
            TokenFittingResult::Handoff(artifact) => Ok(artifact.map(|artifact| *artifact)),
            _ => Err("Token fitting worker sent an invalid event".into()),
        }
    }
}
