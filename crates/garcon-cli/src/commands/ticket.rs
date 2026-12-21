use std::io::Write;

use garcon_contract::{
    ticket_commands::{
        TicketMutationPayload, TicketReadPayload, parse_http_ticket_mutation_request,
        parse_markup_ticket_mutation_payload,
    },
    tickets::{TICKET_LIMITS, TicketProjectKind},
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    args::{
        ticket::{TicketCliCommand, TicketOperation, TicketRetry, ticket_error},
        ticket_stdin::validate_ticket_stdin,
    },
    client::{GarconClient, GarconClientError, is_definitive_mutation_rejection},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{
        CliOutput,
        ticket::{
            format_ticket_detail, format_ticket_history, format_ticket_list,
            format_ticket_mutation, ticket_json_output, ticket_retry_diagnostic,
        },
    },
};

pub fn apply_ticket_stdin(
    mut command: TicketCliCommand,
    text: &str,
) -> Result<TicketCliCommand, CliError> {
    let text = validate_ticket_stdin(text)?;
    let TicketOperation::Mutate(mut payload) = command.operation else {
        return Err(argument_error("This ticket command does not accept stdin"));
    };
    match &mut payload {
        TicketMutationPayload::Create { input } => input.description = text,
        TicketMutationPayload::Comment { body, .. }
        | TicketMutationPayload::CommentEdit { body, .. } => *body = text,
        TicketMutationPayload::Close { comment, .. } => *comment = Some(text),
        _ => return Err(argument_error("This ticket command does not accept stdin")),
    }
    let value = serde_json::to_value(&payload).map_err(ticket_error)?;
    command.operation = TicketOperation::Mutate(
        parse_markup_ticket_mutation_payload(&value).map_err(ticket_error)?,
    );
    command.reads_body_from_stdin = false;
    Ok(command)
}

pub async fn run_ticket_command(
    command: &TicketCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    on_submission_started: impl FnOnce(),
) -> Result<(), GarconClientError> {
    if command.reads_body_from_stdin {
        return Err(argument_error("Ticket stdin has not been read").into());
    }
    let mut payload = match &command.operation {
        TicketOperation::Read(read) => {
            let text = match read {
                TicketReadPayload::List { query } => {
                    let value = client.list_tickets(query, signal).await?;
                    if command.json {
                        ticket_json_output(&value)
                    } else {
                        Ok(format_ticket_list(&value))
                    }
                }
                TicketReadPayload::Read { query } => {
                    let value = client.read_ticket(query, signal).await?;
                    if command.json {
                        ticket_json_output(&value)
                    } else {
                        Ok(format_ticket_detail(&value))
                    }
                }
                TicketReadPayload::History { query } => {
                    let value = client.get_ticket_history(query, signal).await?;
                    if command.json {
                        ticket_json_output(&value)
                    } else {
                        format_ticket_history(&value)
                    }
                }
            }
            .map_err(output_error)?;
            output.result(&text).map_err(output_error)?;
            return Ok(());
        }
        TicketOperation::Mutate(payload) => payload.clone(),
    };
    let identity = match &command.retry {
        Some(retry) => retry.clone(),
        None => TicketRetry {
            request_id: Uuid::new_v4().to_string(),
            expected_store_id: client.get_ticket_bootstrap(signal).await?.version.store_id,
        },
    };
    let mut kind = "explicit";
    if let TicketMutationPayload::Create { input } = &mut payload
        && input.project.project.is_none()
    {
        let cwd = command
            .cwd
            .as_deref()
            .filter(|cwd| !cwd.is_empty() && command.retry.is_none())
            .ok_or_else(|| {
                argument_error("A new create needs a directory or an explicit project")
            })?;
        let resolved = client.get_ticket_project_default(cwd, signal).await?;
        input.project.project = Some(resolved.project);
        kind = match resolved.kind {
            TicketProjectKind::Folder => "folder",
            TicketProjectKind::Repository => "repository",
        };
    }
    let mut raw = json!({
        "requestId": identity.request_id,
        "expectedStoreId": identity.expected_store_id,
        "payload": payload,
    });
    if let Some(from_chat_id) = &command.from_chat_id {
        raw["fromChatId"] = json!(from_chat_id);
    }
    let request = parse_http_ticket_mutation_request(&raw).map_err(ticket_error)?;
    let bytes = serde_json::to_vec(&request).map_err(output_error)?.len();
    if bytes > TICKET_LIMITS.request_bytes {
        return Err(argument_error(
            "Encoded ticket request exceeds 64 KiB; reduce the submitted body",
        )
        .into());
    }
    output
        .diagnostic(&ticket_retry_diagnostic(
            &request,
            kind,
            &command.connection,
            client.default_executor_id(),
        ))
        .map_err(output_error)?;
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(CliError::new(
            CliErrorPhase::Tickets,
            "terminal interrupted",
            CliExitCode::Interrupted,
        )
        .into());
    }
    on_submission_started();
    let result = client.mutate_ticket(&request, signal).await.map_err(|error| {
        if is_definitive_mutation_rejection(&error) {
            error
        } else {
            CliError::new(CliErrorPhase::Tickets,
                "Save not confirmed. Inspect the ticket or retry the same request with the printed identity and identical body.",
                CliExitCode::ConnectionFailure).with_cause(error).into()
        }
    })?;
    let text = if command.json {
        ticket_json_output(&result).map_err(output_error)?
    } else {
        format_ticket_mutation(&result)
    };
    output.result(&text).map_err(output_error)?;
    Ok(())
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::Tickets,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
