//! Typed carryover and handoff jobs from `token-fitting/tasks.ts`.

use std::sync::Arc;

use garcon_base::task_worker::TaskFailure;
use garcon_contract::{chat_types::ChatMessage, transcript_seed::CarriedContext};
use garcon_ledger::codec::StoredLedgerRow;
use tokio_util::sync::CancellationToken;

use crate::handoff_artifact::{
    HandoffRenderRequest, RenderedHandoffArtifact, render_stored_handoff,
};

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

pub(super) enum TokenFittingJob {
    Carryover {
        task: TokenFittingTask,
        messages: Arc<Vec<ChatMessage>>,
    },
    Handoff(HandoffRenderRequest),
}

pub(super) enum TokenFittingResult {
    Assessment(CarryoverAssessment),
    Prompt(CompactionPromptFit),
    Context(CarriedContext),
    Handoff(Option<Box<RenderedHandoffArtifact>>),
}

pub(super) fn run_token_fitting_task(
    job: TokenFittingJob,
    rows: Vec<StoredLedgerRow>,
    stop: &CancellationToken,
) -> Result<TokenFittingResult, TaskFailure> {
    check_signal(stop)?;
    let (task, messages) = match job {
        TokenFittingJob::Carryover { task, messages } => (task, messages),
        TokenFittingJob::Handoff(request) => {
            return Ok(TokenFittingResult::Handoff(
                render_stored_handoff(request, rows, stop)?.map(Box::new),
            ));
        }
    };
    let result = match task {
        TokenFittingTask::AssessCarryover => TokenFittingResult::Assessment(
            assess_carryover(&messages).map_err(|error| TaskFailure::from_error(&error))?,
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
            .map_err(|error| TaskFailure::from_error(&error))?,
        ),
        TokenFittingTask::ProjectCompactedCarryover { summary } => TokenFittingResult::Context(
            project_compacted_carryover(&messages, &summary)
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
