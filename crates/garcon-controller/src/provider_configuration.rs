//! Joins the two provider files to the controller's executor configuration.

use std::{
    cell::{OnceCell, RefCell},
    error::Error,
    path::Path,
    rc::{Rc, Weak},
};

use garcon_base::{reference_retention::RetainReferences, subscription::Subscription};
use garcon_contract::{executors::LOCAL_EXECUTOR_ID, ws_events::ApiProvidersInvalidatedMessage};
use garcon_execution::model_catalog_cache::ModelCatalogResponseCache;
use garcon_http::{
    compose_routes::RouteMap,
    http_route_types::Route,
    routes::api_providers::{ProviderReferenceCheck, create_api_provider_routes},
    ws::{BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_runtime::ExecutionRuntimeApi,
    host::{AgentResolveCredentialRequest, AgentResolvedCredential},
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_stores::{
    api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
        service::ApiProviderService, store::ApiProviderStore,
    },
    executors::config_store::ExecutorConfigStore,
    settings::LocalSettingsStoreOptions,
};

pub(crate) use garcon_stores::api_providers::store::ApiProviderStore as ProviderProfiles;

pub(crate) struct ProviderConfiguration {
    access: Rc<ApiProviderAccess>,
    subscriptions: RefCell<Option<[Subscription; 2]>>,
}

impl ProviderConfiguration {
    pub(crate) fn access(&self) -> Rc<ApiProviderAccess> {
        self.access.clone()
    }

    pub(crate) fn bind_executor_retention(&self, retain: RetainReferences) -> ExecutorResult<()> {
        self.access.assignments.bind_executor_retention(retain)
    }

    pub(crate) async fn open(
        profiles: Rc<ApiProviderStore>,
        workspace: &Path,
        executors: &Rc<ExecutorConfigStore>,
    ) -> Result<Self, Box<dyn Error>> {
        let assignments = ApiProviderAssignmentStore::open(&workspace.to_string_lossy()).await?;
        assignments
            .prune(
                executors
                    .list()
                    .into_iter()
                    .map(|executor| executor.id)
                    .collect(),
            )
            .await?;
        let executors = executors.clone();
        let access = ApiProviderAccess::new(
            profiles,
            assignments,
            Rc::new(move |id| id == "local" || executors.get(id).is_some()),
        );
        Ok(Self {
            access,
            subscriptions: RefCell::default(),
        })
    }

    pub(crate) fn local_credentials(&self) -> Rc<LocalCredentials> {
        Rc::new(LocalCredentials {
            access: self.access.clone(),
            executor: OnceCell::new(),
        })
    }

    pub(crate) fn settings_options(&self) -> LocalSettingsStoreOptions {
        let profiles = self.access.store.clone();
        LocalSettingsStoreOptions {
            retain_provider_references: Some(Rc::new(move |next, current| {
                profiles.retain_references(next, current)
            })),
            ..Default::default()
        }
    }

    /// Provider changes clear the model catalog before browsers refetch it.
    pub(crate) fn routes(
        &self,
        sockets: &Rc<BrowserSockets>,
        catalog_cache: &Rc<ModelCatalogResponseCache>,
        is_referenced: ProviderReferenceCheck,
    ) -> RouteMap<Route> {
        let clear_catalog = Rc::new({
            let catalog_cache = Rc::downgrade(catalog_cache);
            move || {
                if let Some(catalog_cache) = catalog_cache.upgrade() {
                    catalog_cache.clear(None);
                }
            }
        });
        let notify = Rc::new({
            let sockets = Rc::downgrade(sockets);
            let clear_catalog = clear_catalog.clone();
            move || {
                clear_catalog();
                if let Some(sockets) = sockets.upgrade() {
                    let payload = serde_json::to_vec(&ApiProvidersInvalidatedMessage::new())?;
                    sockets.publish(CHAT_TOPIC, &payload.into());
                }
                Ok(())
            }
        });
        self.observe_changes(notify);
        create_api_provider_routes(
            ApiProviderService::new(self.access.clone()),
            is_referenced,
            clear_catalog,
        )
    }

    fn observe_changes(&self, notify: Rc<dyn Fn() -> ExecutorResult<()>>) {
        self.stop_observing();
        self.subscriptions.replace(Some([
            self.access.store.on_changed(notify.clone()),
            self.access.assignments.on_changed(notify),
        ]));
    }

    pub(crate) fn stop_observing(&self) {
        self.subscriptions.borrow_mut().take();
    }

    pub(crate) async fn drain(&self) {
        self.access.store.drain().await;
        self.access.assignments.drain().await;
    }

    pub(crate) fn persistence(&self) -> [garcon_base::persistence::Persistence; 2] {
        [
            self.access.store.persistence(),
            self.access.assignments.persistence(),
        ]
    }
}

pub struct LocalCredentials {
    access: Rc<ApiProviderAccess>,
    // The installed integrations hold this resolver through their hosts.
    executor: OnceCell<Weak<dyn ExecutionRuntimeApi>>,
}

impl LocalCredentials {
    pub(crate) fn bind(&self, executor: &Rc<dyn ExecutionRuntimeApi>) {
        assert!(self.executor.set(Rc::downgrade(executor)).is_ok());
    }

    pub async fn resolve_credential(
        &self,
        agent_id: &str,
        request: AgentResolveCredentialRequest,
    ) -> ExecutorResult<Option<AgentResolvedCredential>> {
        if request.signal.is_cancelled() {
            return Err(garcon_base::errors::abort_error());
        }
        let executor = self.executor.get().and_then(Weak::upgrade).ok_or_else(|| {
            AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Local executor is unavailable",
            )
        })?;
        let integration = executor
            .get_agent_integration(
                agent_id,
                Some(ExecutorCallOptions {
                    signal: Some(request.signal.clone()),
                    ..Default::default()
                }),
            )
            .await?;
        if request.signal.is_cancelled() {
            return Err(garcon_base::errors::abort_error());
        }
        Ok(Some(self.access.resolve_integration_credential(
            LOCAL_EXECUTOR_ID,
            &request.reference,
            &integration.descriptor.supported_endpoint_protocols,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stopping_observation_releases_both_listeners_while_stores_survive() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().to_str().unwrap();
                ApiProviderAssignmentStore::initialize_fresh_workspace(directory.path())
                    .await
                    .unwrap();
                let profiles = ProviderProfiles::open(path, Rc::new(garcon_js::SystemClock))
                    .await
                    .unwrap();
                let executors = ExecutorConfigStore::open(path).await.unwrap();
                let configuration =
                    ProviderConfiguration::open(profiles, directory.path(), &executors)
                        .await
                        .unwrap();
                let access = configuration.access();
                for stop_explicitly in [true, false] {
                    let retained = Rc::new(());
                    let weak = Rc::downgrade(&retained);
                    configuration.observe_changes(Rc::new(move || {
                        let _retained = &retained;
                        Ok(())
                    }));
                    assert!(weak.upgrade().is_some());
                    if stop_explicitly {
                        configuration.stop_observing();
                    } else {
                        drop(configuration);
                        assert!(weak.upgrade().is_none());
                        break;
                    }
                    assert!(weak.upgrade().is_none());
                }
                access.assignments.snapshot().unwrap();
            })
            .await;
    }
}
