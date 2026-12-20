use std::{cell::Cell, error::Error};

use garcon_base::errors::abort_error;
use garcon_contract::{
    error_codes::ErrorCode,
    garcon_ticket_result::{TicketMutationReceipt, TicketResultData, ticket_mutation_receipt},
    script::ScriptCallResult,
    ticket_commands::{
        MarkupTicketMutationPayload, TicketMutationPayload, TicketReadPayload,
        parse_ticket_mutation_payload,
    },
    ticket_validation::ticket_ref,
    tickets::TicketSource,
};
use garcon_interface::{diagnostics::is_abort_error, resources::ExecutorResult};
use garcon_interface::{
    domain_error::as_domain_error,
    ticket_error::{TicketDomainError, validate_ticket_input},
};
use garcon_stores::tickets::{
    contracts::{TicketAuthority, script_ticket_context},
    service::TicketService,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

pub struct TicketOperationSource<'a> {
    pub chat_id: &'a str,
    pub transcript_view_id: &'a str,
    pub ordinal: u64,
    pub call_index: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TicketOperationError {
    Refused { code: ErrorCode, message: String },
    Unknown { reference: Option<String> },
}

pub enum TicketReadFormat {
    Script,
    Markup { identity: serde_json::Value },
}

pub async fn read(
    service: &TicketService,
    chat_id: &str,
    payload: TicketReadPayload,
    format: TicketReadFormat,
    signal: &CancellationToken,
    check: impl FnOnce() -> ExecutorResult<()>,
) -> Result<ScriptCallResult, TicketOperationError> {
    let reader = service
        .reader(signal, || {
            check_cancel(signal)?;
            check()
        })
        .await
        .map_err(|error| refused(error.into()))?;
    let authority = TicketAuthority::Chat {
        chat_id: chat_id.to_owned(),
    };
    let result = match format {
        TicketReadFormat::Script => reader.read_bounded(payload, authority).await,
        TicketReadFormat::Markup { identity } => {
            reader.read_command(payload, authority, identity).await
        }
    };
    match result.map_err(|error| refused(error.into()))? {
        TicketResultData::List(page) => Ok(ScriptCallResult::TicketList(page)),
        TicketResultData::Read(detail) => Ok(ScriptCallResult::TicketRead(detail)),
        TicketResultData::History(page) => Ok(ScriptCallResult::TicketHistory(page)),
        TicketResultData::Mutation(_) => Err(refused("Expected a ticket read result.".into())),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "The origin, immutable call and admission callbacks belong to distinct owners"
)]
pub async fn write(
    service: &TicketService,
    source: TicketOperationSource<'_>,
    reference: Option<&str>,
    payload: MarkupTicketMutationPayload,
    signal: &CancellationToken,
    check: impl Fn() -> ExecutorResult<()>,
    admit: impl FnOnce() -> ExecutorResult<()>,
    resolve_project: impl AsyncFnOnce() -> ExecutorResult<String>,
) -> Result<TicketMutationReceipt, TicketOperationError> {
    let check = || {
        check_cancel(signal)?;
        check()
    };
    check().map_err(refused)?;
    if let Some(reference) = reference {
        validate_ticket_input(|| ticket_ref(&json!(reference)).map(|_| ())).map_err(refused)?;
    }
    let context = script_ticket_context(
        service.store_id().to_owned(),
        TicketSource {
            chat_id: source.chat_id.to_owned(),
            transcript_view_id: source.transcript_view_id.to_owned(),
            ordinal: source.ordinal,
        },
        source.call_index,
        reference,
        &payload,
    )
    .map_err(|error| refused(error.into()))?;
    let infer_project = matches!(&payload, TicketMutationPayload::Create { input } if input.project.project.is_none());
    let project = if infer_project {
        if let Some(existing) = service
            .lookup_operation(&context, signal, check)
            .await
            .map_err(|error| refused(error.into()))?
        {
            check().map_err(refused)?;
            admit().map_err(refused)?;
            return Ok(ticket_mutation_receipt(&existing));
        }
        check().map_err(refused)?;
        Some(resolve_project().await)
    } else {
        None
    };
    let admitted = Cell::new(false);
    let preparation_failed = Cell::new(false);
    let result = service
        .write_or_replay(
            || {
                let prepared = (|| {
                    let mut value = serde_json::to_value(payload)?;
                    if let Some(project) = project {
                        value["input"]["project"] = json!(project?);
                    }
                    validate_ticket_input(|| parse_ticket_mutation_payload(&value))
                })();
                preparation_failed.set(prepared.is_err());
                prepared
            },
            context,
            signal,
            || {
                check()?;
                admit()?;
                admitted.set(true);
                Ok(())
            },
        )
        .await;
    result
        .map(|write| ticket_mutation_receipt(&write))
        .map_err(|error| {
            write_failed(
                error.into(),
                admitted.get() && !preparation_failed.get(),
                reference,
            )
        })
}

pub(crate) fn check_cancel(signal: &CancellationToken) -> ExecutorResult<()> {
    if signal.is_cancelled() {
        return Err(abort_error());
    }
    Ok(())
}

pub(crate) fn write_failed(
    error: Box<dyn Error>,
    admitted: bool,
    reference: Option<&str>,
) -> TicketOperationError {
    let store_outcome_known = error
        .downcast_ref::<TicketDomainError>()
        .is_some_and(|domain| {
            !matches!(
                ErrorCode::from(domain.code),
                ErrorCode::TICKET_STORAGE_UNAVAILABLE | ErrorCode::TICKET_INTERNAL_ERROR
            )
        });
    if admitted && !store_outcome_known {
        return TicketOperationError::Unknown {
            reference: reference.map(str::to_owned),
        };
    }
    refused(error)
}

pub(crate) fn refused(error: Box<dyn Error>) -> TicketOperationError {
    let (code, message) = if let Some(domain) = error.downcast_ref::<TicketDomainError>() {
        (ErrorCode::from(domain.code), domain.message.clone())
    } else if let Some(domain) = as_domain_error(error.as_ref()) {
        (domain.code, domain.message.clone())
    } else if is_abort_error(error.as_ref()) {
        (
            ErrorCode::REQUEST_CANCELLED,
            "The ticket call was cancelled before completion.".to_owned(),
        )
    } else {
        (
            ErrorCode::TICKET_INTERNAL_ERROR,
            "The ticket call could not complete.".to_owned(),
        )
    };
    TicketOperationError::Refused { code, message }
}

#[cfg(test)]
mod tests;
