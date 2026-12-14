use std::{cell::Cell, error::Error, path::Path, rc::Rc, time::Duration};

use bytes::Bytes;
use garcon_base::{event_loop_stalls::ActivityTracker, panic_containment::contain_future};
use garcon_contract::{
    cli_endpoint::CliEndpointContext,
    server_runtime::{CLI_SERVER_INSTANCE_HEADER, CliContext},
};
use garcon_ipc::{Endpoint, Listener, RuntimeKind};
use http::{Method, Response, StatusCode, header};
use hyper::body::Body;
use tokio::{task::JoinSet, time::sleep};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    controller_cli_routes::HttpControllerCliRoutes,
    http_route::into_http,
    http_route_types::RouteResponse,
    listener::{
        HttpRequest, HttpResponse, contain_http_connection, log_route_panic, serve_private_cli,
    },
    route_error::{cli_controller_changed, internal_server_error, shutting_down},
};

const CONNECTION_LIMIT: usize = 32;
const CONTEXT_PATH: &str = "/api/v1/cli/context";

pub use garcon_ipc::Error as CloseError;

pub struct CliListenerOptions {
    pub web_origin: Url,
    pub body_limit: usize,
    pub idle_timeout: Duration,
    pub quiescing: Rc<Cell<bool>>,
    pub routes: Rc<HttpControllerCliRoutes>,
    pub activities: Rc<ActivityTracker>,
}

pub struct CliListener {
    listener: Listener,
    context: Rc<Context>,
}

struct Context {
    body: Bytes,
    server_instance_id: String,
    options: CliListenerOptions,
}

impl CliListener {
    pub async fn bind(
        root: &Path,
        controller: CliContext,
        options: CliListenerOptions,
    ) -> Result<Self, Box<dyn Error>> {
        let endpoint = Endpoint::resolve(root, RuntimeKind::Controller).await?;
        let listener = endpoint.listen().await?;
        let server_instance_id = controller.server_instance_id.clone();
        let body = serde_json::to_vec(&CliEndpointContext {
            role: RuntimeKind::Controller,
            endpoint_generation: listener.generation().to_string(),
            controller,
        })?;
        Ok(Self {
            listener,
            context: Rc::new(Context {
                body: body.into(),
                server_instance_id,
                options,
            }),
        })
    }

    pub async fn serve(mut self, stop: CancellationToken) -> Result<(), CloseError> {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                _ = connections.join_next(), if !connections.is_empty() => {}
                accepted = self.listener.accept(), if connections.len() < CONNECTION_LIMIT => {
                    match accepted {
                        Ok(stream) => {
                            let context = self.context.clone();
                            connections.spawn_local(contain_http_connection(serve_private_cli(
                                stream,
                                context.options.body_limit,
                                context.options.idle_timeout,
                                move |request| {
                                    let context = context.clone();
                                    async move { context.respond(request).await }
                                },
                            )));
                        }
                        Err(_) => tokio::select! {
                            () = stop.cancelled() => break,
                            () = sleep(Duration::from_millis(100)) => {}
                        }
                    }
                }
            }
        }
        connections.shutdown().await;
        self.listener.close().await
    }
}

impl Context {
    async fn respond(&self, request: HttpRequest) -> HttpResponse {
        let mut response = if self.options.quiescing.get() {
            into_http(shutting_down())
        } else if request.headers().contains_key(header::ORIGIN)
            || request.headers().contains_key(header::UPGRADE)
        {
            into_http(empty(StatusCode::FORBIDDEN))
        } else if request.method() == Method::GET && request.uri().path() == CONTEXT_PATH {
            into_http(self.context(&request))
        } else if let Some(route) = self.options.routes.local_route(&request) {
            if self.matches_controller(&request) {
                let invoked = contain_future(
                    "http.cli_local_route",
                    self.options.routes.invoke_local(
                        route,
                        request,
                        &self.options.web_origin,
                        &self.options.activities,
                    ),
                );
                match invoked.await {
                    Ok(response) => response,
                    Err(report) => {
                        log_route_panic(&report);
                        into_http(internal_server_error())
                    }
                }
            } else {
                into_http(cli_controller_changed())
            }
        } else {
            into_http(empty(StatusCode::NOT_FOUND))
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
    }

    fn matches_controller(&self, request: &HttpRequest) -> bool {
        let mut supplied = request.headers().get_all(CLI_SERVER_INSTANCE_HEADER).iter();
        supplied
            .next()
            .is_some_and(|value| value.as_bytes() == self.server_instance_id.as_bytes())
            && supplied.next().is_none()
    }

    fn context(&self, request: &HttpRequest) -> RouteResponse {
        if request.headers().contains_key(CLI_SERVER_INSTANCE_HEADER)
            && !self.matches_controller(request)
        {
            cli_controller_changed()
        } else if request.body().size_hint().exact() != Some(0) {
            empty(StatusCode::BAD_REQUEST)
        } else {
            let mut response = Response::new(Some(self.body.clone()));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json;charset=utf-8"),
            );
            response
        }
    }
}

fn empty(status: StatusCode) -> RouteResponse {
    let mut response = Response::new(None);
    *response.status_mut() = status;
    response
}

#[cfg(test)]
mod tests;
