use std::cell::Cell;
use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use bytes::Bytes;
use garcon_base::domain_error::DomainError;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::http_body::{MalformedJsonError, fetch_header_value};
use garcon_base::http_error::json_error;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::base_path::strip_base_path;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION,
};
use http::{Method, Response, StatusCode};
use tokio::io::AsyncWriteExt;
use tokio_util::task::TaskTracker;
use url::Url;

use super::compose_routes::{DuplicateRoute, RouteMap, compose_routes};
use super::compression::{finish_native, finish_native_file};
use super::file_response::buffered_body;
use super::http_request::request_url;
use super::http_route_types::{
    AuthenticateHttpRequest, FileRouteResult, HttpRouteContext, Route, RouteBody, RouteMetadata,
    RouteResponse, RouteResult, ServerPrincipal, UnportedRequest,
};
use super::listener::{HttpRequest, HttpResponse};
use super::route_table::RouteTable;
use super::unported_routes::unported_routes;
use super::ws::{BrowserSockets, ExecutorSockets, UpgradeTarget, upgrade_target};

pub struct HttpRouteOptions {
    pub base_path: String,
    pub auth_disabled: bool,
    pub compression_enabled: bool,
    pub server_instance_id: Option<String>,
    pub shutting_down: Rc<Cell<bool>>,
    pub unported_log: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum RouteInventoryError {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    DuplicateRoute(#[from] DuplicateRoute),
    #[error(transparent)]
    Method(#[from] http::method::InvalidMethod),
    #[error(transparent)]
    HeaderName(#[from] http::header::InvalidHeaderName),
    #[error(transparent)]
    HeaderValue(#[from] http::header::InvalidHeaderValue),
}

pub struct HttpRouter {
    table: RouteTable<MountedRoute>,
    options: HttpRouteOptions,
    auth: Rc<dyn AuthenticateHttpRequest>,
    browser_sockets: Option<Rc<BrowserSockets>>,
    executor_sockets: Option<Rc<ExecutorSockets>>,
    activities: Option<Rc<ActivityTracker>>,
    workspace_writes: Option<TaskTracker>,
    logger: ScopedLogger,
}

struct MountedRoute {
    activity: String,
    route: Route,
}

impl HttpRouter {
    pub fn new(
        routes: RouteMap<Route>,
        options: HttpRouteOptions,
        auth: Rc<dyn AuthenticateHttpRequest>,
    ) -> Result<Self, RouteInventoryError> {
        let original = unported_route_map()?;
        Ok(Self::from_routes(
            compose_routes([&routes, &original])?,
            options,
            auth,
        ))
    }

    fn from_routes(
        routes: RouteMap<Route>,
        options: HttpRouteOptions,
        auth: Rc<dyn AuthenticateHttpRequest>,
    ) -> Self {
        let mounted = routes
            .into_iter()
            .map(|(path, methods)| {
                let mounted_path = format!("{}{path}", options.base_path);
                // URLs can contain share tokens; only the registered pattern is logged.
                let methods = methods
                    .into_iter()
                    .map(|(method, route)| {
                        let activity = format!("{method} {path}");
                        (method, MountedRoute { activity, route })
                    })
                    .collect();
                (mounted_path, methods)
            })
            .collect();
        Self {
            table: RouteTable::new(mounted),
            options,
            auth,
            browser_sockets: None,
            executor_sockets: None,
            activities: None,
            workspace_writes: None,
            logger: create_logger("lib:http-route"),
        }
    }

    pub fn with_browser_sockets(mut self, sockets: Rc<BrowserSockets>) -> Self {
        self.browser_sockets = Some(sockets);
        self
    }

    pub fn with_executor_sockets(mut self, sockets: Rc<ExecutorSockets>) -> Self {
        self.executor_sockets = Some(sockets);
        self
    }

    /// Names each dispatched route in the stall reports of this tracker.
    pub fn with_activity_tracker(mut self, activities: Rc<ActivityTracker>) -> Self {
        self.activities = Some(activities);
        self
    }

    pub fn with_workspace_writes(mut self, writes: TaskTracker) -> Self {
        self.workspace_writes = Some(writes);
        self
    }

    pub async fn handle(&self, request: HttpRequest, peer: SocketAddr) -> HttpResponse {
        let method = request.method();
        let pathname = request.uri().path();
        if !self.options.base_path.is_empty()
            && pathname == self.options.base_path
            && (*method == Method::GET || *method == Method::HEAD)
        {
            return into_http(
                self.redirect_at_mount(&request)
                    .unwrap_or_else(|error| self.unhandled(&*error)),
            );
        }
        let Some((_, mounted)) = self.table.lookup(method, pathname) else {
            if self.options.shutting_down.get() {
                return into_http(shutting_down());
            }
            let url = match request_url(&request) {
                Ok(url) => url,
                Err(error) => return into_http(self.unhandled(&error)),
            };
            if let Some(path) = strip_base_path(url.path(), &self.options.base_path)
                && let Some(target) = upgrade_target(&request, path)
            {
                match target {
                    UpgradeTarget::Browser => {
                        if let Some(sockets) = &self.browser_sockets {
                            return into_http(
                                sockets
                                    .upgrade(request)
                                    .await
                                    .unwrap_or_else(|error| self.unhandled(&*error)),
                            );
                        }
                    }
                    UpgradeTarget::Executor(id) => {
                        let method = method.clone();
                        if let Some(sockets) = &self.executor_sockets
                            && let Some(response) = sockets.upgrade(request, id)
                        {
                            return response;
                        }
                        return into_http(text_response(
                            &method,
                            StatusCode::NOT_FOUND,
                            "Executor is unavailable",
                        ));
                    }
                }
            }
            return into_http(not_found(method));
        };
        let metadata = match &mounted.route {
            Route::Ported { metadata, .. } | Route::Unported(metadata) => metadata,
        };
        let mut response = self
            .wrap_route(mounted, metadata, request, peer)
            .await
            .unwrap_or_else(|error| into_http(self.unhandled(&*error)));
        for (name, value) in &metadata.response_headers {
            response.headers_mut().insert(name.clone(), value.clone());
        }
        response
    }

    fn redirect_at_mount(&self, request: &HttpRequest) -> RouteResult {
        if self.options.shutting_down.get() {
            return Ok(shutting_down());
        }
        let url = request_url(request)?;
        let mut target = format!("{}/", self.options.base_path);
        if let Some(query) = url.query().filter(|query| !query.is_empty()) {
            target.push('?');
            target.push_str(query);
        }
        let mut redirect = response(StatusCode::PERMANENT_REDIRECT, None);
        redirect
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
        redirect
            .headers_mut()
            .insert(LOCATION, HeaderValue::from_str(&target)?);
        Ok(redirect)
    }

    async fn wrap_route(
        &self,
        mounted: &MountedRoute,
        metadata: &RouteMetadata,
        request: HttpRequest,
        peer: SocketAddr,
    ) -> Result<HttpResponse, Box<dyn Error>> {
        if self.options.shutting_down.get() {
            return Ok(into_http(shutting_down()));
        }
        let principal = if self.options.auth_disabled {
            Some(ServerPrincipal::Local)
        } else if metadata.no_auth {
            None
        } else {
            let result = self.auth.authenticate(&request).await;
            if self.options.shutting_down.get() {
                return Ok(into_http(shutting_down()));
            }
            match result {
                Ok(principal) => Some(principal),
                Err(mut rejection) => {
                    if metadata.no_store {
                        rejection
                            .headers_mut()
                            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    }
                    return Ok(into_http(
                        finish_native(
                            request.method(),
                            request.headers(),
                            *rejection,
                            self.options.compression_enabled,
                        )
                        .await?,
                    ));
                }
            }
        };
        if principal.is_some()
            && let Some(mismatch) =
                cli_instance_mismatch(&request, self.options.server_instance_id.as_deref())
        {
            return Ok(into_http(mismatch));
        }
        let dispatch = self.dispatch(&mounted.route, request, peer, principal);
        if let Some(activities) = &self.activities {
            activities.with_activity(&mounted.activity, dispatch).await
        } else {
            dispatch.await
        }
    }

    async fn dispatch(
        &self,
        route: &Route,
        request: HttpRequest,
        peer: SocketAddr,
        principal: Option<ServerPrincipal>,
    ) -> Result<HttpResponse, Box<dyn Error>> {
        let mut url = request_url(&request)?;
        let Some(pathname) = strip_base_path(url.path(), &self.options.base_path) else {
            return Ok(into_http(
                finish_native(
                    request.method(),
                    request.headers(),
                    not_found(request.method()),
                    self.options.compression_enabled,
                )
                .await?,
            ));
        };
        let pathname = pathname.to_owned();
        url.set_path(&pathname);
        let method = request.method().clone();
        let headers = request.headers().clone();
        let uri = request.uri().clone();
        let context = HttpRouteContext::new(principal, peer)
            .with_workspace_writes(self.workspace_writes.clone());
        let reply = match invoke_raw_route(route, request, url, context).await {
            Ok(reply) => reply,
            Err(error) if error.is::<UnportedRequest>() => mark_unported(
                self.options.unported_log.as_deref(),
                &self.logger,
                &method,
                uri.path(),
            )
            .await
            .map(RouteBody::Buffered),
            Err(error) => return Err(error),
        };
        let (parts, body) = reply.into_parts();
        let enabled = self.options.compression_enabled;
        match body {
            RouteBody::Buffered(body) => Ok(into_http(
                finish_native(
                    &method,
                    &headers,
                    Response::from_parts(parts, body),
                    enabled,
                )
                .await?,
            )),
            RouteBody::File(file) => Ok(finish_native_file(
                &method,
                &headers,
                Response::from_parts(parts, file),
                enabled,
            )
            .await?),
        }
    }

    fn unhandled(&self, error: &dyn Error) -> RouteResponse {
        unhandled_route_error(&self.logger, error)
    }
}

pub(crate) async fn invoke_raw_route(
    route: &Route,
    request: HttpRequest,
    url: Url,
    context: HttpRouteContext,
) -> FileRouteResult {
    let Route::Ported { handler, .. } = route else {
        return Err(UnportedRequest.into());
    };
    match handler(request, url, context).await {
        Err(error)
            if error
                .downcast_ref::<DomainError>()
                .is_some_and(|error| error.code == ErrorCode::SERVER_SHUTTING_DOWN) =>
        {
            Ok(shutting_down().map(RouteBody::Buffered))
        }
        Err(error) if error.is::<MalformedJsonError>() => {
            Ok(malformed_json_response().map(RouteBody::Buffered))
        }
        reply => reply,
    }
}

pub(crate) async fn mark_unported(
    log: Option<&Path>,
    logger: &dyn Logger,
    method: &Method,
    path: &str,
) -> RouteResponse {
    if let Some(log) = log
        && let Err(error) = log_unported(log, method.as_str(), path).await
    {
        logger.error(&format!("Could not write the unported route log: {error}"));
    }
    unported_response()
}

pub(crate) fn unhandled_route_error(logger: &dyn Logger, error: &dyn Error) -> RouteResponse {
    logger.error(&format!("Unhandled route error: {error}"));
    route_error("Internal server error", 500.0, None, None)
}

fn into_http(reply: RouteResponse) -> HttpResponse {
    reply.map(|body| buffered_body(body.unwrap_or_default()))
}

pub fn cli_instance_mismatch<B>(
    request: &http::Request<B>,
    expected: Option<&str>,
) -> Option<RouteResponse> {
    let header = HeaderName::try_from(CLI_SERVER_INSTANCE_HEADER).ok()?;
    let supplied = fetch_header_value(request.headers(), &header)?;
    (Some(supplied.as_ref()) != expected).then(|| {
        route_error(
            "Garcon restarted; start a new CLI invocation",
            409.0,
            Some("CLI_CONTROLLER_CHANGED"),
            Some(false),
        )
    })
}

pub fn shutting_down() -> RouteResponse {
    route_error(
        "The server is shutting down",
        503.0,
        Some("SERVER_SHUTTING_DOWN"),
        Some(true),
    )
}

pub fn malformed_json_response() -> RouteResponse {
    route_error("Malformed JSON", 400.0, None, None)
}

pub(crate) fn route_error(
    message: &'static str,
    status: f64,
    code: Option<&str>,
    retryable: Option<bool>,
) -> RouteResponse {
    // INFALLIBLE: these call sites use fixed valid statuses and serialize a string error envelope.
    json_error(message, status, code, retryable, None)
        .expect("fixed HTTP error envelope")
        .map(Some)
}

pub(crate) fn response(status: StatusCode, body: Option<Bytes>) -> RouteResponse {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
}

fn not_found(method: &Method) -> RouteResponse {
    text_response(method, StatusCode::NOT_FOUND, "Not found")
}

pub(crate) fn text_response(
    method: &Method,
    status: StatusCode,
    text: &'static str,
) -> RouteResponse {
    let mut reply = response(status, Some(Bytes::from_static(text.as_bytes())));
    // Bun omits the implicit string-body media type on a HEAD response.
    if *method != Method::HEAD {
        reply.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/plain;charset=utf-8"),
        );
    }
    reply
}

fn unported_response() -> RouteResponse {
    let mut reply = response(
        StatusCode::NOT_IMPLEMENTED,
        Some(Bytes::from_static(br#"{"error":"not ported"}"#)),
    );
    reply.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    reply
        .headers_mut()
        .insert("x-garcon-rs-unported", HeaderValue::from_static("1"));
    reply
}

pub(crate) async fn log_unported(
    path: &Path,
    method: &str,
    request_path: &str,
) -> std::io::Result<()> {
    let entry = format!("{method} {request_path}\n");
    let mut log = tokio::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .await?;
    log.write_all(entry.as_bytes()).await?;
    log.flush().await
}

fn unported_route_map() -> Result<RouteMap<Route>, RouteInventoryError> {
    let mut routes = RouteMap::new();
    for route in unported_routes()? {
        let method = Method::from_bytes(route.method.as_bytes())?;
        let mut metadata = RouteMetadata {
            no_auth: route.no_auth,
            no_store: route.no_store,
            ..Default::default()
        };
        for (name, value) in route.response_headers {
            metadata.response_headers.insert(
                HeaderName::from_bytes(name.as_bytes())?,
                HeaderValue::from_str(&value)?,
            );
        }
        if routes
            .entry(route.path.clone())
            .or_default()
            .insert(method.clone(), Route::Unported(metadata))
            .is_some()
        {
            return Err(DuplicateRoute {
                method,
                path: route.path,
            }
            .into());
        }
    }
    Ok(routes)
}

#[cfg(test)]
mod wrapper_tests;

#[cfg(test)]
mod tests {
    use garcon_base::event_loop_stalls::EventLoopStallOptions;
    use http::Request;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{http_route_types::RouteFuture, listener::RequestBody};

    struct NoAuthentication;

    impl AuthenticateHttpRequest for NoAuthentication {
        fn authenticate<'a>(
            &'a self,
            _: &'a HttpRequest,
        ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
            panic!("a public route must not authenticate")
        }
    }

    #[tokio::test(start_paused = true)]
    async fn names_the_route_pattern_not_the_url_when_its_handler_holds_the_event_loop() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let now = Rc::new(Cell::new(0.0));
                let clock = now.clone();
                let tracker = Rc::new(ActivityTracker::new(move || clock.get()));
                let (report, reported) = oneshot::channel();
                let report = Cell::new(Some(report));
                let stop = tracker.monitor_event_loop_stalls(
                    move |stall| {
                        if let Some(report) = report.take() {
                            report.send(stall).unwrap();
                        }
                    },
                    EventLoopStallOptions::default(),
                );
                let route = Route::new(
                    RouteMetadata {
                        no_auth: true,
                        ..Default::default()
                    },
                    move |_, _, _| {
                        let now = now.clone();
                        async move {
                            now.set(400.0);
                            Ok(Response::new(Some(Bytes::from_static(b"ok"))))
                        }
                    },
                );
                let router = HttpRouter::from_routes(
                    [("/shared/:token".into(), [(Method::GET, route)].into())].into(),
                    HttpRouteOptions {
                        base_path: "/mounted".into(),
                        auth_disabled: false,
                        compression_enabled: false,
                        server_instance_id: None,
                        shutting_down: Rc::default(),
                        unported_log: None,
                    },
                    Rc::new(NoAuthentication),
                )
                .with_activity_tracker(tracker);
                let request = Request::builder()
                    .method(Method::HEAD)
                    .uri("/mounted/shared/synthetic-token?q=synthetic-secret")
                    .header("host", "localhost")
                    .body(RequestBody::buffered(
                        Bytes::new(),
                        CancellationToken::new(),
                    ))
                    .unwrap();

                let reply = router.handle(request, ([127, 0, 0, 1], 1).into()).await;
                assert_eq!(reply.status(), StatusCode::OK);
                let stall = tokio::time::timeout(std::time::Duration::from_secs(1), reported)
                    .await
                    .unwrap()
                    .unwrap();
                stop();
                assert_eq!(stall.activities, ["GET /shared/:token"]);
            })
            .await;
    }
}
