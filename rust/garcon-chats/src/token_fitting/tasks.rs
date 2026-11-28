//! Typed carryover and handoff jobs from `token-fitting/tasks.ts`.

use std::sync::Arc;

use garcon_base::{keyed_lock::LockAborted, task_worker::TaskFailure};
use garcon_contract::{chat_types::ChatMessage, transcript_seed::CarriedContext};
use garcon_ledger::codec::StoredLedgerRow;
use tokio_util::sync::CancellationToken;

use crate::handoff_artifact::{
    HandoffRenderRequest, RenderedHandoffArtifact, render_stored_handoff,
};

use super::carryover::{
    CarryoverAssessment, CompactionDestination, CompactionProjectionError, CompactionPromptFit,
    CompactionPromptInput, assess_carryover, fit_compaction_prompt, project_compacted_carryover,
};

pub(super) enum TokenFittingTask {
    AssessCarryover,
    ProjectCompactedCarryover {
        summary: String,
    },
    FitCompactionPrompt {
        destination: CompactionDestination,
        context_window_tokens: f64,
        maximum_entry_budget_tokens: Option<f64>,
    },
}

pub(super) enum TokenFittingJob {
    Carryover {
        task: TokenFittingTask,
        messages: Arc<Vec<ChatMessage>>,
    },
    Handoff {
        request: HandoffRenderRequest,
        rows: Vec<StoredLedgerRow>,
    },
}

pub(super) enum TokenFittingResult {
    Assessment(CarryoverAssessment),
    Prompt(CompactionPromptFit),
    Context(CarriedContext),
    Handoff(Option<Box<RenderedHandoffArtifact>>),
}

#[derive(Debug, thiserror::Error)]
pub enum TokenFittingTaskError {
    #[error(transparent)]
    Aborted(#[from] LockAborted),
    #[error(transparent)]
    Projection(#[from] CompactionProjectionError),
    #[error(transparent)]
    Handoff(#[from] TaskFailure),
    #[error("Token fitting worker sent an invalid event")]
    InvalidEvent,
}

pub(super) fn run_token_fitting_task(
    job: TokenFittingJob,
    stop: &CancellationToken,
) -> Result<TokenFittingResult, TokenFittingTaskError> {
    if stop.is_cancelled() {
        return Err(LockAborted.into());
    }
    let (task, messages) = match job {
        TokenFittingJob::Carryover { task, messages } => (task, messages),
        TokenFittingJob::Handoff { request, rows } => {
            return Ok(TokenFittingResult::Handoff(
                render_stored_handoff(request, rows, stop)?.map(Box::new),
            ));
        }
    };
    let result = match task {
        TokenFittingTask::AssessCarryover => TokenFittingResult::Assessment(
            assess_carryover(&messages).map_err(CompactionProjectionError::from)?,
        ),
        TokenFittingTask::FitCompactionPrompt {
            destination,
            context_window_tokens,
            maximum_entry_budget_tokens,
        } => TokenFittingResult::Prompt(
            fit_compaction_prompt(CompactionPromptInput {
                messages: &messages,
                destination: &destination,
                context_window_tokens,
                maximum_entry_budget_tokens,
            })
            .map_err(CompactionProjectionError::from)?,
        ),
        TokenFittingTask::ProjectCompactedCarryover { summary } => {
            TokenFittingResult::Context(project_compacted_carryover(&messages, &summary)?)
        }
    };
    if stop.is_cancelled() {
        return Err(LockAborted.into());
    }
    Ok(result)
}
