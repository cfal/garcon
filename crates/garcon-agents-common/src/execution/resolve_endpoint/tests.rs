use std::cell::Cell;

use async_trait::async_trait;
use garcon_base::errors::ErrorInput;
use garcon_interface::{diagnostics::diagnostic_error_code, host::AgentResolvedCredential};
use tokio_util::sync::CancellationToken;

use super::*;

struct Reader<F> {
    calls: Cell<usize>,
    resolve: F,
}

#[async_trait(?Send)]
impl<F> AgentApiProviderReader for Reader<F>
where
    F: Fn(AgentResolveCredentialRequest) -> ExecutorResult<Option<AgentResolvedCredential>>,
{
    async fn resolve_credential(
        &self,
        request: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        self.calls.update(|n| n + 1);
        assert_eq!(request.reference.revision, 1);
        assert_eq!(request.reference.endpoint_id, "endpoint");
        (self.resolve)(request)
    }
}

fn endpoint() -> AgentEndpointSelection {
    garcon_js::json::from_str(r#"{
        "proxy":{"mode":"inherit"},"apiProviderId":"provider","endpointId":"endpoint","providerLabel":"Provider","protocol":"openai-compatible",
        "baseUrl":"https://example.test","model":"model","isLocal":false,"capabilities":{"chatCompletions":false,"responses":true},
        "headers":{},"credential":{"kind":"api-provider-endpoint","revision":1,"apiProviderId":"provider","endpointId":"endpoint"}
    }"#).unwrap()
}

#[tokio::test]
async fn distinguishes_an_explicit_key_from_denied_credential_resolution() {
    for value in [Some("synthetic"), Some(""), None] {
        let reader = Reader {
            calls: Cell::new(0),
            resolve: |_| {
                Ok(value.map(|value| AgentResolvedCredential {
                    api_key: value.into(),
                    headers: [(
                        "x-synthetic-gateway".to_owned(),
                        "synthetic-header".to_owned(),
                    )]
                    .into(),
                }))
            },
        };
        let selection = endpoint();
        let result =
            resolve_agent_endpoint(&reader, Some(selection.clone()), &CancellationToken::new())
                .await;
        if let Some(value) = value {
            let resolved = result.unwrap().unwrap();
            assert_eq!(resolved.selection, selection);
            assert_eq!(resolved.credential.as_deref(), Some(value));
            assert!(resolved.selection.headers.is_empty());
            assert_eq!(
                resolved.headers().collect::<Vec<_>>(),
                [(
                    &"x-synthetic-gateway".to_owned(),
                    &"synthetic-header".to_owned()
                )]
            );
            assert!(resolved.reject_private_headers("Synthetic").is_err());
        } else {
            let error = result.err().unwrap();
            assert_eq!(
                error.downcast_ref::<AgentCallError>().unwrap().code,
                AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE
            );
        }
        assert_eq!(reader.calls.get(), 1);
    }
}

#[tokio::test]
async fn fails_definitely_and_retryably_when_the_credential_read_has_an_unknown_outcome() {
    assert_reports_retryable_read_failure(AgentDeliveryOutcome::Unknown).await;
}

#[tokio::test]
async fn fails_the_same_way_when_the_credential_read_never_reached_the_controller() {
    assert_reports_retryable_read_failure(AgentDeliveryOutcome::NotDispatched).await;
}

async fn assert_reports_retryable_read_failure(outcome: AgentDeliveryOutcome) {
    for lost_session in [false, true] {
        let reader = Reader {
            calls: Cell::new(0),
            resolve: |_| {
                let message = "Synthetic credential failure";
                if lost_session {
                    Err(ExecutorSessionLostError::new(outcome, message).into())
                } else {
                    Err(AgentCallError::new(outcome, message).into())
                }
            },
        };
        let error = resolve_agent_endpoint(&reader, Some(endpoint()), &CancellationToken::new())
            .await
            .err()
            .unwrap();
        let error = error.downcast_ref::<AgentCallError>().unwrap();
        assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
        assert_eq!(error.code, AgentIntegrationErrorCode::UNAVAILABLE);
        assert_eq!(
            error.message,
            "Provider credential could not be read from the controller. Try again."
        );
        assert_eq!(reader.calls.get(), 1);
    }
}

#[tokio::test]
async fn leaves_a_definitive_credential_read_refusal_unchanged() {
    let expected = AgentCallError::new(
        AgentDeliveryOutcome::Rejected,
        "Synthetic credential failure",
    );
    let reader = Reader {
        calls: Cell::new(0),
        resolve: |_| Err(expected.clone().into()),
    };
    let error = resolve_agent_endpoint(&reader, Some(endpoint()), &CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(error.downcast_ref::<AgentCallError>().unwrap(), &expected);
    assert_eq!(reader.calls.get(), 1);
}

struct CancelledAdmission(CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for CancelledAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    fn abort_reason(&self) -> Option<String> {
        self.0
            .is_cancelled()
            .then(|| "Synthetic cancellation".into())
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("credential lookup does not launch a turn")
    }
}

#[tokio::test]
async fn reports_cancellation_rather_than_a_credential_read_that_the_cancellation_left_unknown() {
    let reader = Reader {
        calls: Cell::new(0),
        resolve: |request: AgentResolveCredentialRequest| {
            request.signal.cancel();
            Err(AgentCallError::new(AgentDeliveryOutcome::Unknown, "Lost credential read").into())
        },
    };
    let admission = CancelledAdmission(CancellationToken::new());
    let error = resolve_agent_endpoint_with_admission(&reader, Some(endpoint()), &admission)
        .await
        .err()
        .unwrap();
    assert_eq!(
        diagnostic_error_code(ErrorInput::Error(error.as_ref())),
        "Error"
    );
    assert_eq!(error.to_string(), "Synthetic cancellation");
    assert_eq!(reader.calls.get(), 1);
}

#[tokio::test]
async fn detects_cancellation_before_acquisition_and_after_an_uncertain_credential_read() {
    let reader = Reader {
        calls: Cell::new(0),
        resolve: |request: AgentResolveCredentialRequest| {
            request.signal.cancel();
            Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "Synthetic lost session",
            )
            .into())
        },
    };
    let signal = CancellationToken::new();
    let mut keyless = endpoint();
    keyless.credential.take();
    assert!(
        resolve_agent_endpoint(&reader, Some(keyless), &signal)
            .await
            .unwrap()
            .unwrap()
            .credential
            .is_none()
    );
    assert!(
        resolve_agent_endpoint(&reader, None, &signal)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(reader.calls.get(), 0);
    for _ in 0..2 {
        let error = resolve_agent_endpoint(&reader, Some(endpoint()), &signal)
            .await
            .err()
            .unwrap();
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(error.as_ref())),
            "AbortError"
        );
        assert_eq!(error.to_string(), "The operation was aborted.");
    }
    assert_eq!(reader.calls.get(), 1);
}
