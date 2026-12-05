use std::{future::Future, pin::Pin, sync::Arc};

use garcon_interface::host::{AgentResolveCredentialRequest, AgentResolvedCredential};

use crate::OwnedExecutorError;

#[derive(Debug)]
pub struct CredentialOrigin {
    executor_id: String,
    integration_id: String,
}

impl CredentialOrigin {
    /// Identity comes from the receiving connection or Local host, not a request body.
    pub fn from_receiver(executor_id: String, integration_id: String) -> Self {
        Self {
            executor_id,
            integration_id,
        }
    }

    pub fn executor_id(&self) -> &str {
        &self.executor_id
    }

    pub fn integration_id(&self) -> &str {
        &self.integration_id
    }
}

pub type CredentialResult = Result<Option<AgentResolvedCredential>, OwnedExecutorError>;
pub type CredentialFuture = Pin<Box<dyn Future<Output = CredentialResult> + Send>>;

pub type CredentialResolver =
    Arc<dyn Fn(CredentialOrigin, AgentResolveCredentialRequest) -> CredentialFuture + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::CredentialOrigin;

    #[test]
    fn receiver_identity_keeps_the_executor_and_integration_separate() {
        let origin = CredentialOrigin::from_receiver(
            "11111111-1111-4111-8111-111111111111".into(),
            "fixture-integration".into(),
        );
        assert_eq!(origin.executor_id(), "11111111-1111-4111-8111-111111111111");
        assert_eq!(origin.integration_id(), "fixture-integration");
    }
}
