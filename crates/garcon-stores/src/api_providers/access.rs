use garcon_contract::js_safe_u64::JsSafeU64;
use std::rc::Rc;

use garcon_base::sensitive::SensitiveString;
use garcon_contract::{
    agent_execution::AgentCredentialReference,
    api_providers::{ApiProtocol, ApiProviderAssignments, is_api_provider_id},
    error_codes::ErrorCode,
    executors::is_executor_id,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ApiProviderDiscoveryTarget,
    host::AgentResolvedCredential,
};
use serde_json::Value;
use url::Url;

use super::Result;
use super::assignments::{ApiProviderAssignmentStore, AssertAssignmentCurrent};
use super::store::{
    ApiProviderStore, StoredApiProvider, StoredApiProviderEndpoint, configuration_changed,
};
use crate::error::StoreError;

pub struct ApiProviderAccess {
    pub store: Rc<ApiProviderStore>,
    pub assignments: Rc<ApiProviderAssignmentStore>,
    executor_exists: Rc<dyn Fn(&str) -> bool>,
}

impl ApiProviderAccess {
    pub fn new(
        store: Rc<ApiProviderStore>,
        assignments: Rc<ApiProviderAssignmentStore>,
        executor_exists: Rc<dyn Fn(&str) -> bool>,
    ) -> Rc<Self> {
        Rc::new(Self {
            store,
            assignments,
            executor_exists,
        })
    }

    pub fn assert_executor(&self, id: &str) -> Result<()> {
        if !is_executor_id(&Value::String(id.into())) || !(self.executor_exists)(id) {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_NOT_FOUND,
                "Executor not found",
                404,
                false,
            )
            .into());
        }
        Ok(())
    }

    pub fn list(&self, executor: &str) -> Result<Vec<StoredApiProvider>> {
        self.assert_executor(executor)?;
        let mut available = Vec::new();
        for profile in self.store.list()? {
            if self.assignments.allows(executor, &profile.id)? {
                available.push(profile);
            }
        }
        Ok(available)
    }

    pub fn require(
        &self,
        executor: &str,
        provider: &str,
        endpoint: Option<&str>,
        revision: Option<i64>,
    ) -> Result<(StoredApiProvider, StoredApiProviderEndpoint)> {
        self.assert_executor(executor)?;
        let unavailable = || {
            DomainError::new(
                ErrorCode::API_PROVIDER_UNAVAILABLE,
                "This provider is unavailable on the selected executor.",
                409,
                false,
            )
        };
        let profile = self
            .store
            .get_api_provider(provider)?
            .ok_or_else(unavailable)?;
        if !self.assignments.allows(executor, provider)? {
            return Err(unavailable().into());
        }
        if revision.is_some_and(|revision| revision != profile.revision) {
            return Err(DomainError::new(
                ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
                "Provider configuration changed. Refresh and try again.",
                409,
                false,
            )
            .into());
        }
        let selected = match endpoint.filter(|id| !id.is_empty()) {
            Some(id) => profile.endpoints.iter().find(|endpoint| endpoint.id == id),
            None => profile.endpoints.first(),
        }
        .cloned()
        .ok_or_else(|| {
            DomainError::new(
                ErrorCode::API_PROVIDER_UNAVAILABLE,
                "The endpoint does not belong to this provider.",
                409,
                false,
            )
        })?;
        Ok((profile, selected))
    }

    pub async fn resolve_integration_credential(
        self: &Rc<Self>,
        executor: &str,
        reference: &AgentCredentialReference,
        supported_protocols: &[ApiProtocol],
    ) -> Result<CredentialRelease<AgentResolvedCredential>> {
        let captured = self.capture_credentials(executor, reference)?;
        if !supported_protocols.contains(&captured.endpoint.protocol) {
            return Err(AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                "This integration does not support the provider endpoint protocol.",
                AgentIntegrationErrorCode::INVALID_ENDPOINT,
            )
            .into());
        }
        let secrets = self
            .store
            .read_endpoint_secrets(&captured.profile.id, &captured.endpoint)
            .await
            .map_err(credential_error)?;
        let current = self.release_guard(executor, reference, captured)?;
        Ok(CredentialRelease {
            value: AgentResolvedCredential {
                api_key: secrets
                    .api_key
                    .map(|key| key.expose().to_owned())
                    .unwrap_or_default(),
                headers: secrets
                    .headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.expose().to_owned()))
                    .collect(),
            },
            current,
        })
    }

    pub async fn resolve_saved_discovery_credential(
        self: &Rc<Self>,
        executor: &str,
        reference: &AgentCredentialReference,
        target: &ApiProviderDiscoveryTarget,
    ) -> Result<CredentialRelease<SensitiveString>> {
        let captured = self.capture_credentials(executor, reference)?;
        let mismatch = |message: &str| -> StoreError {
            AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                message,
                AgentIntegrationErrorCode::INVALID_ENDPOINT,
            )
            .into()
        };
        if captured.endpoint.protocol != target.protocol || !target.model_discovery.sends_api_key()
        {
            return Err(mismatch(
                "Saved credential does not match this discovery request.",
            ));
        }
        if captured.profile.proxy != target.proxy {
            return Err(mismatch(
                "Save the proxy change before testing with the saved key.",
            ));
        }
        if !same_origin(&captured.endpoint.base_url, &target.base_url) {
            return Err(mismatch("Enter the API key for this base URL."));
        }
        let api_key = self
            .store
            .read_endpoint_api_key(&captured.profile.id, &captured.endpoint)
            .await
            .map_err(credential_error)?
            .ok_or_else(|| mismatch("This provider has no saved API key."))?;
        let current = self.release_guard(executor, reference, captured)?;
        Ok(CredentialRelease {
            value: api_key,
            current,
        })
    }

    fn capture_credentials(
        &self,
        executor: &str,
        reference: &AgentCredentialReference,
    ) -> Result<CapturedCredentials> {
        if !is_valid_id(&reference.api_provider_id)
            || !is_valid_id(&reference.endpoint_id)
            || reference.revision < 1
            || JsSafeU64::new(reference.revision.unsigned_abs()).is_none()
        {
            return Err(AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                "Invalid provider credential reference",
                AgentIntegrationErrorCode::INVALID_ENDPOINT,
            )
            .into());
        }
        let (profile, endpoint) = self
            .require(
                executor,
                &reference.api_provider_id,
                Some(&reference.endpoint_id),
                Some(reference.revision),
            )
            .map_err(credential_error)?;
        Ok(CapturedCredentials {
            profile,
            endpoint,
            grant: self
                .assignments
                .grant_revision(executor, &reference.api_provider_id),
        })
    }

    fn release_guard(
        self: &Rc<Self>,
        executor: &str,
        reference: &AgentCredentialReference,
        captured: CapturedCredentials,
    ) -> Result<Rc<dyn Fn() -> bool>> {
        let current: Rc<dyn Fn() -> bool> = Rc::new({
            let access = Rc::downgrade(self);
            let (executor, reference) = (executor.to_owned(), reference.clone());
            move || {
                access.upgrade().is_some_and(|access| {
                    access
                        .capture_credentials(&executor, &reference)
                        .is_ok_and(|now| {
                            now.grant == captured.grant
                                && now.endpoint.credential_references()
                                    == captured.endpoint.credential_references()
                                && now.endpoint.protocol == captured.endpoint.protocol
                                && now.endpoint.base_url == captured.endpoint.base_url
                                && now.profile.proxy == captured.profile.proxy
                        })
                })
            }
        });
        if !current() {
            return Err(AgentCallError::with_code(
                AgentDeliveryOutcome::Rejected,
                "Provider configuration changed. Refresh and try again.",
                AgentIntegrationErrorCode::API_PROVIDER_CONFIGURATION_CHANGED,
            )
            .into());
        }
        Ok(current)
    }

    pub async fn assign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<()> {
        let access = self.clone();
        self.store
            .with_lock(move |store| async move {
                access.assert_executor(&executor)?;
                if !is_valid_id(&provider) || store.get_api_provider(&provider)?.is_none() {
                    return Err(provider_not_found().into());
                }
                access
                    .assignments
                    .assign(executor, provider, assert_current)
                    .await
            })
            .await
    }

    pub(super) fn configured_assignments(&self) -> Result<ApiProviderAssignments> {
        let mut snapshot = self.assignments.snapshot()?;
        snapshot
            .assignments
            .retain(|executor, _| (self.executor_exists)(executor));
        Ok(snapshot)
    }

    pub fn provider_executors(&self, provider: &str) -> Result<Vec<String>> {
        let mut executors: Vec<_> = self
            .configured_assignments()?
            .assignments
            .into_iter()
            .filter(|(_, providers)| providers.iter().any(|id| id == provider))
            .map(|(executor, _)| executor)
            .collect();
        executors.sort();
        Ok(executors)
    }

    pub(super) async fn revoke_unselected(
        &self,
        provider: String,
        selected: &[String],
        expected: &[String],
    ) -> Result<()> {
        for executor in selected {
            self.assert_executor(executor)?;
        }
        let current = self.provider_executors(&provider)?;
        if current != expected {
            return Err(configuration_changed().into());
        }
        if current.iter().all(|executor| selected.contains(executor)) {
            return Ok(());
        }
        let retained = still_selected(&current, selected);
        self.assignments
            .set_provider_executors(provider, retained)
            .await
            .map_err(|error| {
                if let Err(unavailable) = self.assignments.snapshot() {
                    return unavailable;
                }
                if error.domain_error().is_some() {
                    return error;
                }
                DomainError::new(
                    ErrorCode::API_PROVIDER_CREDENTIAL_NOT_SAVED,
                    "Executor access could not be removed, so the provider was not saved.",
                    503,
                    false,
                )
                .into()
            })
    }

    pub async fn set_assignments(
        self: &Rc<Self>,
        provider: String,
        executors: Vec<String>,
        revision: i64,
        expected: Vec<String>,
    ) -> Result<()> {
        let access = self.clone();
        self.store
            .with_lock(move |store| async move {
                for executor in &executors {
                    access.assert_executor(executor)?;
                }
                let profile = store
                    .get_api_provider(&provider)?
                    .ok_or_else(provider_not_found)?;
                if profile.revision != revision || access.provider_executors(&provider)? != expected
                {
                    return Err(configuration_changed().into());
                }
                access
                    .assignments
                    .set_provider_executors(provider, executors)
                    .await
            })
            .await
    }

    pub async fn unassign(
        self: &Rc<Self>,
        executor: String,
        provider: String,
        assert_current: Option<AssertAssignmentCurrent>,
    ) -> Result<()> {
        let access = self.clone();
        self.store
            .with_lock(move |_| async move {
                access.assert_executor(&executor)?;
                access
                    .assignments
                    .unassign(executor, provider, assert_current)
                    .await
            })
            .await
    }
}

pub(super) fn still_selected(executors: &[String], selected: &[String]) -> Vec<String> {
    executors
        .iter()
        .filter(|executor| selected.contains(executor))
        .cloned()
        .collect()
}

pub struct CredentialRelease<T> {
    pub value: T,
    pub current: Rc<dyn Fn() -> bool>,
}

struct CapturedCredentials {
    profile: StoredApiProvider,
    endpoint: StoredApiProviderEndpoint,
    grant: Option<i64>,
}

fn same_origin(left: &str, right: &str) -> bool {
    match (Url::parse(left), Url::parse(right)) {
        (Ok(left), Ok(right)) => left.origin() == right.origin(),
        _ => false,
    }
}

pub(super) fn provider_not_found() -> DomainError {
    DomainError::new(
        ErrorCode::API_PROVIDER_UNAVAILABLE,
        "Provider not found",
        404,
        false,
    )
}

fn is_valid_id(id: &str) -> bool {
    is_api_provider_id(&Value::String(id.into()))
}

fn credential_error(error: StoreError) -> StoreError {
    let Some(domain) = error.domain_error() else {
        return error;
    };
    let code = match domain.code {
        ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED => {
            AgentIntegrationErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
        }
        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE => {
            AgentIntegrationErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
        }
        ErrorCode::VALIDATION_FAILED => AgentIntegrationErrorCode::INVALID_ENDPOINT,
        _ => AgentIntegrationErrorCode::API_PROVIDER_UNAVAILABLE,
    };
    AgentCallError::with_code(AgentDeliveryOutcome::Rejected, domain.message.clone(), code).into()
}
