use std::rc::Rc;
use std::time::Duration;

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
    http_idle: Duration,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    let usage_timeout_ms = if http_idle.is_zero() {
        USAGE_READ_TIMEOUT_MS
    } else {
        let budget = http_idle.saturating_sub(Duration::from_secs(2));
        u64::try_from(budget.max(Duration::from_secs(1)).as_millis())
            .map_or(USAGE_READ_TIMEOUT_MS, |budget| {
                budget.min(USAGE_READ_TIMEOUT_MS)
            })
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
