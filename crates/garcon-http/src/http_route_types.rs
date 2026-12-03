//! Native routes return buffered JSON or a demand-driven file body.

use std::error::Error;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::rc::Rc;

use bytes::Bytes;
use garcon_base::{
    domain_error::DomainError,
    event_loop::spawn_started,
    panic_containment::{contain_future, test_fault},
};
use garcon_execution::execution_errors::server_shutting_down_error;
use http::{HeaderMap, Response};
use tokio_util::task::TaskTracker;
use url::Url;

use crate::{
    asset_cache::CachedAsset,
    file_response::FileResponseBody,
    listener::{HttpRequest, log_route_panic},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPrincipal {
    Local,
    Authenticated {
        owner_key: String,
        username: String,
        expires_at_ms: u64,
        credential_revision: u64,
        session_id: String,
    },
    Executor {
        key: String,
        executor_id: String,
    },
}

pub struct HttpRouteContext {
    pub principal: Option<ServerPrincipal>,
    peer: Option<SocketAddr>,
    assert_executor_authority: Option<Box<dyn Fn() -> Result<(), DomainError>>>,
    workspace_writes: Option<TaskTracker>,
}

impl HttpRouteContext {
    pub fn new(principal: Option<ServerPrincipal>, peer: SocketAddr) -> Self {
        Self {
            principal,
            peer: Some(peer),
            assert_executor_authority: None,
            workspace_writes: None,
        }
    }

    pub fn delegated(
        executor_id: String,
        peer: SocketAddr,
        assert_current: impl Fn() -> Result<(), DomainError> + 'static,
    ) -> Self {
        Self {
            principal: Some(ServerPrincipal::Executor {
                key: executor_id.clone(),
                executor_id,
            }),
            peer: Some(peer),
            assert_executor_authority: Some(Box::new(assert_current)),
            workspace_writes: None,
        }
    }

    pub(crate) fn private_cli(writes: Option<TaskTracker>) -> Self {
        Self {
            principal: Some(ServerPrincipal::Local),
            peer: None,
            assert_executor_authority: None,
            workspace_writes: writes,
        }
    }

    pub(crate) fn peer_ip(&self) -> Option<IpAddr> {
        self.peer.map(|peer| peer.ip())
    }

    /// Rechecks delegated authority at admission or publication. Direct HTTP has no link lease.
    pub fn assert_current(&self) -> Result<(), DomainError> {
        self.assert_executor_authority
            .as_ref()
            .map_or(Ok(()), |assert| assert())
    }

    pub(crate) fn with_workspace_writes(mut self, writes: Option<TaskTracker>) -> Self {
        self.workspace_writes = writes;
        self
    }

    pub(crate) fn assert_workspace_write(&self) -> Result<(), DomainError> {
        self.workspace_writes
            .as_ref()
            .map_or(Ok(()), |writes| WorkspaceWriteFence(writes.clone()).check())
    }

    /// Admits persistent work after reading the request. Disconnecting the requester
    /// does not cancel its write or release the workspace lease under it.
    pub(crate) async fn workspace_write<T: 'static>(
        &self,
        work: impl Future<Output = Result<T, Box<dyn Error>>> + 'static,
    ) -> Result<T, Box<dyn Error>> {
        let Some(writes) = &self.workspace_writes else {
            return work.await;
        };
        WorkspaceWriteFence(writes.clone()).check()?;
        spawn_started(writes.track_future(own_detached_route("http.workspace_write", work))).await?
    }
}

/// Contains work that outlives a requester that disconnects. A panic is logged
/// here once, whether or not the requester still waits, and reaches a waiting
/// requester as an already-logged failure.
pub(crate) async fn own_detached<F: Future>(
    site: &'static str,
    work: F,
) -> Result<F::Output, LoggedRouteFailure> {
    contain_future(site, async move {
        test_fault::maybe_panic(site);
        work.await
    })
    .await
    .map_err(|report| {
        log_route_panic(&report);
        LoggedRouteFailure
    })
}

/// [`own_detached`] for route work, whose errors then include an already-logged failure.
pub(crate) async fn own_detached_route<T>(
    site: &'static str,
    work: impl Future<Output = Result<T, Box<dyn Error>>>,
) -> Result<T, Box<dyn Error>> {
    own_detached(site, work)
        .await
        .unwrap_or_else(|failure| Err(failure.into()))
}

/// A route failure its owner already logged; renderers answer the ordinary
/// internal error without logging it again.
#[derive(Debug, thiserror::Error)]
#[error("Internal server error")]
pub(crate) struct LoggedRouteFailure;

#[derive(Clone)]
pub(crate) struct WorkspaceWriteFence(TaskTracker);

impl WorkspaceWriteFence {
    pub(crate) fn check(&self) -> Result<(), DomainError> {
        if self.0.is_closed() {
            return Err(server_shutting_down_error());
        }
        Ok(())
    }
}

pub type RouteResponse = Response<Option<Bytes>>;
pub type RouteResult = Result<RouteResponse, Box<dyn Error>>;
pub type FileRouteResult = Result<Response<RouteBody>, Box<dyn Error>>;
pub type RouteFuture<'a, Output> = Pin<Box<dyn Future<Output = Output> + 'a>>;
pub type RouteHandler =
    Rc<dyn Fn(HttpRequest, Url, HttpRouteContext) -> RouteFuture<'static, FileRouteResult>>;

pub enum RouteBody {
    Buffered(Option<Bytes>),
    Cached(Bytes, CachedAsset),
    File(FileResponseBody),
}

#[derive(Default, Clone)]
pub struct RouteMetadata {
    pub no_auth: bool,
    pub no_store: bool,
    pub response_headers: HeaderMap,
    pub workspace_mutation: bool,
}

#[derive(Clone)]
pub struct Route {
    pub metadata: RouteMetadata,
    pub handler: RouteHandler,
}

impl Route {
    /// Uses the same admission fence for direct and delegated workspace writes.
    /// JSON body readers recheck it after decoding an already-admitted request.
    pub fn workspace_mutation(mut self) -> Self {
        self.metadata.workspace_mutation = true;
        let handler = self.handler;
        self.handler = Rc::new(move |mut request, url, context| {
            if let Some(writes) = &context.workspace_writes {
                let fence = WorkspaceWriteFence(writes.clone());
                if let Err(error) = fence.check() {
                    return Box::pin(async move { Err(error.into()) });
                }
                request.extensions_mut().insert(fence);
            }
            handler(request, url, context)
        });
        self
    }

    pub fn new<F, R>(metadata: RouteMetadata, handler: F) -> Self
    where
        F: Fn(HttpRequest, Url, HttpRouteContext) -> R + 'static,
        R: Future<Output = RouteResult> + 'static,
    {
        Self::with_file_body(metadata, move |request, url, context| {
            let result = handler(request, url, context);
            async move { result.await.map(|reply| reply.map(RouteBody::Buffered)) }
        })
    }

    pub fn with_file_body<F, R>(metadata: RouteMetadata, handler: F) -> Self
    where
        F: Fn(HttpRequest, Url, HttpRouteContext) -> R + 'static,
        R: Future<Output = FileRouteResult> + 'static,
    {
        Self {
            metadata,
            handler: Rc::new(move |request, url, context| Box::pin(handler(request, url, context))),
        }
    }
}

pub trait AuthenticateHttpRequest {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>>;
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use garcon_base::log::create_logger;
    use garcon_contract::error_codes::ErrorCode;

    use super::*;
    use crate::{
        http_route::unhandled_route_error, json_route::unknown_error_response,
        listener::panic_child,
    };

    async fn panicking_write(
        message: &'static str,
        release: impl Future<Output = ()>,
    ) -> Result<(), Box<dyn Error>> {
        release.await;
        panic!("{message}");
    }

    #[test]
    fn write_owner_logs_a_panic_once_with_or_without_its_requester() {
        if let Some(stderr) = panic_child::stderr_of(
            "http_route_types::tests::write_owner_logs_a_panic_once_with_or_without_its_requester",
        ) {
            for message in ["awaited write panic", "abandoned write panic"] {
                let logged = panic_child::report(
                    "[lib:http-route] Unhandled route error",
                    &format!("http.workspace_write panicked: {message}"),
                );
                assert_eq!(stderr.matches(&logged).count(), 1, "{stderr}");
            }
            assert_eq!(
                stderr.matches("Unhandled route error").count(),
                2,
                "{stderr}"
            );
            assert_eq!(panic_child::backtraces(&stderr), 2, "{stderr}");
            assert!(!stderr.contains("[panic]"), "{stderr}");
            return;
        }
        panic_child::run_local(async {
            let peer = SocketAddr::from(([127, 0, 0, 1], 0));
            let writes = TaskTracker::new();
            let context = || {
                HttpRouteContext::new(Some(ServerPrincipal::Local), peer)
                    .with_workspace_writes(Some(writes.clone()))
            };
            let envelope = serde_json::json!({
                "success": false,
                "error": "Internal server error",
                "errorCode": "INTERNAL_ERROR",
                "retryable": true,
            });

            let failure = context()
                .workspace_write(panicking_write(
                    "awaited write panic",
                    tokio::task::yield_now(),
                ))
                .await
                .unwrap_err();
            assert!(failure.is::<LoggedRouteFailure>());
            for reply in [
                unknown_error_response(failure.as_ref()).unwrap(),
                unhandled_route_error(&create_logger("lib:http-route"), failure.as_ref()),
            ] {
                assert_eq!(reply.status(), http::StatusCode::INTERNAL_SERVER_ERROR);
                let body: serde_json::Value =
                    garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap();
                assert_eq!(body, envelope);
            }

            let (release, released) = tokio::sync::oneshot::channel();
            let abandoned = context();
            let mut request = Box::pin(abandoned.workspace_write(panicking_write(
                "abandoned write panic",
                async {
                    let _ = released.await;
                },
            )));
            assert!(futures::poll!(&mut request).is_pending());
            drop(request);
            release.send(()).unwrap();
            let next = context()
                .workspace_write(async { Ok::<_, Box<dyn Error>>(7) })
                .await;
            assert_eq!(next.unwrap(), 7);
            writes.close();
            tokio::time::timeout(Duration::from_secs(3), writes.wait())
                .await
                .expect("the abandoned write settles");
        });
    }

    #[tokio::test]
    async fn decoded_direct_and_delegated_writes_share_the_same_fence() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        for context in [
            HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
            HttpRouteContext::delegated("executor-fixture".into(), peer, || Ok(())),
        ] {
            let writes = TaskTracker::new();
            let mutated = Rc::new(Cell::new(false));
            let route = Route::new(Default::default(), {
                let mutated = mutated.clone();
                move |request, _, _| {
                    let mutated = mutated.clone();
                    async move {
                        crate::json_route::read_json_body(request).await?;
                        mutated.set(true);
                        Ok(Response::new(None))
                    }
                }
            })
            .workspace_mutation();
            let url = Url::parse("http://localhost/api/v1/synthetic").unwrap();
            let request = http::Request::post(url.as_str())
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(crate::listener::RequestBody::deferred(
                    Bytes::from_static(b"{}"),
                    Default::default(),
                ))
                .unwrap();
            let mut reply = (route.handler)(
                request,
                url,
                context.with_workspace_writes(Some(writes.clone())),
            );
            assert!(futures::poll!(&mut reply).is_pending());
            writes.close();
            let error = reply.await.err().expect("late write must be refused");
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::SERVER_SHUTTING_DOWN,
            );
            assert!(!mutated.get());
        }
    }

    #[test]
    fn rechecks_the_captured_executor_lease_without_reauthenticating_http() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let current = Rc::new(Cell::new(true));
        let context = HttpRouteContext::delegated("executor-fixture".into(), peer, {
            let current = current.clone();
            move || {
                if current.get() {
                    Ok(())
                } else {
                    Err(DomainError::new(
                        ErrorCode::CLI_ACCESS_DENIED,
                        "revoked",
                        403,
                        false,
                    ))
                }
            }
        });
        assert_eq!(
            context.principal,
            Some(ServerPrincipal::Executor {
                key: "executor-fixture".into(),
                executor_id: "executor-fixture".into(),
            })
        );
        assert!(context.assert_current().is_ok());
        current.set(false);
        assert_eq!(
            context.assert_current().unwrap_err().code,
            ErrorCode::CLI_ACCESS_DENIED
        );
        assert!(
            HttpRouteContext::new(Some(ServerPrincipal::Local), peer)
                .assert_current()
                .is_ok()
        );
    }
}
