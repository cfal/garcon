use garcon_contract::agent_execution::AgentEndpointSelection;
use garcon_interface::errors::executor_disconnect::ExecutorSessionLostError;
use garcon_interface::{
    abort_signal::AbortSignal,
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution::AgentExecutionAdmission,
    host::{AgentApiProviderReader, AgentResolveCredentialRequest},
    resources::ExecutorResult,
};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use super::admission::{assert_execution_open, check_signal};

pub struct ResolvedAgentEndpoint {
    pub selection: AgentEndpointSelection,
    pub credential: Option<String>,
    pub private_headers: IndexMap<String, String>,
}

impl ResolvedAgentEndpoint {
    pub fn headers(&self) -> impl Iterator<Item = (&String, &String)> {
        self.selection
            .headers
            .iter()
            .filter(|(name, _)| {
                !self
                    .private_headers
                    .keys()
                    .any(|private| private.eq_ignore_ascii_case(name))
            })
            .chain(&self.private_headers)
    }

    pub fn reject_private_headers(&self, integration: &str) -> Result<(), AgentIntegrationError> {
        if self.private_headers.is_empty() {
            return Ok(());
        }
        Err(AgentIntegrationError::new(
            AgentIntegrationErrorCode::INVALID_ENDPOINT,
            format!(
                "{integration} cannot send this provider's custom headers. Use a profile without custom headers."
            ),
            false,
            None,
        ))
    }
}

pub async fn resolve_agent_endpoint(
    api_providers: &dyn AgentApiProviderReader,
    selection: Option<AgentEndpointSelection>,
    signal: &CancellationToken,
) -> ExecutorResult<Option<ResolvedAgentEndpoint>> {
    resolve_endpoint(api_providers, selection, signal, || {
        check_signal(Some(signal))
    })
    .await
}

pub async fn resolve_agent_endpoint_with_abort_signal(
    api_providers: &dyn AgentApiProviderReader,
    selection: Option<AgentEndpointSelection>,
    signal: &AbortSignal,
) -> ExecutorResult<Option<ResolvedAgentEndpoint>> {
    resolve_endpoint(api_providers, selection, signal.token(), || {
        signal.throw_if_aborted()
    })
    .await
}

pub async fn resolve_agent_endpoint_with_admission(
    api_providers: &dyn AgentApiProviderReader,
    selection: Option<AgentEndpointSelection>,
    admission: &dyn AgentExecutionAdmission,
) -> ExecutorResult<Option<ResolvedAgentEndpoint>> {
    resolve_endpoint(api_providers, selection, admission.signal(), || {
        assert_execution_open(admission)
    })
    .await
}

async fn resolve_endpoint(
    api_providers: &dyn AgentApiProviderReader,
    selection: Option<AgentEndpointSelection>,
    signal: &CancellationToken,
    check: impl Fn() -> ExecutorResult<()>,
) -> ExecutorResult<Option<ResolvedAgentEndpoint>> {
    check()?;
    let Some(selection) = selection else {
        return Ok(None);
    };
    let Some(reference) = selection.credential.clone() else {
        return Ok(Some(ResolvedAgentEndpoint {
            selection,
            credential: None,
            private_headers: IndexMap::new(),
        }));
    };
    let credential = match api_providers
        .resolve_credential(AgentResolveCredentialRequest {
            reference,
            signal: signal.clone(),
        })
        .await
    {
        Ok(credential) => credential,
        Err(error)
            if call_error(error.as_ref())
                .is_some_and(|error| error.outcome != AgentDeliveryOutcome::Rejected) =>
        {
            check()?;
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Provider credential could not be read from the controller. Try again.",
            )
            .into());
        }
        Err(error) => return Err(error),
    };
    check()?;
    let credential = credential.ok_or_else(|| {
        AgentCallError::with_code(
            AgentDeliveryOutcome::Rejected,
            "Provider credential is unavailable",
            AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE,
        )
    })?;
    Ok(Some(ResolvedAgentEndpoint {
        selection,
        credential: Some(credential.api_key),
        private_headers: credential.headers,
    }))
}

pub fn call_error<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a AgentCallError> {
    error.downcast_ref::<AgentCallError>().or_else(|| {
        error
            .downcast_ref::<ExecutorSessionLostError>()
            .map(|lost| &**lost)
    })
}

#[cfg(test)]
mod tests;
