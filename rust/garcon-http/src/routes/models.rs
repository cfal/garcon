//! Ports `server/controller/routes/models.ts` and its response projection.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError, errors::ErrorInput, executor_disconnect::as_agent_integration_error,
    http_body::fetch_header_value, http_error::json_error_from_unknown,
};
use garcon_contract::{
    agent_auth::LOGIN_INSTANCE_QUERY,
    agents::{AgentCatalog, AgentCatalogEntry},
    api_providers::ApiProviderCatalogEntry,
    error_codes::ErrorCode,
    executors::LOCAL_EXECUTOR_ID,
    model_catalog::{CATALOG_INSTANCE_HEADER, LOGIN_AGENT_QUERY, ModelCatalogResponse},
};
use garcon_execution::{
    catalog_service::{AgentModelQuery, is_catalog_executor_failure},
    model_catalog_cache::{
        CatalogSnapshotError, ModelCatalog, ModelCatalogSnapshot, build_catalog_response,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode, model_discovery_error::ModelDiscoveryUnavailableError,
};
use garcon_js::{Clock, trim};
use http::{
    HeaderMap, HeaderValue, Method, Response, StatusCode,
    header::{CACHE_CONTROL, ETAG, IF_NONE_MATCH},
};
use serde::Serialize;
use url::Url;

use super::{
    agents::{AgentCatalogRoutes, on_login_instance},
    executor_target::{query_value, requested_executor},
};
use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::json_response,
};

#[async_trait(?Send)]
impl ModelCatalog for AgentCatalogRoutes {
    async fn get_agent_catalog_entries(
        &self,
        executor_id: &str,
        confirming_agents: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.agents
            .catalog
            .get_agent_catalog_entries(Some(executor_id), confirming_agents.unwrap_or_default())
            .await
    }

    fn get_catalog(
        &self,
        executor_id: &str,
    ) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        self.providers.get_catalog(executor_id)
    }
}

pub fn create_models_routes(
    services: Rc<AgentCatalogRoutes>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, url, _| {
        let services = services.clone();
        let clock = clock.clone();
        async move {
            match get_models(&services, clock.as_ref(), request.headers(), &url).await {
                Ok(response) => Ok(response),
                Err(error) => {
                    let error = error
                        .downcast_ref::<CatalogSnapshotError>()
                        .map_or(error.as_ref(), CatalogSnapshotError::as_error);
                    Ok(
                        json_error_from_unknown(ErrorInput::Error(error), None, None, None)?
                            .map(Some),
                    )
                }
            }
        }
    });
    RouteMap::from([("/api/v1/models".into(), [(Method::GET, route)].into())])
}

async fn get_models(
    services: &Rc<AgentCatalogRoutes>,
    clock: &dyn Clock,
    headers: &HeaderMap,
    url: &Url,
) -> RouteResult {
    let executor = requested_executor(url)?.unwrap_or_else(|| LOCAL_EXECUTOR_ID.into());
    let instance_id = services.executors.instance_id(&executor)?;
    let login = query_value(url, LOGIN_INSTANCE_QUERY);
    let mut response = on_login_instance(
        || services.executors.instance_id(&executor),
        login.as_deref(),
        async {
            if let Some(agent) = query_value(url, "agent").filter(|agent| !agent.is_empty()) {
                return agent_models(services, &agent, &executor).await;
            }
            if login.is_none() {
                let snapshot = services
                    .response_cache
                    .get_snapshot(services.clone(), Some(&executor), Some(&instance_id))
                    .await?;
                return catalog_response(headers, &snapshot);
            }
            let confirming: Vec<_> = url
                .query_pairs()
                .filter_map(|(key, value)| (key == LOGIN_AGENT_QUERY).then_some(value.into_owned()))
                .collect();
            services.response_cache.clear(Some(&executor));
            let snapshot =
                build_catalog_response(services.as_ref(), &executor, Some(&confirming), clock)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> {
                        if !confirming.is_empty()
                            && !is_catalog_executor_failure(error.as_ref())
                            && as_agent_integration_error(error.as_ref()).is_some_and(|error| {
                                error.code == AgentIntegrationErrorCode::UNAVAILABLE
                            })
                        {
                            return DomainError::new(
                                ErrorCode::MODEL_DISCOVERY_UNAVAILABLE,
                                "Model discovery is temporarily unavailable.",
                                503,
                                true,
                            )
                            .with_cause(error)
                            .into();
                        }
                        error
                    })?;
            catalog_response(headers, &snapshot)
        },
    )
    .await?;
    if instance_id != services.executors.instance_id(&executor)? {
        return Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor changed during model discovery.",
            503,
            true,
        )
        .into());
    }
    response.headers_mut().insert(
        CATALOG_INSTANCE_HEADER
            .to_ascii_lowercase()
            .parse::<http::HeaderName>()?,
        HeaderValue::from_str(&instance_id)?,
    );
    Ok(response)
}

async fn agent_models(services: &AgentCatalogRoutes, agent: &str, executor: &str) -> RouteResult {
    let catalog = &services.agents.catalog;
    let query = || AgentModelQuery {
        executor_id: Some(executor),
        ..Default::default()
    };
    let Some(mut entry) = catalog.get_agent_catalog_entry(agent, query()).await? else {
        let available = services
            .get_agent_catalog_entries(executor, None)
            .await?
            .into_iter()
            .map(|agent| agent.id)
            .collect::<Vec<_>>()
            .join(", ");
        let available = if available.is_empty() {
            "none"
        } else {
            &available
        };
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({
                "error": format!("Unknown agent: {agent}. Available agents: {available}"),
            }),
        )?);
    };
    assert_agent_available(services, agent, executor)?;
    let api_providers = services.get_catalog(executor)?;
    if entry.requires_strict_model_discovery
        || catalog.requires_strict_model_discovery(agent, Some(executor))
    {
        let strict = catalog
            .get_agent_catalog_entry(
                agent,
                AgentModelQuery {
                    strict: true,
                    ..query()
                },
            )
            .await;
        assert_agent_available(services, agent, executor)?;
        match strict {
            Ok(Some(discovered)) => entry = discovered,
            Ok(None) => {}
            Err(error) if is_catalog_executor_failure(error.as_ref()) => return Err(error),
            Err(error) => return discovery_unavailable(error.as_ref(), entry, api_providers),
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &ModelCatalogResponse {
            catalog: AgentCatalog {
                agents: vec![entry],
                api_providers,
            },
        },
    )?)
}

fn assert_agent_available(
    services: &AgentCatalogRoutes,
    agent: &str,
    executor: &str,
) -> ExecutionOperationResult<()> {
    if !services
        .agents
        .directory
        .list(Some(executor))?
        .iter()
        .any(|integration| integration.descriptor.id == agent)
    {
        return Err(DomainError::new(
            ErrorCode::UNSUPPORTED_AGENT,
            format!("Unsupported agent: {agent}"),
            422,
            false,
        )
        .into());
    }
    Ok(())
}

fn discovery_unavailable(
    error: &(dyn std::error::Error + 'static),
    mut entry: AgentCatalogEntry,
    api_providers: Vec<ApiProviderCatalogEntry>,
) -> RouteResult {
    let catalog = error
        .downcast_ref::<ModelDiscoveryUnavailableError>()
        .and_then(|error| {
            let first = error.stale_models.first()?;
            if entry.default_model.is_empty() {
                entry.default_model = first.value.clone();
            }
            entry.models.clone_from(&error.stale_models);
            Some(AgentCatalog {
                agents: vec![entry],
                api_providers,
            })
        });
    #[derive(Serialize)]
    struct Unavailable<'a> {
        error: &'a str,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        catalog: Option<AgentCatalog>,
    }
    Ok(json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &Unavailable {
            error: "Model discovery unavailable",
            reason: error.to_string(),
            catalog,
        },
    )?)
}

fn catalog_response(headers: &HeaderMap, snapshot: &ModelCatalogSnapshot) -> RouteResult {
    let matched = fetch_header_value(headers, &IF_NONE_MATCH).is_some_and(|header| {
        header
            .split(',')
            .map(trim)
            .any(|part| part == "*" || part == snapshot.etag)
    });
    let mut response: RouteResponse = if matched {
        Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .body(None)?
    } else {
        json_response(StatusCode::OK, &snapshot.body)?
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    response
        .headers_mut()
        .insert(ETAG, HeaderValue::from_str(&snapshot.etag)?);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> AgentCatalogEntry {
        let entries: Vec<AgentCatalogEntry> = garcon_js::json::from_str(include_str!(
            "../../../garcon-execution/tests/fixtures/generation-discovery-catalog.json"
        ))
        .unwrap();
        entries.into_iter().next().unwrap()
    }

    #[test]
    fn stale_models_are_included_only_for_a_local_discovery_error() {
        let mut entry = entry();
        let mut stale = entry.models.clone();
        stale[0].value = "stale".into();
        entry.default_model.clear();
        let error = ModelDiscoveryUnavailableError::new("Synthetic failure", stale);
        let stale = discovery_unavailable(&error, entry.clone(), Vec::new()).unwrap();
        assert_eq!(stale.status(), 503);
        let body =
            garcon_js::json::from_slice::<serde_json::Value>(&stale.into_body().unwrap()).unwrap();
        assert_eq!(body["reason"], "Synthetic failure");
        assert_eq!(body["catalog"]["agents"][0]["defaultModel"], "stale");
        assert_eq!(body["catalog"]["agents"][0]["models"][0]["value"], "stale");

        let ordinary = garcon_interface::errors::AgentIntegrationError::new(
            AgentIntegrationErrorCode::PROVIDER_FAILURE,
            "Synthetic failure",
            false,
            None,
        );
        let no_stale = discovery_unavailable(&ordinary, entry, Vec::new()).unwrap();
        let body = garcon_js::json::from_slice::<serde_json::Value>(&no_stale.into_body().unwrap())
            .unwrap();
        assert!(!body.as_object().unwrap().contains_key("catalog"));
    }

    #[test]
    fn cached_models_accept_a_listed_weak_etag_without_a_body() {
        let snapshot = ModelCatalogSnapshot {
            etag: r#"W/"test""#.into(),
            body: ModelCatalogResponse {
                catalog: AgentCatalog {
                    agents: vec![entry()],
                    api_providers: Vec::new(),
                },
            },
            created_at: 0,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_NONE_MATCH,
            HeaderValue::from_static(r#""other", W/"test""#),
        );
        let response = catalog_response(&headers, &snapshot).unwrap();
        assert_eq!(response.status(), 304);
        assert_eq!(response.headers()[CACHE_CONTROL], "private, no-cache");
        assert_eq!(response.headers()[ETAG], snapshot.etag);
        assert!(response.into_body().is_none());
    }
}
