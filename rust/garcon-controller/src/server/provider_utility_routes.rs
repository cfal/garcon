use std::rc::Rc;

use garcon_contract::usage::USAGE_READ_TIMEOUT_MS;
use garcon_execution::{
    api_provider_discovery::ApiProviderDiscoveryService,
    cli_update_service::{AgentCliUpdateService, CLI_UPDATE_STATUS_TIMEOUT_MS},
    usage_service::UsageService,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        api_provider_discovery::create_api_provider_discovery_routes,
        cli_updates::create_cli_update_routes, usage::create_usage_routes,
    },
};
use garcon_js::Clock;
use garcon_stores::api_providers::{access::ApiProviderAccess, service::ApiProviderService};

use crate::execution::ExecutionHandles;

pub(super) fn create_provider_utility_routes(
    execution: &ExecutionHandles,
    providers: Rc<ApiProviderAccess>,
    clock: Rc<dyn Clock>,
    http_idle_seconds: f64,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    let usage_timeout_ms = if http_idle_seconds > 0.0 {
        ((http_idle_seconds * 1000.0 - 2000.0).max(1000.0) as u64).min(USAGE_READ_TIMEOUT_MS)
    } else {
        USAGE_READ_TIMEOUT_MS
    };
    compose_routes([
        &create_api_provider_discovery_routes(Rc::new(ApiProviderDiscoveryService {
            providers: ApiProviderService::new(providers),
            executors: execution.runtime.manager.clone(),
        })),
        &create_cli_update_routes(Rc::new(AgentCliUpdateService {
            executors: execution.runtime.directory.clone(),
            status_timeout_ms: CLI_UPDATE_STATUS_TIMEOUT_MS,
        })),
        &create_usage_routes(
            Rc::new(UsageService {
                executors: execution.runtime.directory.clone(),
                clock,
            }),
            usage_timeout_ms,
        ),
    ])
}
