use super::executor_target::requested_executor;
use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult},
    json_route::{json_response, read_json_request},
    route_error::RouteError,
};
use garcon_base::domain_error::DomainError;
use garcon_contract::{error_codes::ErrorCode, provider_proxy::ProviderProxyPolicy};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::executors::config_store::ExecutorConfigStore;
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, rc::Rc};
use url::Url;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    by_agent: BTreeMap<String, ProviderProxyPolicy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Edit {
    agent_id: String,
    expected: ProviderProxyPolicy,
    proxy: ProviderProxyPolicy,
}

fn target(context: &HttpRouteContext, url: &Url) -> Result<String, DomainError> {
    if context.is_cli() {
        return Err(DomainError::new(
            ErrorCode::AUTH_CHANGE_FORBIDDEN,
            "Agent proxies are only available in browser settings.",
            403,
            false,
        ));
    }
    requested_executor(url)?.ok_or_else(|| DomainError::new_validation("executorId is required"))
}

fn respond(result: ExecutorResult<BTreeMap<String, ProviderProxyPolicy>>) -> RouteResult {
    match result {
        Ok(by_agent) => Ok(json_response(StatusCode::OK, &Snapshot { by_agent })?),
        Err(error) => RouteError::reported(error).into_response(),
    }
}

pub fn create_agent_proxy_routes(
    store: Rc<ExecutorConfigStore>,
    notify: Rc<dyn Fn() -> ExecutorResult<()>>,
) -> RouteMap<Route> {
    let get = Route::new(RouteMetadata::default(), {
        let store = store.clone();
        move |_, url, context| {
            let store = store.clone();
            async move {
                match target(&context, &url) {
                    Ok(id) => respond(store.agent_proxies(&id).map_err(Into::into)),
                    Err(error) => respond(Err(error.into())),
                }
            }
        }
    });
    let put = Route::new(RouteMetadata::default(), move |request, url, context| {
        let store = store.clone();
        let notify = notify.clone();
        async move {
            let id = match target(&context, &url) {
                Ok(id) => id,
                Err(error) => return respond(Err(error.into())),
            };
            let edit: Edit =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            respond(
                store
                    .set_agent_proxy(id, edit.agent_id, edit.expected, edit.proxy, notify)
                    .await
                    .map_err(Into::into),
            )
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/agent-proxies".into(),
        [(Method::GET, get), (Method::PUT, put)].into(),
    )])
}

#[cfg(test)]
mod tests;
