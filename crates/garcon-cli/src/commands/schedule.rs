use std::io::Write;

use garcon_contract::{
    garcon_schedule::scheduled_prompt_label,
    scheduled_prompts::{
        CreateScheduledPromptResponse, SCHEDULED_PROMPT_RUN_LOG_LIMIT, ScheduledPrompt,
        ScheduledPromptRunOutcome, ScheduledPromptSchedule, ScheduledPromptTarget,
        ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
    },
};
use garcon_js::json::Opaque;
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    args::schedule::{ScheduleCliCommand, ScheduleOperation},
    client::{GarconClient, GarconClientError, is_definitive_schedule_mutation_rejection},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{CliOutput, terminal::terminal_line, text_table::format_text_table},
};

#[async_trait::async_trait(?Send)]
pub trait ScheduleCommandClient {
    async fn get_scheduled_prompts(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsSnapshot, GarconClientError>;
    async fn create_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<CreateScheduledPromptResponse, GarconClientError>;
    async fn update_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError>;
    async fn set_scheduled_prompt_enabled(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError>;
    async fn delete_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError>;
}

#[async_trait::async_trait(?Send)]
impl ScheduleCommandClient for GarconClient {
    async fn get_scheduled_prompts(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsSnapshot, GarconClientError> {
        self.get_scheduled_prompts(signal).await
    }
    async fn create_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<CreateScheduledPromptResponse, GarconClientError> {
        self.create_scheduled_prompt(body, signal).await
    }
    async fn update_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.update_scheduled_prompt(body, signal).await
    }
    async fn set_scheduled_prompt_enabled(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.set_scheduled_prompt_enabled(body, signal).await
    }
    async fn delete_scheduled_prompt(
        &self,
        body: &Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.delete_scheduled_prompt(body, signal).await
    }
}

fn schedule_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Schedules,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn require_prompt<'a>(
    snapshot: &'a ScheduledPromptsSnapshot,
    id: &str,
) -> Result<&'a ScheduledPrompt, CliError> {
    snapshot
        .prompts
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| schedule_error(format!("scheduled prompt not found: {id}")))
}

fn write_error(error: impl std::error::Error + 'static) -> GarconClientError {
    schedule_error(error.to_string()).with_cause(error).into()
}

fn write_result(
    output: &mut CliOutput<impl Write, impl Write>,
    value: impl Serialize,
) -> Result<(), GarconClientError> {
    let result = serde_json::to_string(&value).map_err(write_error)?;
    output.result(&terminal_line(&result)).map_err(write_error)
}

pub async fn run_schedule_command(
    command: &ScheduleCliCommand,
    client: &dyn ScheduleCommandClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    on_submission: impl FnOnce(),
) -> Result<(), GarconClientError> {
    use ScheduleOperation::*;
    match &command.operation {
        List => {
            let snapshot = client.get_scheduled_prompts(signal).await?;
            if command.json {
                return write_result(
                    output,
                    json!({"revision": snapshot.revision, "prompts": snapshot.prompts}),
                );
            }
            output
                .diagnostic(&format!("Schedule revision: {}", snapshot.revision))
                .map_err(write_error)?;
            let rows = snapshot
                .prompts
                .iter()
                .map(|prompt| {
                    let (next, every) = match &prompt.schedule {
                        ScheduledPromptSchedule::Once(once) => (&once.next_run_at, "-".into()),
                        ScheduledPromptSchedule::Recurring(recurring) => (
                            &recurring.next_run_at,
                            recurring.interval_minutes.to_string(),
                        ),
                    };
                    let target = match &prompt.target {
                        ScheduledPromptTarget::ExistingChat(target) => {
                            format!("chat:{}", target.chat_id)
                        }
                        ScheduledPromptTarget::NewChat(target) => terminal_line(&format!(
                            "new:{}@{}:{}",
                            target.agent_id,
                            target.executor_id.as_deref().unwrap_or("local"),
                            target.project_path
                        )),
                        ScheduledPromptTarget::PublishedWorkflow(target) => terminal_line(
                            &format!("workflow:{}@{}", target.definition_id, target.revision),
                        ),
                    };
                    vec![
                        prompt.id.clone(),
                        terminal_line(
                            &prompt
                                .name
                                .clone()
                                .unwrap_or_else(|| scheduled_prompt_label(&prompt.prompt)),
                        ),
                        if prompt.enabled {
                            "enabled".into()
                        } else {
                            "paused".into()
                        },
                        next.clone(),
                        every,
                        target,
                    ]
                })
                .collect::<Vec<_>>();
            let headings = [
                "ID",
                "NAME",
                "STATE",
                "NEXT RUN (UTC)",
                "EVERY (MIN)",
                "TARGET",
            ]
            .map(str::to_owned);
            return output
                .result(&format_text_table(&headings, &rows))
                .map_err(write_error);
        }
        Show { id } => {
            let snapshot = client.get_scheduled_prompts(signal).await?;
            return write_result(
                output,
                json!({"revision": snapshot.revision, "scheduledPrompt": require_prompt(&snapshot, id)?}),
            );
        }
        History { id, limit } => {
            let snapshot = client.get_scheduled_prompts(signal).await?;
            let entries = snapshot
                .run_log
                .iter()
                .rev()
                .filter(|entry| {
                    id.as_ref()
                        .is_none_or(|id| entry.scheduled_prompt_id.as_ref() == Some(id))
                })
                .take(*limit)
                .collect::<Vec<_>>();
            if command.json {
                return write_result(
                    output,
                    json!({"revision": snapshot.revision, "retention": "controller-process", "capacity": SCHEDULED_PROMPT_RUN_LOG_LIMIT, "runLog": entries}),
                );
            }
            output.diagnostic(&format!("Dispatch history only; latest {SCHEDULED_PROMPT_RUN_LOG_LIMIT} workspace entries, cleared on controller restart. Not agent completion status.")).map_err(write_error)?;
            let rows = entries
                .iter()
                .map(|entry| {
                    vec![
                        entry.at.clone(),
                        entry
                            .scheduled_prompt_id
                            .clone()
                            .unwrap_or_else(|| "-".into()),
                        outcome(entry.outcome).into(),
                        entry.chat_id.clone().unwrap_or_else(|| "-".into()),
                        terminal_line(&entry.message),
                    ]
                })
                .collect::<Vec<_>>();
            let headings =
                ["AT (UTC)", "SCHEDULE", "OUTCOME", "CHAT", "MESSAGE"].map(str::to_owned);
            return output
                .result(&format_text_table(&headings, &rows))
                .map_err(write_error);
        }
        _ => {}
    }

    let mut submitted = false;
    let begin_submission = |body: &Opaque| -> Result<(), GarconClientError> {
        if serde_json::to_vec(body).map_err(write_error)?.len() > 512 * 1024 {
            return Err(argument_error("encoded schedule request exceeds 512 KiB").into());
        }
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(CliError::new(
                CliErrorPhase::Schedules,
                "terminal interrupted",
                CliExitCode::Interrupted,
            )
            .into());
        }
        on_submission();
        submitted = true;
        Ok(())
    };
    let result = mutate(&command.operation, client, output, signal, begin_submission).await;
    result.map_err(|error| {
        if submitted && !is_definitive_schedule_mutation_rejection(&error) {
            schedule_error("schedule mutation outcome is unknown; inspect schedules before retrying. No automatic retry was made.").with_cause(error).into()
        } else { error }
    })
}

async fn mutate(
    operation: &ScheduleOperation,
    client: &dyn ScheduleCommandClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    begin_submission: impl FnOnce(&Opaque) -> Result<(), GarconClientError>,
) -> Result<(), GarconClientError> {
    use ScheduleOperation::*;
    let (result, expected_revision, id) = match operation {
        Create {
            definition,
            expected_revision,
        } => {
            let definition = definition
                .as_ref()
                .ok_or_else(|| argument_error("schedule definition has not been read"))?;
            let expected_revision = match expected_revision {
                Some(revision) => *revision,
                None => client.get_scheduled_prompts(signal).await?.revision,
            };
            let body = schedule_body(&CreateBody {
                expected_revision,
                scheduled_prompt: definition,
            })?;
            begin_submission(&body)?;
            let created = client.create_scheduled_prompt(&body, signal).await?;
            if created.snapshot.revision != expected_revision + 1 {
                return Err(schedule_error("schedule creation revision was not confirmed").into());
            }
            return write_result(
                output,
                json!({"revision": created.snapshot.revision, "scheduledPrompt": created.scheduled_prompt}),
            );
        }
        Update {
            id,
            definition,
            expected_revision,
        } => {
            let definition = definition
                .as_ref()
                .ok_or_else(|| argument_error("schedule definition has not been read"))?;
            let body = schedule_body(&UpdateBody {
                expected_revision: *expected_revision,
                id,
                scheduled_prompt: definition,
            })?;
            begin_submission(&body)?;
            (
                client.update_scheduled_prompt(&body, signal).await?,
                *expected_revision,
                id,
            )
        }
        Delete {
            id,
            expected_revision,
        } => {
            let body = Opaque::from(json!({"expectedRevision": expected_revision, "id": id}));
            begin_submission(&body)?;
            (
                client.delete_scheduled_prompt(&body, signal).await?,
                *expected_revision,
                id,
            )
        }
        Enable {
            id,
            expected_revision,
        }
        | Disable {
            id,
            expected_revision,
        } => {
            let body = Opaque::from(
                json!({"expectedRevision": expected_revision, "id": id, "enabled": matches!(operation, Enable { .. })}),
            );
            begin_submission(&body)?;
            (
                client.set_scheduled_prompt_enabled(&body, signal).await?,
                *expected_revision,
                id,
            )
        }
        List | Show { .. } | History { .. } => {
            return Err(argument_error("this schedule command does not mutate schedules").into());
        }
    };
    if result.snapshot.revision != expected_revision + 1 {
        return Err(schedule_error("schedule mutation revision was not confirmed").into());
    }
    if matches!(operation, Delete { .. }) {
        if result.snapshot.prompts.iter().any(|entry| entry.id == *id) {
            return Err(schedule_error("schedule deletion was not confirmed").into());
        }
        return write_result(
            output,
            json!({"revision": result.snapshot.revision, "id": id, "deleted": true}),
        );
    }
    let prompt = require_prompt(&result.snapshot, id)?;
    if matches!(operation, Enable { .. } | Disable { .. })
        && prompt.enabled != matches!(operation, Enable { .. })
    {
        return Err(schedule_error("schedule enablement was not confirmed").into());
    }
    write_result(
        output,
        json!({"revision": result.snapshot.revision, "scheduledPrompt": prompt}),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody<'a> {
    expected_revision: u64,
    scheduled_prompt: &'a crate::args::schedule_definition::CliScheduleDefinition,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateBody<'a> {
    expected_revision: u64,
    id: &'a str,
    scheduled_prompt: &'a crate::args::schedule_definition::CliScheduleDefinition,
}

fn schedule_body(value: &impl Serialize) -> Result<Opaque, GarconClientError> {
    let body = serde_json::to_vec(value).map_err(write_error)?;
    garcon_js::json::from_slice(&body).map_err(write_error)
}

fn outcome(outcome: ScheduledPromptRunOutcome) -> &'static str {
    use ScheduledPromptRunOutcome::*;
    match outcome {
        CreatedChat => "created-chat",
        StartedWorkflow => "started-workflow",
        Sent => "sent",
        Queued => "queued",
        SkippedBusy => "skipped-busy",
        Missed => "missed",
        Failed => "failed",
    }
}
