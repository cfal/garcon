//! The controller's account-private CLI HTTP listener.

use std::{cell::Cell, convert::Infallible, error::Error, path::Path, rc::Rc, time::Duration};

use bytes::Bytes;
use garcon_contract::{cli_endpoint::CliEndpointContext, server_runtime::CliContext};
use garcon_ipc::{Endpoint, Listener, RuntimeKind, ServerStream};
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::{cli_instance_mismatch, shutting_down},
    http_route_types::RouteResponse,
};

const CONNECTION_LIMIT: usize = 32;
const HEADER_DEADLINE: Duration = Duration::from_secs(10);
const CONTEXT_DEADLINE: Duration = Duration::from_secs(30);

pub use garcon_ipc::Error as CloseError;

pub struct CliListener {
    listener: Listener,
    context: Rc<Context>,
}

struct Context {
    body: Bytes,
    server_instance_id: String,
    quiescing: Rc<Cell<bool>>,
}

impl CliListener {
    /// Called while the controller holds its config root lease.
    pub async fn bind(
        root: &Path,
        controller: CliContext,
        quiescing: Rc<Cell<bool>>,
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
                quiescing,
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
                            connections.spawn_local(serve_context(stream, self.context.clone()));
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
        self.close().await
    }

    pub async fn close(self) -> Result<(), CloseError> {
        self.listener.close().await
    }
}

async fn serve_context(stream: ServerStream, context: Rc<Context>) {
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_DEADLINE)
        .max_buf_size(16 * 1024)
        .max_headers(198)
        .keep_alive(false)
        .serve_connection(
            TokioIo::new(stream),
            service_fn(move |request| {
                std::future::ready(Ok::<_, Infallible>(context.respond(&request)))
            }),
        );
    let _ = timeout(CONTEXT_DEADLINE, connection).await;
}

impl Context {
    fn respond(&self, request: &Request<Incoming>) -> Response<Full<Bytes>> {
        let response = if self.quiescing.get() {
            shutting_down()
        } else if request.headers().contains_key(header::ORIGIN) {
            empty(StatusCode::FORBIDDEN)
        } else if request.method() != Method::GET || request.uri().path() != "/api/v1/cli/context" {
            empty(StatusCode::NOT_FOUND)
        } else if request.body().size_hint().exact() != Some(0) {
            empty(StatusCode::BAD_REQUEST)
        } else if let Some(mismatch) =
            cli_instance_mismatch(request, Some(&self.server_instance_id))
        {
            mismatch
        } else {
            let mut response = Response::new(Some(self.body.clone()));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json;charset=utf-8"),
            );
            response
        };
        let mut response = response.map(|body| Full::new(body.unwrap_or_default()));
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
    }
}

fn empty(status: StatusCode) -> RouteResponse {
    let mut response = Response::new(None);
    *response.status_mut() = status;
    response
}
