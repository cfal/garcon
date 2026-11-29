use std::{cell::Cell, pin::pin, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_agent_codex::CodexAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_v5::AgentStartRequestV5,
    host::{
        AgentApiProviderReader, AgentEnvironmentReader, AgentResolveCredentialRequest,
        AgentResolvedCredential,
    },
    integration::AgentIntegrationClass,
    producer::AgentProducerBindRequest,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[path = "support/admission.rs"]
mod admission;
use admission::{Admission, assert_matches_receipt, cancellation_cases};

struct Credential {
    entered: Cell<bool>,
    reject: bool,
}

#[async_trait(?Send)]
impl AgentApiProviderReader for Credential {
    async fn resolve_credential(
        &self,
        request: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        self.entered.set(true);
        request.signal.cancelled().await;
        if self.reject {
            return Err(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Provider access refused",
            )
            .into());
        }
        Ok(None)
    }
}

struct AbortBeforeAuth(CancellationToken);

impl AgentEnvironmentReader for AbortBeforeAuth {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        if name == "OPENAI_BASE_URL" {
            self.0.cancel();
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
enum Boundary {
    Credential,
    CredentialRefusal,
    Authentication,
}

async fn rejection(reason: &str, boundary: Boundary) -> Box<dyn std::error::Error> {
    let root = tempfile::tempdir().unwrap();
    let mut host = conformance_host("codex", root.path()).unwrap();
    let scope = host.scope.clone();
    let admission = Rc::new(Admission::new(reason));
    let provider = Rc::new(Credential {
        entered: Cell::new(false),
        reject: matches!(boundary, Boundary::CredentialRefusal),
    });
    let endpoint = match boundary {
        Boundary::Credential | Boundary::CredentialRefusal => {
            host.api_providers = provider.clone();
            json!({"apiProviderId":"fixture","endpointId":"fixture_endpoint","providerLabel":"Fixture",
                "protocol":"openai-compatible","baseUrl":"http://localhost","model":"model","isLocal":true,
                "headers":{},"credential":{"kind":"api-provider-endpoint","apiProviderId":"fixture",
                    "endpointId":"fixture_endpoint","revision":1}})
        }
        Boundary::Authentication => {
            host.environment = Rc::new(AbortBeforeAuth(admission.signal.clone()));
            Value::Null
        }
    };
    let integration = CodexAgentIntegration.create(host);
    let request: AgentStartRequestV5 = serde_json::from_value(json!({
        "chatId":"chat","projectPath":root.path(),"model":"gpt-6-sol","permissionMode":"default",
        "thinkingMode":"none","settings": {"ownerId":"codex","schemaVersion":1,"values":{}},
        "endpoint":endpoint,"runId":"run", "producerBinding": {
            "executorId":scope.executor_id,"instanceId":scope.instance_id,"integrationId":scope.integration_id,
            "kind":"producer","id":"binding"
        },"prompt":"synthetic","attachments":[],"carriedContext":null
    })).unwrap();
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                chat_id: request.context.chat_id.clone(),
                binding: request.context.producer_binding.clone(),
            },
            None,
        )
        .await
        .unwrap();

    let mut start = pin!(integration.execution.start_with_admission(
        request,
        Some(ExecutorCallOptions {
            signal: Some(admission.signal.clone()),
            ..Default::default()
        }),
        Some(admission.clone())
    ));
    if matches!(boundary, Boundary::Credential | Boundary::CredentialRefusal) {
        assert!(futures::poll!(&mut start).is_pending());
        assert!(provider.entered.get());
        admission.signal.cancel();
    }
    tokio::time::timeout(Duration::from_secs(2), start)
        .await
        .unwrap()
        .unwrap_err()
}

#[tokio::test]
async fn codex_credential_and_auth_abort_messages_match_original_command_receipts() {
    for (reason, receipt) in cancellation_cases() {
        for boundary in [Boundary::Credential, Boundary::Authentication] {
            let error = rejection(reason, boundary).await;
            assert_matches_receipt(error.as_ref(), &receipt);
        }
    }
}

#[tokio::test]
async fn a_definite_credential_refusal_is_retained_when_the_admission_is_cancelled() {
    let error = rejection("Turn interrupted by the user", Boundary::CredentialRefusal).await;
    let error = error.downcast_ref::<AgentCallError>().unwrap();
    assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
    assert_eq!(error.to_string(), "Provider access refused");
}
