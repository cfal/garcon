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
    contracts::{TicketAuthority, TicketMutationContext, script_ticket_context},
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

pub async fn read(
    service: &TicketService,
    chat_id: &str,
    payload: TicketReadPayload,
    signal: &CancellationToken,
    check: impl FnOnce() -> ExecutorResult<()>,
) -> Result<ScriptCallResult, TicketOperationError> {
    let result = service
        .reader(signal, || {
            check_cancel(signal)?;
            check()
        })
        .await
        .map_err(|error| refused(error.into()))?
        .read_bounded(
            payload,
            TicketAuthority::Chat {
                chat_id: chat_id.to_owned(),
            },
        )
        .await;
    match result.map_err(|error| refused(error.into()))? {
        TicketResultData::List(page) => Ok(ScriptCallResult::TicketList(page)),
        TicketResultData::Read(detail) => Ok(ScriptCallResult::TicketRead(detail)),
        TicketResultData::History(page) => Ok(ScriptCallResult::TicketHistory(page)),
        TicketResultData::Mutation(_) => Err(refused("Expected a ticket read result.".into())),
    }
}

pub struct PreparedTicketWrite<'a> {
    service: &'a TicketService,
    signal: &'a CancellationToken,
    reference: Option<&'a str>,
    payload: MarkupTicketMutationPayload,
    context: TicketMutationContext,
    plan: TicketWritePlan,
}

enum TicketWritePlan {
    Write,
    InferProject,
    Recover(Result<TicketMutationReceipt, TicketOperationError>),
}

pub async fn prepare_write<'a>(
    service: &'a TicketService,
    source: TicketOperationSource<'_>,
    reference: Option<&'a str>,
    payload: MarkupTicketMutationPayload,
    signal: &'a CancellationToken,
    check: impl Fn() -> ExecutorResult<()>,
) -> Result<PreparedTicketWrite<'a>, TicketOperationError> {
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
    let plan = if matches!(&payload, TicketMutationPayload::Create { input } if input.project.project.is_none())
    {
        let lookup = service.lookup_operation(&context, signal, check).await;
        check().map_err(refused)?;
        match lookup.map_err(|error| refused(error.into())) {
            Ok(Some(existing)) => TicketWritePlan::Recover(Ok(ticket_mutation_receipt(&existing))),
            Ok(None) => TicketWritePlan::InferProject,
            Err(
                conflict @ TicketOperationError::Refused {
                    code: ErrorCode::TICKET_REQUEST_CONFLICT,
                    ..
                },
            ) => TicketWritePlan::Recover(Err(conflict)),
            Err(error) => return Err(error),
        }
    } else {
        TicketWritePlan::Write
    };
    Ok(PreparedTicketWrite {
        service,
        signal,
        reference,
        payload,
        context,
        plan,
    })
}

impl PreparedTicketWrite<'_> {
    pub fn is_recovery(&self) -> bool {
        matches!(self.plan, TicketWritePlan::Recover(_))
    }

    pub fn needs_project(&self) -> bool {
        matches!(self.plan, TicketWritePlan::InferProject)
    }
}

pub async fn finish_write(
    prepared: PreparedTicketWrite<'_>,
    check: impl Fn() -> ExecutorResult<()>,
    admit: impl FnOnce() -> ExecutorResult<()>,
    resolve_project: impl AsyncFnOnce() -> ExecutorResult<String>,
) -> Result<TicketMutationReceipt, TicketOperationError> {
    let PreparedTicketWrite {
        service,
        signal,
        reference,
        payload,
        context,
        plan,
    } = prepared;
    let check = || {
        check_cancel(signal)?;
        check()
    };
    check().map_err(refused)?;
    let project = match plan {
        TicketWritePlan::Recover(result) => {
            admit().map_err(refused)?;
            service
                .check_mutation_admission(&context)
                .map_err(|error| refused(error.into()))?;
            return result;
        }
        TicketWritePlan::InferProject => Some(resolve_project().await),
        TicketWritePlan::Write => None,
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
