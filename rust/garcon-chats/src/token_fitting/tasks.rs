//! Carryover tasks from `token-fitting/tasks.ts`. The shares-export unit adds
//! handoff-artifact rendering from stored ledger rows.

use std::sync::Arc;

use garcon_base::task_worker::TaskFailure;
use garcon_contract::{chat_types::ChatMessage, transcript_seed::CarriedContext};
use tokio_util::sync::CancellationToken;

use super::carryover::{
    CarryoverAssessment, CompactionDestination, CompactionPromptFit, CompactionPromptInput,
    assess_carryover, fit_compaction_prompt, project_compacted_carryover,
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

pub(super) struct TokenFittingJob {
    pub task: TokenFittingTask,
    pub messages: Arc<Vec<ChatMessage>>,
}

pub(super) enum TokenFittingResult {
    Assessment(CarryoverAssessment),
    Prompt(CompactionPromptFit),
    Context(CarriedContext),
}

pub(super) fn run_token_fitting_task(
    job: TokenFittingJob,
    stop: &CancellationToken,
) -> Result<TokenFittingResult, TaskFailure> {
    check_signal(stop)?;
    let result = match job.task {
        TokenFittingTask::AssessCarryover => TokenFittingResult::Assessment(
            assess_carryover(&job.messages).map_err(|error| TaskFailure::from_error(&error))?,
        ),
        TokenFittingTask::FitCompactionPrompt {
            destination,
            context_window_tokens,
            maximum_entry_budget_tokens,
        } => TokenFittingResult::Prompt(
            fit_compaction_prompt(CompactionPromptInput {
                messages: &job.messages,
                destination: &destination,
                context_window_tokens,
                maximum_entry_budget_tokens,
            })
            .map_err(|error| TaskFailure::from_error(&error))?,
        ),
        TokenFittingTask::ProjectCompactedCarryover { summary } => TokenFittingResult::Context(
            project_compacted_carryover(&job.messages, &summary)
                .map_err(|error| TaskFailure::from_error(&error))?,
        ),
    };
    check_signal(stop)?;
    Ok(result)
}

fn check_signal(stop: &CancellationToken) -> Result<(), TaskFailure> {
    if stop.is_cancelled() {
        Err(TaskFailure::from_error(
            &garcon_base::keyed_lock::LockAborted,
        ))
    } else {
        Ok(())
    }
}
