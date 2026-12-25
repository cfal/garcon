use std::cell::Cell;

use garcon_contract::{
    error_codes::ErrorCode,
    garcon_ticket_result::{TicketMutationReceipt, TicketResultData, ticket_mutation_receipt},
    ticket_commands::{TicketMutationPayload, TicketReadPayload, parse_ticket_mutation_payload},
    tickets::TicketActor,
    workflows::WorkflowBrowserActor,
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::ticket_error::validate_ticket_input;
use garcon_stores::tickets::{
    contracts::{
        TicketAuthority, TicketCaller, TicketMutationContext, TicketPrincipal,
        derive_ticket_caller, ticket_fingerprint, validate_ticket_caller,
    },
    service::TicketService,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

pub use crate::script_operations::tickets::TicketOperationError;
use crate::script_operations::tickets::{check_cancel, refused, write_failed};

pub struct WorkflowTicketCaller(TicketCaller);

impl WorkflowTicketCaller {
    pub fn read_authority(&self) -> TicketAuthority {
        self.0.authority.clone()
    }

    pub fn from_confirmed_actor(
        actor: &str,
        username: Option<&str>,
    ) -> Result<Self, TicketOperationError> {
        let principal = match (WorkflowBrowserActor::parse(actor), username) {
            (Some(WorkflowBrowserActor::Local), None) => TicketPrincipal::Local,
            (Some(WorkflowBrowserActor::Account(key)), Some(username))
                if !key.is_empty() && !key.chars().any(char::is_control) =>
            {
                TicketPrincipal::Authenticated { key, username }
            }
            _ => return Err(invalid_caller()),
        };
        derive_ticket_caller(principal, None)
            .map(Self)
            .map_err(|error| refused(error.into()))
    }
}

pub struct WorkflowTicketIdentity<'a> {
    pub run_id: &'a str,
    pub operation_id: &'a str,
    pub attempt: u32,
    pub expected_store_id: &'a str,
}

pub async fn read(
    service: &TicketService,
    authority: TicketAuthority,
    payload: TicketReadPayload,
    signal: &CancellationToken,
    check: impl FnOnce() -> ExecutorResult<()>,
) -> Result<TicketResultData, TicketOperationError> {
    service
        .reader(signal, || {
            check_cancel(signal)?;
            check()
        })
        .await
        .map_err(|error| refused(error.into()))?
        .read_bounded(payload, authority)
        .await
        .map_err(|error| refused(error.into()))
}

pub async fn write(
    service: &TicketService,
    caller: &WorkflowTicketCaller,
    identity: WorkflowTicketIdentity<'_>,
    payload: TicketMutationPayload,
    signal: &CancellationToken,
    admit: impl FnOnce() -> ExecutorResult<()>,
) -> Result<TicketMutationReceipt, TicketOperationError> {
    check_cancel(signal).map_err(refused)?;
    let mut caller = caller.0.clone();
    let TicketActor::User {
        workflow_run_id, ..
    } = &mut caller.actor
    else {
        return Err(invalid_caller());
    };
    *workflow_run_id = Some(identity.run_id.to_owned());
    let caller = validate_ticket_caller(caller).map_err(|error| refused(error.into()))?;
    let payload = validate_ticket_input(|| -> ExecutorResult<_> {
        Ok(parse_ticket_mutation_payload(&serde_json::to_value(
            payload,
        )?)?)
    })
    .map_err(refused)?;
    let fingerprint =
        ticket_fingerprint(&payload, &caller).map_err(|error| refused(error.into()))?;
    let context = TicketMutationContext {
        caller,
        expected_store_id: identity.expected_store_id.to_owned(),
        source: None,
        operation_key: json!([
            "workflow",
            identity.run_id,
            identity.operation_id,
            identity.attempt,
        ])
        .to_string(),
        fingerprint,
    };
    let admitted = Cell::new(false);
    service
        .write_or_replay(
            || Ok(payload),
            context,
            signal,
            || {
                check_cancel(signal)?;
                admit()?;
                admitted.set(true);
                Ok(())
            },
        )
        .await
        .map(|write| ticket_mutation_receipt(&write))
        .map_err(|error| write_failed(error.into(), admitted.get(), None))
}

fn invalid_caller() -> TicketOperationError {
    TicketOperationError::Refused {
        code: ErrorCode::TICKET_UNAUTHORIZED,
        message: "Ticket access requires the recorded approving browser principal.".to_owned(),
    }
}

#[cfg(test)]
mod tests;
