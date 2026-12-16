use std::{io::Write, time::Duration};

use garcon_contract::executors::{
    ExecutorBulkAvailability, ExecutorSnapshotAvailability, UpdateExecutorRequest,
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    abortable_delay::{abortable_delay, cancelled},
    args::executor::{ExecutorCliCommand, ExecutorOperation},
    client::{
        GarconClient, GarconClientError, executor_responses::ExecutorListingEntry,
        is_definitive_mutation_rejection,
    },
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::{
        CliOutput,
        atomic_document::{
            DocumentOutput, publish_atomic_document, refuse_existing_document_output,
        },
        terminal::terminal_line,
        text_table::format_text_table,
    },
};

fn executor_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::Executors,
        message,
        CliExitCode::ConnectionFailure,
    )
}

fn interrupted() -> GarconClientError {
    CliError::new(
        CliErrorPhase::Executors,
        "terminal interrupted",
        CliExitCode::Interrupted,
    )
    .into()
}

fn write_error(error: impl std::error::Error + 'static) -> GarconClientError {
    executor_error(error.to_string()).with_cause(error).into()
}

fn require_executor(
    executors: Vec<ExecutorListingEntry>,
    id: &str,
) -> Result<ExecutorListingEntry, CliError> {
    executors
        .into_iter()
        .find(|executor| executor.id == id)
        .ok_or_else(|| executor_error(format!("executor not found: {id}")))
}

fn is_retryable_executor_read_error(error: &GarconClientError) -> bool {
    match error {
        GarconClientError::Transport(_) => true,
        GarconClientError::BeforeDispatch(_) => error.is_retryable_before_dispatch(),
        GarconClientError::Http(error) => {
            error.retryable
                && error.error_code.as_deref() != Some("CLI_CONTROLLER_CHANGED")
                && !matches!(error.status, 401 | 403 | 404)
        }
        GarconClientError::Cli(_) => false,
    }
}

async fn wait_ready(
    client: &GarconClient,
    id: &str,
    timeout: Duration,
    signal: Option<&CancellationToken>,
) -> Result<ExecutorListingEntry, GarconClientError> {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut last_snapshot: Option<ExecutorListingEntry> = None;
    let mut last_read_error: Option<GarconClientError> = None;
    let wait = async {
        loop {
            match client.list_executors(signal).await {
                Ok(executors) => {
                    let executor = require_executor(executors, id)?;
                    if !executor.enabled {
                        return Err(executor_error("executor is disabled").into());
                    }
                    if executor.availability == ExecutorSnapshotAvailability::Ready {
                        return Ok(executor);
                    }
                    last_snapshot = Some(executor);
                    last_read_error = None;
                }
                Err(error) if is_retryable_executor_read_error(&error) => {
                    last_read_error = Some(error)
                }
                Err(error) => return Err(error),
            }
            abortable_delay(Duration::from_millis(500), signal)
                .await
                .map_err(|_| interrupted())?;
        }
    };
    tokio::select! {
        biased;
        () = cancelled(signal) => Err(interrupted()),
        () = &mut deadline => {
            let message = last_read_error.as_ref().map(|error| error.diagnostic().message.as_str())
                .or_else(|| last_snapshot.as_ref()?.last_error.as_ref().map(|error| error.message.as_str()));
            let detail = message.filter(|value| !value.is_empty()).map_or_else(String::new, |value| format!(": {value}"));
            Err(executor_error(format!("timed out waiting for executor readiness{detail}")).into())
        }
        result = wait => result,
    }
}

pub async fn run_executor_command(
    command: &ExecutorCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    on_submission: impl FnOnce(),
) -> Result<(), GarconClientError> {
    use ExecutorOperation::*;
    let json = command.json;
    match &command.operation {
        List => {
            let executors = client.list_executors(signal).await?;
            if !json {
                let rows = executors
                    .iter()
                    .map(|entry| {
                        let status = if entry.enabled {
                            availability(entry.availability)
                        } else {
                            "disabled"
                        };
                        let bulk = entry
                            .bulk
                            .as_ref()
                            .map_or("-", |entry| bulk_availability(entry.availability));
                        vec![
                            entry.id.clone(),
                            terminal_line(&entry.label),
                            status.into(),
                            bulk.into(),
                            entry.allow_controller_cli.to_string(),
                            entry.allow_executor_management.to_string(),
                        ]
                    })
                    .collect::<Vec<_>>();
                let headings =
                    ["ID", "LABEL", "STATUS", "BULK", "CLI", "MANAGEMENT"].map(str::to_owned);
                return output
                    .result(&format_text_table(&headings, &rows))
                    .map_err(write_error);
            }
            return write_result(output, json!({"executors": executors}));
        }
        Show { id } => {
            return write_result(
                output,
                require_executor(client.list_executors(signal).await?, id)?,
            );
        }
        Providers => {
            let providers = client.get_executor_providers(signal).await?;
            if !json {
                let rows = providers
                    .iter()
                    .map(|entry| {
                        vec![
                            entry.id.clone(),
                            terminal_line(&entry.label),
                            entry.executor_ids.join(", "),
                        ]
                    })
                    .collect::<Vec<_>>();
                let headings = ["ID", "LABEL", "EXECUTORS"].map(str::to_owned);
                return output
                    .result(&format_text_table(&headings, &rows))
                    .map_err(write_error);
            }
            return write_result(output, json!({"providers": providers}));
        }
        Wait { id, timeout_ms } => {
            return write_result(
                output,
                wait_ready(client, id, Duration::from_millis(*timeout_ms), signal).await?,
            );
        }
        Connection { id, output_path } => {
            let target = output_path.as_deref().map(|output_path| DocumentOutput {
                output_path,
                phase: CliErrorPhase::Executors,
                noun: "connection",
                no_overwrite_hint: Some("choose a new output path"),
            });
            if let Some(target) = target {
                refuse_existing_document_output(target).await?;
            }
            let connection = client.get_executor_connection(id, signal).await?;
            if let Some(target) = target {
                publish_atomic_document(
                    target,
                    &format!("{}\n", connection.connection_url),
                    false,
                    "connection",
                    signal,
                    Uuid::new_v4,
                )
                .await?;
                return output
                    .diagnostic(&format!(
                        "Connection credential written to {}",
                        terminal_line(target.output_path)
                    ))
                    .map_err(write_error);
            }
            if !json {
                return output
                    .result(&terminal_line(&connection.connection_url))
                    .map_err(write_error);
            }
            return write_result(output, &connection);
        }
        _ => {}
    }
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(interrupted());
    }
    on_submission();
    mutate(&command.operation, client, json, output, signal).await.map_err(|error| {
        if is_definitive_mutation_rejection(&error) { error } else {
            executor_error("executor configuration outcome is unknown; inspect executors and provider assignments before retrying. No automatic retry was made.").with_cause(error).into()
        }
    })
}

async fn mutate(
    operation: &ExecutorOperation,
    client: &GarconClient,
    json: bool,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    use ExecutorOperation::*;
    match operation {
        Create { request } => {
            let id = client.create_executor(request, signal).await?;
            if json {
                write_result(output, json!({"id": id}))
            } else {
                output.result(&id).map_err(write_error)
            }
        }
        Delete { id } => {
            let remaining = client.delete_executor(id, signal).await?;
            if remaining.iter().any(|entry| entry.id == *id) {
                return Err(executor_error("executor deletion was not confirmed").into());
            }
            write_result(output, json!({"id": id, "deleted": true}))
        }
        AssignProvider { id, provider_id } | UnassignProvider { id, provider_id } => {
            let assigned = matches!(operation, AssignProvider { .. });
            let providers = if assigned {
                client
                    .assign_executor_provider(id, provider_id, signal)
                    .await?
            } else {
                client
                    .unassign_executor_provider(id, provider_id, signal)
                    .await?
            };
            let is_assigned = providers
                .iter()
                .find(|entry| entry.id == *provider_id)
                .is_some_and(|entry| entry.executor_ids.contains(id));
            if is_assigned != assigned {
                return Err(executor_error("provider assignment was not confirmed").into());
            }
            write_result(
                output,
                json!({"executorId": id, "providerId": provider_id, "assigned": assigned}),
            )
        }
        Update { id, request } => write_result(
            output,
            require_executor(client.update_executor(id, request, signal).await?, id)?,
        ),
        Enable { id } | Disable { id } => {
            let request = UpdateExecutorRequest {
                enabled: Some(matches!(operation, Enable { .. })),
                allow_executor_management: None,
                label: None,
                allow_controller_cli: None,
                connection: None,
            };
            write_result(
                output,
                require_executor(client.update_executor(id, &request, signal).await?, id)?,
            )
        }
        _ => Err(executor_error("this executor command does not mutate executors").into()),
    }
}

fn write_result(
    output: &mut CliOutput<impl Write, impl Write>,
    value: impl Serialize,
) -> Result<(), GarconClientError> {
    let result = serde_json::to_string(&value).map_err(write_error)?;
    output.result(&terminal_line(&result)).map_err(write_error)
}

fn availability(value: ExecutorSnapshotAvailability) -> &'static str {
    match value {
        ExecutorSnapshotAvailability::Ready => "ready",
        ExecutorSnapshotAvailability::Reconnecting => "reconnecting",
        ExecutorSnapshotAvailability::Offline => "offline",
    }
}

fn bulk_availability(value: ExecutorBulkAvailability) -> &'static str {
    match value {
        ExecutorBulkAvailability::Connecting => "connecting",
        ExecutorBulkAvailability::Ready => "ready",
        ExecutorBulkAvailability::Reconnecting => "reconnecting",
        ExecutorBulkAvailability::Offline => "offline",
    }
}

#[cfg(test)]
mod tests;
