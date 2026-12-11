use std::collections::HashSet;

use garcon_contract::scheduled_prompts::{
    CreateScheduledPromptResponse, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
    normalize_create_scheduled_prompt_response, normalize_scheduled_prompts_snapshot,
};
use serde_json::Value;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

fn invalid_schedule_response() -> CliError {
    CliError::new(
        CliErrorPhase::Schedules,
        "invalid scheduled prompts response",
        CliExitCode::ConnectionFailure,
    )
}

fn has_explicit_enablement(value: &Value) -> bool {
    value.get("enabled").is_some_and(Value::is_boolean)
}

pub(crate) fn schedule_snapshot(value: &Value) -> Result<ScheduledPromptsSnapshot, CliError> {
    let snapshot =
        normalize_scheduled_prompts_snapshot(value).ok_or_else(invalid_schedule_response)?;
    if !value
        .get("runLog")
        .and_then(Value::as_array)
        .is_some_and(|raw| raw.len() == snapshot.run_log.len())
        || !value
            .get("prompts")
            .and_then(Value::as_array)
            .is_some_and(|raw| raw.iter().all(has_explicit_enablement))
    {
        return Err(invalid_schedule_response());
    }
    let mut ids = HashSet::new();
    if !snapshot
        .prompts
        .iter()
        .all(|entry| ids.insert(entry.id.as_str()))
    {
        return Err(invalid_schedule_response());
    }
    Ok(snapshot)
}

pub(crate) fn schedule_mutation(
    value: &Value,
) -> Result<ScheduledPromptsMutationResponse, CliError> {
    if value.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(invalid_schedule_response());
    }
    Ok(ScheduledPromptsMutationResponse {
        success: true,
        snapshot: schedule_snapshot(&value["snapshot"])?,
    })
}

pub(crate) fn schedule_creation(value: &Value) -> Result<CreateScheduledPromptResponse, CliError> {
    if !value
        .get("scheduledPrompt")
        .is_some_and(has_explicit_enablement)
    {
        return Err(invalid_schedule_response());
    }
    let created =
        normalize_create_scheduled_prompt_response(value).ok_or_else(invalid_schedule_response)?;
    schedule_mutation(value)?;
    Ok(created)
}
