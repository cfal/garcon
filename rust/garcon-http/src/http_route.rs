use std::cell::Cell;
use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use bytes::Bytes;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::http_body::{MalformedJsonError, fetch_header_value};
use garcon_base::http_error::json_error;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::base_path::strip_base_path;
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION,
};
use http::{Method, Response, StatusCode};
use tokio::io::AsyncWriteExt;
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
    table: RouteTable<Route>,
    options: HttpRouteOptions,
    auth: Rc<dyn AuthenticateHttpRequest>,
    activities: Option<Rc<ActivityTracker>>,
    browser_sockets: Option<Rc<BrowserSockets>>,
    executor_sockets: Option<Rc<ExecutorSockets>>,
    logger: ScopedLogger,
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
            .map(|(path, methods)| (format!("{}{path}", options.base_path), methods))
            .collect();
        Self {
            table: RouteTable::new(mounted),
            options,
            auth,
            activities: None,
            browser_sockets: None,
            executor_sockets: None,
            logger: create_logger("lib:http-route"),
        }
    }

    /// Names each served route in the tracker's stall reports.
    pub fn with_activity_tracker(mut self, activities: Rc<ActivityTracker>) -> Self {
        self.activities = Some(activities);
        self
    }

    pub fn with_browser_sockets(mut self, sockets: Rc<BrowserSockets>) -> Self {
        self.browser_sockets = Some(sockets);
        self
    }

    pub fn with_executor_sockets(mut self, sockets: Rc<ExecutorSockets>) -> Self {
        self.executor_sockets = Some(sockets);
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
        let Some((pattern, registered, route)) = self.table.lookup(method, pathname) else {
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
        let metadata = match route {
            Route::Ported { metadata, .. } | Route::Unported(metadata) => metadata,
        };
        // The activity names the route pattern, never the URL, which can carry share tokens.
        let activity = format!(
            "{registered} {}",
            pattern
                .strip_prefix(&self.options.base_path)
                .unwrap_or(pattern)
        );
        let mut response = self
            .wrap_route(route, metadata, &activity, request, peer)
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
        route: &Route,
        metadata: &RouteMetadata,
        activity: &str,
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
        let context = HttpRouteContext::new(principal, peer);
        match &self.activities {
            Some(tracker) => {
                tracker
                    .with_activity(activity, self.invoke_route(route, request, context))
                    .await
            }
            None => self.invoke_route(route, request, context).await,
        }
    }

    fn unhandled(&self, error: &dyn Error) -> RouteResponse {
        unhandled_route_error(&self.logger, error)
    }

    /// Serves a route the admission checks have accepted. A path outside the
    /// mount is not found.
    async fn invoke_route(
        &self,
        route: &Route,
        request: HttpRequest,
        context: HttpRouteContext,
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
