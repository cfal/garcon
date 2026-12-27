use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{errors::abort_error, sensitive::SensitiveString};
use garcon_contract::{
    agent_execution::AgentCredentialReference, api_providers::ApiProtocol, error_codes::ErrorCode,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ApiProviderDiscoveryTarget,
    host::AgentResolvedCredential,
    resources::ExecutorResult,
};
use garcon_stores::api_providers::access::{ApiProviderAccess, CredentialRelease};
use tokio_util::sync::CancellationToken;

const MAX_DISCOVERY_GRANTS: usize = 64;

#[async_trait(?Send)]
pub trait ExecutorCredentialAuthority {
    async fn resolve_integration(
        &self,
        executor_id: &str,
        protocols: &[ApiProtocol],
        reference: &AgentCredentialReference,
        signal: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<AgentResolvedCredential>>;

    async fn resolve_saved_discovery(
        &self,
        executor_id: &str,
        reference: &AgentCredentialReference,
        target: &ApiProviderDiscoveryTarget,
        signal: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<SensitiveString>>;
}

pub struct DeniedExecutorCredentials;

#[async_trait(?Send)]
impl ExecutorCredentialAuthority for DeniedExecutorCredentials {
    async fn resolve_integration(
        &self,
        _: &str,
        _: &[ApiProtocol],
        _: &AgentCredentialReference,
        _: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<AgentResolvedCredential>> {
        Err(credentials_unavailable().into())
    }

    async fn resolve_saved_discovery(
        &self,
        _: &str,
        _: &AgentCredentialReference,
        _: &ApiProviderDiscoveryTarget,
        _: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<SensitiveString>> {
        Err(credentials_unavailable().into())
    }
}

pub struct ApiProviderCredentialAuthority {
    access: Rc<ApiProviderAccess>,
}

impl ApiProviderCredentialAuthority {
    pub fn new(access: Rc<ApiProviderAccess>) -> Self {
        Self { access }
    }
}

#[async_trait(?Send)]
impl ExecutorCredentialAuthority for ApiProviderCredentialAuthority {
    async fn resolve_integration(
        &self,
        executor_id: &str,
        protocols: &[ApiProtocol],
        reference: &AgentCredentialReference,
        signal: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<AgentResolvedCredential>> {
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        let release = self
            .access
            .resolve_integration_credential(executor_id, reference, protocols)
            .await?;
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        Ok(release)
    }

    async fn resolve_saved_discovery(
        &self,
        executor_id: &str,
        reference: &AgentCredentialReference,
        target: &ApiProviderDiscoveryTarget,
        signal: CancellationToken,
    ) -> ExecutorResult<CredentialRelease<SensitiveString>> {
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        let release = self
            .access
            .resolve_saved_discovery_credential(executor_id, reference, target)
            .await?;
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        Ok(release)
    }
}

fn credentials_unavailable() -> AgentCallError {
    AgentCallError::with_code(
        AgentDeliveryOutcome::Rejected,
        "Provider credentials are unavailable",
        AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE,
    )
}

struct GrantEntry {
    executor_id: String,
    primary_session_id: String,
    target: ApiProviderDiscoveryTarget,
    key: SensitiveString,
}

#[derive(Default)]
pub(crate) struct DiscoveryGrants(RefCell<HashMap<String, GrantEntry>>);

pub struct DiscoveryGrant {
    id: String,
    grants: Weak<DiscoveryGrants>,
}

impl DiscoveryGrant {
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for DiscoveryGrant {
    fn drop(&mut self) {
        if let Some(grants) = self.grants.upgrade() {
            grants.0.borrow_mut().remove(&self.id);
        }
    }
}

impl DiscoveryGrants {
    pub(crate) fn issue(
        self: &Rc<Self>,
        executor_id: &str,
        primary_session_id: &str,
        target: &ApiProviderDiscoveryTarget,
        key: SensitiveString,
    ) -> Result<DiscoveryGrant, DomainError> {
        let mut grants = self.0.borrow_mut();
        if grants.len() >= MAX_DISCOVERY_GRANTS {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_BUSY,
                "Too many provider tests are running. Try again.",
                503,
                true,
            ));
        }
        let id = random_grant_id()?;
        grants.insert(
            id.clone(),
            GrantEntry {
                executor_id: executor_id.to_owned(),
                primary_session_id: primary_session_id.to_owned(),
                target: target.clone(),
                key,
            },
        );
        Ok(DiscoveryGrant {
            id,
            grants: Rc::downgrade(self),
        })
    }

    pub(crate) fn take(
        &self,
        id: &str,
        executor_id: &str,
        primary_session_id: &str,
        target: &ApiProviderDiscoveryTarget,
    ) -> Option<SensitiveString> {
        let mut grants = self.0.borrow_mut();
        let entry = grants.get(id)?;
        if entry.executor_id != executor_id
            || entry.primary_session_id != primary_session_id
            || &entry.target != target
        {
            return None;
        }
        grants.remove(id).map(|entry| entry.key)
    }
}

fn random_grant_id() -> Result<String, DomainError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| {
        DomainError::new(
            ErrorCode::INTERNAL_ERROR,
            "Provider test credentials could not be prepared",
            500,
            false,
        )
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use garcon_contract::{api_providers::ModelDiscoveryKind, provider_proxy::ProviderProxyPolicy};

    use super::*;

    fn target(base_url: &str) -> ApiProviderDiscoveryTarget {
        ApiProviderDiscoveryTarget {
            proxy: ProviderProxyPolicy::Inherit,
            protocol: ApiProtocol::OpenAiCompatible,
            base_url: base_url.into(),
            model_discovery: ModelDiscoveryKind::OpenAiModels,
        }
    }

    #[test]
    fn grants_release_once_to_the_bound_session_and_target() {
        let grants = Rc::new(DiscoveryGrants::default());
        let key = || SensitiveString::new("synthetic-draft-key".into());
        let grant = grants
            .issue("worker", "session-a", &target("https://a.example"), key())
            .unwrap();
        assert!(
            grants
                .take(
                    grant.id(),
                    "worker",
                    "session-b",
                    &target("https://a.example")
                )
                .is_none()
        );
        assert!(
            grants
                .take(
                    grant.id(),
                    "other",
                    "session-a",
                    &target("https://a.example")
                )
                .is_none()
        );
        assert!(
            grants
                .take(
                    grant.id(),
                    "worker",
                    "session-a",
                    &target("https://b.example")
                )
                .is_none()
        );
        assert_eq!(
            grants
                .take(
                    grant.id(),
                    "worker",
                    "session-a",
                    &target("https://a.example")
                )
                .unwrap()
                .expose(),
            "synthetic-draft-key"
        );
        assert!(
            grants
                .take(
                    grant.id(),
                    "worker",
                    "session-a",
                    &target("https://a.example")
                )
                .is_none()
        );

        let dropped = grants
            .issue("worker", "session-a", &target("https://a.example"), key())
            .unwrap();
        let id = dropped.id().to_owned();
        drop(dropped);
        assert!(
            grants
                .take(&id, "worker", "session-a", &target("https://a.example"))
                .is_none()
        );
    }

    #[test]
    fn grants_are_bounded() {
        let grants = Rc::new(DiscoveryGrants::default());
        let held: Vec<_> = (0..MAX_DISCOVERY_GRANTS)
            .map(|_| {
                grants
                    .issue(
                        "worker",
                        "session",
                        &target("https://a.example"),
                        SensitiveString::new("k".into()),
                    )
                    .unwrap()
            })
            .collect();
        assert!(
            grants
                .issue(
                    "worker",
                    "session",
                    &target("https://a.example"),
                    SensitiveString::new("k".into())
                )
                .is_err()
        );
        drop(held);
        assert!(grants.0.borrow().is_empty());
    }
}
