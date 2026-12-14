use std::cell::Cell;
use std::error::Error;
use std::net::SocketAddr;
use std::rc::Rc;

use bytes::Bytes;
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::http_body::{MalformedJsonError, fetch_header_value};
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::panic_containment::contain_future;
use garcon_contract::base_path::strip_base_path;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use garcon_interface::domain_error::DomainError;
use http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION,
};
use http::{Method, Response, StatusCode};
use url::Url;

use super::compose_routes::RouteMap;
use super::compression::{finish_file_response, finish_response, finish_response_with_cache};
use super::file_response::buffered_body;
use super::http_request::{InvalidRequestUrl, request_url};
use super::http_route_types::{
    AuthenticateHttpRequest, FileRouteResult, HttpRouteContext, LoggedRouteFailure, Route,
    RouteBody, RouteFuture, RouteMetadata, RouteResponse, RouteResult, ServerPrincipal,
    WorkspaceWriteFence,
};
use super::listener::{HttpRequest, HttpResponse};
use super::route_error::{
    RouteError, cli_controller_changed, internal_server_error, invalid_absolute_target,
    shutting_down,
};
use super::route_table::RouteTable;
use super::ws::{BrowserSockets, ExecutorSockets, UpgradeTarget, upgrade_target};

pub struct HttpRouteOptions {
    pub base_path: String,
    pub auth_disabled: bool,
    pub compression_enabled: bool,
    pub server_instance_id: Option<String>,
    pub shutting_down: Rc<Cell<bool>>,
}

pub struct HttpRouter {
    table: RouteTable<MountedRoute>,
    options: HttpRouteOptions,
    auth: Rc<dyn AuthenticateHttpRequest>,
    browser_sockets: Option<Rc<BrowserSockets>>,
    executor_sockets: Option<Rc<ExecutorSockets>>,
    activities: Option<Rc<ActivityTracker>>,
    workspace_writes: Option<WorkspaceWriteFence>,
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
    ) -> Self {
        let mounted = routes
            .into_iter()
            .map(|(path, methods)| {
                let mounted_path = format!("{}{path}", options.base_path);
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

    pub fn with_activity_tracker(mut self, activities: Rc<ActivityTracker>) -> Self {
        self.activities = Some(activities);
        self
    }

    pub fn with_workspace_writes(mut self, writes: WorkspaceWriteFence) -> Self {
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
                    UpgradeTarget::Browser | UpgradeTarget::BrowserPreview => {
                        if let Some(sockets) = &self.browser_sockets {
                            return into_http(
                                sockets
                                    .upgrade(request, target)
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
        let metadata = &mounted.route.metadata;
        let routed = contain_future(
            "http.route",
            self.wrap_route(mounted, metadata, request, peer),
        );
        let mut response = match routed.await {
            Ok(result) => result.unwrap_or_else(|error| into_http(self.unhandled(&*error))),
            Err(report) => {
                report.log(&self.logger, "Unhandled route error");
                into_http(internal_server_error())
            }
        };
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
                        finish_response(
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
                finish_response(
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
        let context = HttpRouteContext::new(principal, peer)
            .with_workspace_writes(self.workspace_writes.clone());
        let reply = invoke_raw_route(route, request, url, context).await?;
        let (parts, body) = reply.into_parts();
        let enabled = self.options.compression_enabled;
        match body {
            RouteBody::Buffered(body) => Ok(into_http(
                finish_response(
                    &method,
                    &headers,
                    Response::from_parts(parts, body),
                    enabled,
                )
                .await?,
            )),
            RouteBody::Cached(body, asset) => Ok(into_http(
                finish_response_with_cache(
                    &method,
                    &headers,
                    Response::from_parts(parts, Some(body)),
                    enabled,
                    Some(asset),
                )
                .await?,
            )),
            RouteBody::File(file) => Ok(finish_file_response(
                &method,
                &headers,
                Response::from_parts(parts, file),
                enabled,
            )
            .await?),
        }
    }

    fn unhandled(&self, error: &(dyn Error + 'static)) -> RouteResponse {
        if let Some(InvalidRequestUrl::AbsoluteTarget) = error.downcast_ref() {
            return invalid_absolute_target();
        }
        unhandled_route_error(&self.logger, error)
    }
}

pub(crate) async fn invoke_raw_route(
    route: &Route,
    request: HttpRequest,
    url: Url,
    context: HttpRouteContext,
) -> FileRouteResult {
    match route.handle(request, url, context).await {
        Err(error) => RouteError::from(error)
            .into_response()
            .map(|response| response.map(RouteBody::Buffered)),
        reply => reply,
    }
}

pub(crate) async fn invoke_shared_route(reply: RouteFuture<'static, RouteResult>) -> RouteResult {
    match reply.await {
        Err(error) => RouteError::from(error).into_response(),
        reply => reply,
    }
}

pub(crate) fn unhandled_route_error(
    logger: &dyn Logger,
    error: &(dyn Error + 'static),
) -> RouteResponse {
    if !error.is::<LoggedRouteFailure>() {
        logger.error(&format!("Unhandled route error: {error}"));
    }
    internal_server_error()
}

pub(crate) fn into_http(reply: RouteResponse) -> HttpResponse {
    reply.map(|body| buffered_body(body.unwrap_or_default()))
}

pub fn cli_instance_mismatch<B>(
    request: &http::Request<B>,
    expected: Option<&str>,
) -> Option<RouteResponse> {
    let header = HeaderName::try_from(CLI_SERVER_INSTANCE_HEADER).ok()?;
    let supplied = fetch_header_value(request.headers(), &header)?;
    (Some(supplied.as_ref()) != expected).then(cli_controller_changed)
}

pub(crate) fn lone_surrogate_refusal() -> DomainError {
    DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        MalformedJsonError::LoneSurrogate.message(),
        400,
        false,
    )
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
    if *method != Method::HEAD {
        reply.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/plain;charset=utf-8"),
        );
    }
    reply
}

#[cfg(test)]
mod wrapper_tests;

#[cfg(test)]
mod tests {
    use garcon_base::event_loop_stalls::EventLoopStallOptions;
    use garcon_execution::execution_errors::server_shutting_down_error;
    use http::Request;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{
        http_route_types::ForwardedDispatch, json_route::deserialize_request,
        listener::RequestBody, route_request::ForwardedCall,
    };

    fn route_errors() -> [fn() -> Box<dyn Error>; 5] {
        [
            || server_shutting_down_error().into(),
            || MalformedJsonError::Syntax.into(),
            || MalformedJsonError::LoneSurrogate.into(),
            || {
                deserialize_request::<u8>(
                    &serde_json::json!("fixture"),
                    ErrorCode::VALIDATION_FAILED.as_str(),
                )
                .unwrap_err()
                .into()
            },
            || std::io::Error::other("unmapped fixture failure").into(),
        ]
    }

    #[tokio::test]
    async fn invoke_shared_route_maps_errors_like_invoke_raw_route() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        for error in route_errors() {
            let http = Route::new(RouteMetadata::default(), move |_, _, _| async move {
                Err::<RouteResponse, _>(error())
            });
            let shared = Route::shared(RouteMetadata::default(), move |_, _| async move {
                Err::<RouteResponse, _>(error())
            });
            let mut direct = Vec::new();
            for route in [&http, &shared] {
                let url = Url::parse("http://localhost/api/v1/synthetic").unwrap();
                let request = Request::post(url.as_str())
                    .body(RequestBody::new(
                        http_body_util::Full::new(Bytes::new()),
                        CancellationToken::new(),
                    ))
                    .unwrap();
                let reply =
                    invoke_raw_route(route, request, url, HttpRouteContext::new(None, peer))
                        .await
                        .map(|reply| match reply.into_parts() {
                            (parts, RouteBody::Buffered(body)) => (parts.status, body),
                            _ => panic!("an error reply is buffered"),
                        })
                        .map_err(|error| error.to_string());
                direct.push(reply);
            }
            let ForwardedDispatch::Shared(reply) = shared.handle_forwarded(
                ForwardedCall {
                    path: "/api/v1/synthetic".into(),
                    query: Vec::new(),
                    body: garcon_js::json::Opaque::default(),
                    signal: CancellationToken::new(),
                },
                HttpRouteContext::delegated("executor-fixture".into(), peer, || Ok(())),
            ) else {
                panic!("a shared route answers forwarded calls itself");
            };
            let forwarded = invoke_shared_route(reply)
                .await
                .map(|reply| (reply.status(), reply.into_body()))
                .map_err(|error| error.to_string());
            assert_eq!(direct[0], direct[1], "{forwarded:?}");
            assert_eq!(direct[0], forwarded);
        }
    }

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
                let router = HttpRouter::new(
                    [("/shared/:token".into(), [(Method::GET, route)].into())].into(),
                    HttpRouteOptions {
                        base_path: "/mounted".into(),
                        auth_disabled: false,
                        compression_enabled: false,
                        server_instance_id: None,
                        shutting_down: Rc::default(),
                    },
                    Rc::new(NoAuthentication),
                )
                .with_activity_tracker(tracker);
                let request = Request::builder()
                    .method(Method::HEAD)
                    .uri("/mounted/shared/synthetic-token?q=synthetic-secret")
                    .header("host", "localhost")
                    .body(RequestBody::new(
                        http_body_util::Full::new(Bytes::new()),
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
