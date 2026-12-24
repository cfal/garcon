use std::{error::Error, future::Future, rc::Rc};

use garcon_contract::{
    agent_auth::{AgentAuthLoginHttpStatus, AgentAuthLoginStatus, LOGIN_INSTANCE_QUERY},
    agents::AgentCatalog,
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, is_executor_id_text},
    strict_json,
};
use garcon_execution::{
    generation_config_source::AgentGenerationSource, model_catalog_cache::ModelCatalogResponseCache,
};
use garcon_interface::{
    domain_error::DomainError, errors::executor_disconnect::as_agent_integration_error,
};
use garcon_interface::{errors::AgentIntegrationErrorCode, services::AgentAuthLoginCapabilities};
use garcon_js::trim;
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::api_providers::service::ApiProviderService;
use http::{Method, StatusCode};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::executor_target::{query_value, requested_executor};
use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body},
    route_error::RouteError,
};

pub struct AgentCatalogRoutes {
    pub agents: Rc<AgentGenerationSource>,
    pub executors: Rc<ExecutorManager>,
    pub providers: Rc<ApiProviderService>,
    pub response_cache: Rc<ModelCatalogResponseCache>,
}

#[derive(Clone, Copy)]
enum Read {
    Catalog,
    Auth,
    Readiness,
    Login,
}

#[derive(Clone, Copy)]
enum Login {
    Launch,
    Complete,
}

pub fn create_agent_routes(services: Rc<AgentCatalogRoutes>) -> RouteMap<Route> {
    let mut routes = RouteMap::<Route>::new();
    for (path, read) in [
        ("/api/v1/agents", Read::Catalog),
        ("/api/v1/agents/auth", Read::Auth),
        ("/api/v1/agents/readiness", Read::Readiness),
        ("/api/v1/agents/auth/login", Read::Login),
    ] {
        let services = services.clone();
        let route = Route::new(Default::default(), move |_, url, _| {
            let services = services.clone();
            async move {
                read_route(&services, read, &url)
                    .await
                    .or_else(|error| RouteError::reported(error).into_response())
            }
        });
        routes
            .entry(path.into())
            .or_default()
            .insert(Method::GET, route);
    }
    for (path, action) in [
        ("/api/v1/agents/auth/login", Login::Launch),
        ("/api/v1/agents/auth/login/complete", Login::Complete),
    ] {
        let services = services.clone();
        let route = Route::new(Default::default(), move |request, _, _| {
            let services = services.clone();
            async move {
                let body = read_json_body(request).await?;
                write_login_response(&body, action, |agent, executor| {
                    validate_agent(&services, agent, executor, action)
                })
                .await
            }
        });
        routes
            .entry(path.into())
            .or_default()
            .insert(Method::POST, route.workspace_mutation());
    }
    routes
}

async fn read_route(services: &AgentCatalogRoutes, read: Read, url: &url::Url) -> RouteResult {
    let agent = query_value(url, "agent").filter(|agent| !agent.is_empty());
    if matches!(read, Read::Login) && agent.is_none() {
        return bad_request("agent is required");
    }
    let executor = requested_executor(url)?.unwrap_or_else(|| LOCAL_EXECUTOR_ID.into());
    match read {
        Read::Catalog => Ok(json_response(
            StatusCode::OK,
            &AgentCatalog {
                agents: services
                    .agents
                    .catalog
                    .get_agent_catalog_entries(Some(&executor), &[])
                    .await?,
                api_providers: services.providers.get_catalog(&executor)?,
            },
        )?),
        Read::Auth => {
            let statuses = if let Some(agent) = agent {
                let expected = query_value(url, LOGIN_INSTANCE_QUERY);
                let status = on_login_instance(
                    || services.executors.ready_instance_id(&executor),
                    expected.as_deref(),
                    services.agents.auth_status(&agent, Some(&executor)),
                )
                .await?;
                let Some(status) = status else {
                    return bad_request(&format!("Unknown agent: {agent}"));
                };
                IndexMap::from([(agent.into_owned(), status)])
            } else {
                services.agents.auth_status_map(Some(&executor)).await?
            };
            Ok(json_response(StatusCode::OK, &statuses)?)
        }
        Read::Readiness => {
            let auth = services.agents.auth_status_map(Some(&executor)).await?;
            let readiness = services
                .agents
                .readiness_map(&auth, Some(&executor))
                .await?;
            Ok(json_response(StatusCode::OK, &readiness)?)
        }
        Read::Login => match agent {
            Some(agent) => {
                login_status(
                    services,
                    &agent,
                    &executor,
                    query_value(url, "session").as_deref(),
                )
                .await
            }
            None => bad_request("agent is required"),
        },
    }
}

async fn login_status(
    services: &AgentCatalogRoutes,
    agent: &str,
    executor: &str,
    expected_session: Option<&str>,
) -> RouteResult {
    let capabilities = match validate_agent(services, agent, executor, Login::Launch)? {
        Ok(capabilities) => capabilities,
        Err(message) => return bad_request(&message),
    };
    read_login_status(
        capabilities,
        || services.executors.ready_instance_id(executor),
        expected_session,
        &services.response_cache,
        executor,
    )
    .await
}

async fn read_login_status(
    capabilities: AgentAuthLoginCapabilities,
    current_instance: impl Fn() -> Result<String, DomainError>,
    expected_session: Option<&str>,
    cache: &ModelCatalogResponseCache,
    executor: &str,
) -> RouteResult {
    let instance = current_instance()?;
    let status = on_login_instance(current_instance, Some(&instance), async {
        match capabilities.login_status {
            Some(login) => login.login_status(expected_session).await,
            None => Ok(AgentAuthLoginStatus::Idle { running: false }),
        }
    })
    .await?;
    match status {
        AgentAuthLoginStatus::Succeeded {
            running,
            session_id,
        } => {
            if expected_session == Some(session_id.as_str()) {
                cache.clear(Some(executor));
            }
            Ok(json_response(
                StatusCode::OK,
                &AgentAuthLoginHttpStatus::Succeeded {
                    running,
                    session_id,
                    instance_id: instance,
                },
            )?)
        }
        status => Ok(json_response(StatusCode::OK, &status)?),
    }
}

type LoginCapabilities = Result<Result<AgentAuthLoginCapabilities, String>, DomainError>;

fn validate_agent(
    services: &AgentCatalogRoutes,
    agent: &str,
    executor: &str,
    action: Login,
) -> LoginCapabilities {
    services.agents.directory.require_ready(Some(executor))?;
    let Some(integration) = services.agents.directory.get(agent, Some(executor)) else {
        return Ok(Err(format!("Unknown agent: {agent}")));
    };
    let login = integration
        .auth
        .as_ref()
        .map(|auth| auth.login_capabilities())
        .unwrap_or_default();
    match action {
        Login::Launch if login.launch_login.is_none() => Ok(Err(format!(
            "Auth login is not supported for agent: {agent}"
        ))),
        Login::Complete if login.complete_login.is_none() => Ok(Err(format!(
            "Auth login completion is not supported for agent: {agent}"
        ))),
        _ => Ok(Ok(login)),
    }
}

async fn write_login_response(
    body: &Value,
    action: Login,
    validate: impl FnOnce(&str, &str) -> LoginCapabilities,
) -> RouteResult {
    write_login(body, action, validate)
        .await
        .or_else(|error| route_failure(error, action).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LoginInput {
    executor_id: Option<String>,
    #[serde(deserialize_with = "login_text")]
    agent_id: String,
    #[serde(deserialize_with = "login_text")]
    code: String,
    #[serde(deserialize_with = "login_text")]
    session_id: String,
}

fn login_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(String::deserialize(deserializer).unwrap_or_default())
}

async fn write_login(
    body: &Value,
    action: Login,
    validate: impl FnOnce(&str, &str) -> LoginCapabilities,
) -> RouteResult {
    if !body.is_object() {
        return bad_request("agentId is required");
    }
    let invalid_executor = || DomainError::new_validation("Invalid executor ID");
    let input = strict_json::decode::<LoginInput>(body).map_err(|_| invalid_executor())?;
    let executor = input.executor_id.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
    if !is_executor_id_text(executor) {
        return Err(invalid_executor().into());
    }
    let agent = input.agent_id.as_str();
    if agent.is_empty() {
        return bad_request("agentId is required");
    }
    let code = input.code.as_str();
    let session = input.session_id.as_str();
    if matches!(action, Login::Complete) {
        if trim(code).is_empty() {
            return bad_request("code is required");
        }
        if session.is_empty() {
            return bad_request("sessionId is required");
        }
    }
    let login = match validate(agent, executor)? {
        Ok(login) => login,
        Err(message) => return bad_request(&message),
    };
    match action {
        Login::Launch => {
            let launch = login
                .launch_login
                .ok_or_else(|| format!("Auth login is not supported for agent: {agent}"))?;
            Ok(json_response(
                StatusCode::OK,
                &launch.launch_login().await?,
            )?)
        }
        Login::Complete => {
            let complete = login.complete_login.ok_or_else(|| {
                format!("Auth login completion is not supported for agent: {agent}")
            })?;
            Ok(json_response(
                StatusCode::OK,
                &complete.complete_login(session, code).await?,
            )?)
        }
    }
}

pub(super) async fn on_login_instance<T>(
    current: impl Fn() -> Result<String, DomainError>,
    expected: Option<&str>,
    read: impl Future<Output = Result<T, Box<dyn Error>>>,
) -> Result<T, Box<dyn Error>> {
    let check = || -> Result<(), DomainError> {
        if let Some(expected) = expected
            && current()? != expected
        {
            return Err(DomainError::new(
                ErrorCode::LOGIN_INSTANCE_CHANGED,
                "The executor that handled sign-in was replaced.",
                409,
                false,
            ));
        }
        Ok(())
    };
    check()?;
    let result = read.await;
    check()?;
    result
}

fn bad_request(message: &str) -> RouteResult {
    RouteError::envelope(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED.as_str(),
        message,
        false,
    )
    .into_response()
}

fn route_failure(error: Box<dyn Error>, action: Login) -> RouteError {
    let Some(agent) = as_agent_integration_error(error.as_ref()) else {
        return RouteError::reported(error);
    };
    let (status, retryable) = match (action, agent.code) {
        (Login::Launch, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED) => {
            (StatusCode::NOT_IMPLEMENTED, false)
        }
        (Login::Complete, AgentIntegrationErrorCode::AUTH_LOGIN_SESSION_MISMATCH) => {
            (StatusCode::CONFLICT, agent.retryable)
        }
        (Login::Complete, AgentIntegrationErrorCode::AUTH_LOGIN_CODE_INVALID) => {
            (StatusCode::BAD_REQUEST, agent.retryable)
        }
        _ => return RouteError::reported(error),
    };
    RouteError::envelope(
        status,
        agent.code.as_str(),
        agent.message.clone(),
        retryable,
    )
}

#[cfg(test)]
mod tests {
    mod login;
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn login_reads_reject_a_replaced_instance_even_when_the_read_fails() {
        let instance = Cell::new("first");
        for fails in [true, false] {
            instance.set("first");
            let error = on_login_instance(|| Ok(instance.get().into()), Some("first"), async {
                instance.set("replacement");
                if fails {
                    Err("synthetic read failure".into())
                } else {
                    Ok(())
                }
            })
            .await
            .unwrap_err();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::LOGIN_INSTANCE_CHANGED
            );
        }
    }
}
