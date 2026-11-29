//! Connection export uses the durable configuration, not executor readiness.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_body::{JsonBodyError, fetch_header_value, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::{
        ExecutorConnection, ExecutorConnectionTarget, parse_create_executor_request,
        parse_update_executor_request,
    },
};
use garcon_execution::executor_manager::{
    AssertExecutorAuthority, ExecutorManager, ExecutorSnapshotWire,
};
use garcon_stores::executors::{
    config_store::{ExecutorConfigStore, RemoteExecutorConnection},
    public_url::request_public_url,
};
use http::{
    HeaderValue, Method, StatusCode,
    header::{CACHE_CONTROL, HOST},
};
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_route::json_response,
    listener::HttpRequest,
};

pub fn create_executor_management_routes(
    manager: &Rc<ExecutorManager>,
    public_url: Option<String>,
    base_path: String,
) -> RouteMap<Route> {
    let routes = ExecutorManagementRoutes::new(manager.clone(), public_url, base_path);
    let route = |operation| {
        let routes = routes.clone();
        Route::new(RouteMetadata::default(), move |request, url, context| {
            let routes = routes.clone();
            async move { routes.handle_http(operation, request, &url, context).await }
        })
    };
    RouteMap::from([
        (
            "/api/v1/executors".into(),
            [
                (Method::GET, route(ExecutorManagementOperation::List)),
                (Method::POST, route(ExecutorManagementOperation::Create)),
            ]
            .into(),
        ),
        (
            "/api/v1/executors/:executorId".into(),
            [
                (Method::PATCH, route(ExecutorManagementOperation::Update)),
                (Method::DELETE, route(ExecutorManagementOperation::Remove)),
            ]
            .into(),
        ),
    ])
}

#[derive(Clone, Copy)]
pub enum ExecutorManagementOperation {
    List,
    Create,
    Update,
    Remove,
}

pub struct ExecutorManagementRoutes {
    manager: Rc<ExecutorManager>,
    public_url: Option<String>,
    base_path: String,
}

pub struct ExecutorManagementContext<'a> {
    pub url: &'a Url,
    pub host: Option<&'a str>,
    pub principal: Option<&'a ServerPrincipal>,
    pub assert_current: Option<AssertExecutorAuthority>,
}

#[derive(Serialize)]
struct ExecutorList {
    executors: Vec<ExecutorSnapshotWire>,
}

#[derive(Serialize)]
struct CreatedExecutor {
    id: String,
    #[serde(flatten)]
    connection: ExecutorConnection,
}

impl ExecutorManagementRoutes {
    pub fn new(
        manager: Rc<ExecutorManager>,
        public_url: Option<String>,
        base_path: String,
    ) -> Rc<Self> {
        Rc::new(Self {
            manager,
            public_url,
            base_path,
        })
    }

    async fn handle_http(
        &self,
        operation: ExecutorManagementOperation,
        request: HttpRequest,
        url: &Url,
        context: HttpRouteContext,
    ) -> RouteResult {
        let host = fetch_header_value(request.headers(), &HOST);
        let body = match operation {
            ExecutorManagementOperation::Create | ExecutorManagementOperation::Update => {
                match parse_json_body(request).await {
                    Ok(body) => body,
                    Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                    Err(JsonBodyError::Read(error)) => return Err(error),
                }
            }
            _ => Value::Null,
        };
        self.handle(
            operation,
            body,
            ExecutorManagementContext {
                url,
                host: host.as_deref(),
                principal: context.principal.as_ref(),
                assert_current: None,
            },
        )
        .await
    }

    pub async fn handle(
        &self,
        operation: ExecutorManagementOperation,
        body: Value,
        context: ExecutorManagementContext<'_>,
    ) -> RouteResult {
        no_store(self.execute(operation, body, context).await)
    }

    async fn execute(
        &self,
        operation: ExecutorManagementOperation,
        body: Value,
        ExecutorManagementContext {
            url,
            host,
            principal,
            assert_current,
        }: ExecutorManagementContext<'_>,
    ) -> RouteResult {
        let id = executor_id(url);
        let own_executor = matches!(principal, Some(ServerPrincipal::Executor { executor_id, .. }) if executor_id == id);
        match operation {
            ExecutorManagementOperation::List => {}
            ExecutorManagementOperation::Create => {
                let request = parse_create_executor_request(&body)
                    .ok_or_else(|| DomainError::new_validation("Invalid executor configuration"))?;
                let public_base = if matches!(
                    &request.target,
                    ExecutorConnectionTarget::ExecutorConnects {
                        advertised_url: None
                    }
                ) {
                    Some(
                        resolve_public_base(
                            url,
                            host,
                            principal,
                            self.public_url.as_deref(),
                            &self.base_path,
                        )?
                        .to_string(),
                    )
                } else {
                    None
                };
                let created = self
                    .manager
                    .create(
                        serde_json::to_value(request)?,
                        public_base.clone(),
                        assert_current,
                    )
                    .await?;
                let connection = self
                    .manager
                    .config
                    .connection(&created.id, public_base.as_deref())?;
                return Ok(json_response(
                    StatusCode::OK,
                    &CreatedExecutor {
                        id: created.id,
                        connection,
                    },
                )?);
            }
            ExecutorManagementOperation::Update => {
                let request = parse_update_executor_request(&body)
                    .ok_or_else(|| DomainError::new_validation("Invalid executor update"))?;
                if own_executor
                    && (request.enabled.is_some()
                        || request.connection.is_some()
                        || request.allow_controller_cli.is_some()
                        || request.allow_executor_management.is_some())
                {
                    return Err(DomainError::new(ErrorCode::CLI_ACCESS_DENIED,
                        "Only a label change is allowed through the managed executor itself; use another executor or the controller", 403, false).into());
                }
                self.manager
                    .update(id.into(), serde_json::to_value(request)?, assert_current)
                    .await?;
            }
            ExecutorManagementOperation::Remove => {
                if own_executor {
                    return Err(DomainError::new(
                        ErrorCode::CLI_ACCESS_DENIED,
                        "Delete this executor through another executor or the controller",
                        403,
                        false,
                    )
                    .into());
                }
                self.manager.remove(id.into(), assert_current).await?;
            }
        }
        Ok(json_response(
            StatusCode::OK,
            &ExecutorList {
                executors: self.manager.list_wire(),
            },
        )?)
    }
}

fn executor_id(url: &Url) -> &str {
    url.path().split('/').nth(4).unwrap_or_default()
}

fn no_store(result: RouteResult) -> RouteResult {
    let mut reply = match result {
        Ok(reply) => reply,
        Err(error) => {
            json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?.map(Some)
        }
    };
    reply
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(reply)
}

pub fn create_executor_connection_routes(
    config: &Rc<ExecutorConfigStore>,
    public_url: Option<String>,
    base_path: String,
) -> RouteMap<Route> {
    let config = config.clone();
    let public_url = Rc::new(public_url);
    let base_path = Rc::new(base_path);
    let connection = Route::new(RouteMetadata::default(), move |request, url, context| {
        let (config, public_url, base_path) =
            (config.clone(), public_url.clone(), base_path.clone());
        async move {
            let result = export_connection(
                &config,
                &request,
                &url,
                &context,
                public_url.as_deref(),
                &base_path,
            );
            no_store(result)
        }
    });
    RouteMap::from([(
        "/api/v1/executors/:executorId/connection".into(),
        [(Method::GET, connection)].into(),
    )])
}

fn export_connection(
    config: &ExecutorConfigStore,
    request: &HttpRequest,
    url: &Url,
    context: &HttpRouteContext,
    public_url: Option<&str>,
    base_path: &str,
) -> RouteResult {
    let id = executor_id(url);
    let stored = config.require(id)?;
    let public_base = if matches!(
        stored.connection,
        RemoteExecutorConnection::ExecutorConnects {
            advertised_url: None
        }
    ) {
        let host = fetch_header_value(request.headers(), &HOST);
        Some(resolve_public_base(
            url,
            host.as_deref(),
            context.principal.as_ref(),
            public_url,
            base_path,
        )?)
    } else {
        None
    };
    Ok(json_response(
        StatusCode::OK,
        &config.connection(id, public_base.as_ref().map(Url::as_str))?,
    )?)
}

fn resolve_public_base(
    url: &Url,
    host: Option<&str>,
    principal: Option<&ServerPrincipal>,
    public_url: Option<&str>,
    base_path: &str,
) -> Result<Url, Box<dyn Error>> {
    if public_url.is_none() && matches!(principal, Some(ServerPrincipal::Executor { .. })) {
        return Err(DomainError::new_validation("Executor CLI requests have no public Host; configure GARCON_PUBLIC_URL / --public-url on the controller or set an explicit executor advertised URL").into());
    }
    Ok(request_public_url(url, host, public_url, base_path)?)
}
