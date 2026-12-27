use std::{error::Error, rc::Rc};

use garcon_contract::{
    error_codes::ErrorCode,
    executors::{
        BrowserCreatedExecutor, CreateExecutorRequest, CreatedExecutor, ExecutorConnectionTarget,
        ExecutorDirection, UpdateExecutorRequest,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_remote_client::executor_manager::{ExecutorManager, ExecutorSnapshotWire};
use garcon_stores::executors::{
    config_store::{ExecutorConfigStore, ExecutorPublicBase, RemoteExecutorConnection},
    public_url::{parse_public_url, request_public_url},
};
use http::{HeaderValue, Method, StatusCode, header::CACHE_CONTROL};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{HttpRouteContext, Route, RouteMetadata, RouteResult, ServerPrincipal},
    json_route::{deserialize_request, json_response},
    route_error::RouteError,
    route_request::RouteRequest,
};

pub fn create_executor_management_routes(
    manager: &Rc<ExecutorManager>,
    public_url: Option<String>,
    base_path: String,
) -> RouteMap<Route> {
    let routes = ExecutorManagementRoutes::new(manager.clone(), public_url, base_path);
    let route = |operation| {
        let routes = routes.clone();
        let route = Route::shared(RouteMetadata::default(), move |request, context| {
            let routes = routes.clone();
            async move { routes.handle_request(operation, request, context).await }
        });
        if matches!(operation, ExecutorManagementOperation::List) {
            route
        } else {
            route.workspace_mutation()
        }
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

#[derive(Serialize)]
struct ExecutorList {
    executors: Vec<ExecutorSnapshotWire>,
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

    async fn handle_request(
        &self,
        operation: ExecutorManagementOperation,
        mut request: RouteRequest,
        context: HttpRouteContext,
    ) -> RouteResult {
        let body = match operation {
            ExecutorManagementOperation::Create | ExecutorManagementOperation::Update => {
                request.read_json_body().await?
            }
            _ => Value::Null,
        };
        self.handle(
            operation,
            body,
            request.path(),
            request.public_origin(),
            context,
        )
        .await
    }

    pub async fn handle(
        &self,
        operation: ExecutorManagementOperation,
        body: Value,
        path: &str,
        origin: Option<(&Url, Option<String>)>,
        context: HttpRouteContext,
    ) -> RouteResult {
        no_store(self.execute(operation, body, path, origin, context).await)
    }

    async fn execute(
        &self,
        operation: ExecutorManagementOperation,
        body: Value,
        path: &str,
        origin: Option<(&Url, Option<String>)>,
        context: HttpRouteContext,
    ) -> RouteResult {
        let id = executor_id(path);
        let principal = context.principal.as_ref();
        let own_executor = matches!(principal, Some(ServerPrincipal::Executor { executor_id, .. }) if executor_id == id);
        match operation {
            ExecutorManagementOperation::List => {
                if let Some(origin) = context.forwarded_cli_origin()
                    && !context.cli_has_workspace_read()
                {
                    self.manager.refresh_script_catalog(Some(origin));
                    return Ok(json_response(
                        StatusCode::OK,
                        &ExecutorList {
                            executors: self.manager.list_wire_for_executor(origin),
                        },
                    )?);
                }
                self.manager.refresh_script_catalog(None);
            }
            ExecutorManagementOperation::Create => {
                let request: CreateExecutorRequest = executor_request(&body)?;
                if matches!(principal, Some(ServerPrincipal::Executor { .. }))
                    && (request.allow_controller_cli == Some(true)
                        || request.allow_executor_management == Some(true))
                {
                    return Err(browser_grant_required().into());
                }
                let browser = !context.is_cli();
                let public_base = if matches!(
                    &request.target,
                    ExecutorConnectionTarget::ExecutorConnects {
                        advertised_url: None
                    }
                ) {
                    Some(
                        resolve_public_base(
                            origin,
                            principal,
                            self.public_url.as_deref(),
                            &self.base_path,
                        )?
                        .to_string(),
                    )
                } else {
                    None
                };
                let recorded = public_base.clone().map(|base| {
                    if browser && self.public_url.is_none() {
                        ExecutorPublicBase::Onboarding(base)
                    } else {
                        ExecutorPublicBase::Current(base)
                    }
                });
                let created = self
                    .manager
                    .create(
                        serde_json::to_value(request)?,
                        recorded,
                        Some(Rc::new(move || context.assert_current())),
                    )
                    .await?;
                if browser {
                    return Ok(json_response(
                        StatusCode::OK,
                        &BrowserCreatedExecutor {
                            connection: self.manager.config.browser_connection(&created.id)?,
                            id: created.id,
                        },
                    )?);
                }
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
                let request: UpdateExecutorRequest = executor_request(&body)?;
                if matches!(principal, Some(ServerPrincipal::Executor { .. }))
                    && (request.allow_controller_cli.is_some()
                        || request.allow_executor_management.is_some())
                {
                    return Err(browser_grant_required().into());
                }
                if own_executor
                    && (request.enabled.is_some()
                        || request.connection.is_some()
                        || request.allow_controller_cli.is_some()
                        || request.allow_executor_management.is_some())
                {
                    return Err(DomainError::new(ErrorCode::CLI_ACCESS_DENIED,
                        "Only a label change is allowed through the managed executor itself; use another executor or the controller", 403, false).into());
                }
                let converting_to_dialing = request.connection.as_ref().is_some_and(|change| {
                    change.direction == ExecutorDirection::ExecutorConnects
                        && change.connection_url.is_none()
                });
                let from_browser = !context.is_cli() && self.public_url.is_none();
                let public_base = (converting_to_dialing || from_browser).then(|| {
                    resolve_public_base(
                        origin,
                        principal,
                        self.public_url.as_deref(),
                        &self.base_path,
                    )
                    .map(|base| {
                        if from_browser {
                            ExecutorPublicBase::Onboarding(base.to_string())
                        } else {
                            ExecutorPublicBase::Current(base.to_string())
                        }
                    })
                });
                self.manager
                    .update_with_public_base(
                        id.into(),
                        serde_json::to_value(request)?,
                        public_base,
                        Some(Rc::new(move || context.assert_current())),
                    )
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
                self.manager
                    .remove(id.into(), Some(Rc::new(move || context.assert_current())))
                    .await?;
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

fn browser_grant_required() -> DomainError {
    DomainError::new(
        ErrorCode::CLI_ACCESS_DENIED,
        "A forwarded executor request cannot change CLI grants",
        403,
        false,
    )
}

fn executor_request<T: DeserializeOwned>(body: &Value) -> Result<T, Box<dyn Error>> {
    deserialize_request(body, ErrorCode::VALIDATION_FAILED.as_str()).map_err(|invalid| {
        if invalid.is_unsupported_shape() {
            invalid.into()
        } else {
            DomainError::new_validation(invalid.message().to_owned()).into()
        }
    })
}

fn executor_id(path: &str) -> &str {
    path.split('/').nth(4).unwrap_or_default()
}

fn no_store(result: RouteResult) -> RouteResult {
    let mut reply = match result {
        Ok(reply) => reply,
        Err(error) => RouteError::reported(error).into_response()?,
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
    let connection = Route::shared(RouteMetadata::default(), move |request, context| {
        let (config, public_url, base_path) =
            (config.clone(), public_url.clone(), base_path.clone());
        async move {
            let result = export_connection(
                &config,
                &request,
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
    request: &RouteRequest,
    context: &HttpRouteContext,
    public_url: Option<&str>,
    base_path: &str,
) -> RouteResult {
    let id = executor_id(request.path());
    if !context.is_cli() {
        return Ok(json_response(
            StatusCode::OK,
            &config.browser_connection(id)?,
        )?);
    }
    let stored = config.require(id)?;
    let onboarding = stored
        .connection
        .onboarding_public_base()
        .filter(|_| public_url.is_none())
        .map(|recorded| at_current_mount(recorded, base_path))
        .transpose()?;
    let public_base = if let Some(onboarding) = onboarding {
        Some(onboarding)
    } else if matches!(
        stored.connection,
        RemoteExecutorConnection::ExecutorConnects {
            advertised_url: None,
            ..
        }
    ) {
        Some(
            resolve_public_base(
                request.public_origin(),
                context.principal.as_ref(),
                public_url,
                base_path,
            )?
            .to_string(),
        )
    } else {
        None
    };
    Ok(json_response(
        StatusCode::OK,
        &config.connection(id, public_base.as_deref())?,
    )?)
}

fn at_current_mount(recorded: &str, base_path: &str) -> Result<String, DomainError> {
    let mut url = parse_public_url(recorded)?;
    url.set_path(base_path);
    Ok(url.into())
}

fn resolve_public_base(
    origin: Option<(&Url, Option<String>)>,
    principal: Option<&ServerPrincipal>,
    public_url: Option<&str>,
    base_path: &str,
) -> Result<Url, Box<dyn Error>> {
    if let Some(configured) = public_url {
        return Ok(parse_public_url(configured)?);
    }
    match origin {
        Some((url, host)) if !matches!(principal, Some(ServerPrincipal::Executor { .. })) => {
            Ok(request_public_url(url, host.as_deref(), None, base_path)?)
        }
        _ => Err(DomainError::new_validation("Executor CLI requests have no public Host; configure GARCON_PUBLIC_URL / --public-url on the controller or set an explicit executor advertised URL").into()),
    }
}

#[cfg(test)]
mod tests;
