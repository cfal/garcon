use std::{error::Error, rc::Rc};

use garcon_base::{
    log::Logger, subscription::Subscription,
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_execution::{
    generation_config_source::AgentGenerationSource, model_catalog_cache::ModelCatalogResponseCache,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        agents::{AgentCatalogRoutes, create_agent_routes},
        models::create_models_routes,
    },
};
use garcon_js::Clock;
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::api_providers::{access::ApiProviderAccess, service::ApiProviderService};

use crate::execution::ExecutionHandles;

/// Builds the model catalog response cache. Executor changes clear it here;
/// provider changes clear it in `ProviderConfiguration::routes`.
pub(super) fn create_model_catalog_cache(
    manager: &Rc<ExecutorManager>,
    clock: Rc<dyn Clock>,
    logger: Rc<dyn Logger>,
) -> (Rc<ModelCatalogResponseCache>, [Subscription; 2]) {
    let response_cache = Rc::new(ModelCatalogResponseCache::new(
        clock,
        Rc::new(install_unhandled_rejection_policy(logger)),
    ));
    let availability = manager.on_availability_changed(Rc::new({
        let cache = Rc::downgrade(&response_cache);
        move |executor, _| {
            if let Some(cache) = cache.upgrade() {
                cache.clear(Some(executor));
            }
        }
    }));
    let executor_changes = manager.on_changed(Rc::new({
        let cache = Rc::downgrade(&response_cache);
        let manager = Rc::downgrade(manager);
        move || {
            if let (Some(cache), Some(manager)) = (cache.upgrade(), manager.upgrade()) {
                for executor in manager.list().into_iter().filter(|entry| !entry.enabled) {
                    cache.clear(Some(&executor.id));
                }
            }
        }
    }));
    (response_cache, [availability, executor_changes])
}

pub(super) fn create_provider_catalog_routes(
    execution: &ExecutionHandles,
    provider_access: Rc<ApiProviderAccess>,
    response_cache: Rc<ModelCatalogResponseCache>,
    clock: Rc<dyn Clock>,
) -> Result<RouteMap<Route>, Box<dyn Error>> {
    let catalog = Rc::new(AgentCatalogRoutes {
        agents: Rc::new(AgentGenerationSource {
            directory: execution.runtime.directory.clone(),
            catalog: execution.runtime.catalog.clone(),
        }),
        executors: execution.runtime.manager.clone(),
        providers: ApiProviderService::new(provider_access),
        response_cache,
    });
    Ok(compose_routes([
        &create_agent_routes(catalog.clone()),
        &create_models_routes(catalog, clock),
    ])?)
}
