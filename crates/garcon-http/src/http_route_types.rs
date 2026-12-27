use std::error::Error;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use garcon_base::{
    event_loop::spawn_started,
    panic_containment::{contain_future, test_fault},
};
use garcon_execution::execution_errors::server_shutting_down_error;
use garcon_interface::domain_error::DomainError;
use http::{HeaderMap, Response};
use tokio_util::task::{TaskTracker, task_tracker::TaskTrackerToken};
use url::Url;

use crate::{
    asset_cache::CachedAsset,
    file_response::FileResponseBody,
    listener::{HttpRequest, log_route_panic},
    route_request::{ForwardedCall, RouteRequest},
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteIngress {
    Browser,
    PrivateCli,
    Delegated,
}

pub struct HttpRouteContext {
    pub principal: Option<ServerPrincipal>,
    ingress: RouteIngress,
    peer: Option<SocketAddr>,
    assert_executor_authority: Option<garcon_interface::domain_error::AssertAuthority>,
    cli_permissions: Option<garcon_contract::script_permissions::EffectiveCliPermissions>,
    pub(crate) page_guard: Rc<std::cell::OnceCell<garcon_interface::domain_error::AssertAuthority>>,
    workspace_writes: Option<WorkspaceWriteFence>,
}

impl HttpRouteContext {
    pub fn new(principal: Option<ServerPrincipal>, peer: SocketAddr) -> Self {
        Self {
            principal,
            ingress: RouteIngress::Browser,
            peer: Some(peer),
            assert_executor_authority: None,
            cli_permissions: None,
            page_guard: Rc::default(),
            workspace_writes: None,
        }
    }

    pub fn delegated(
        executor_id: String,
        assert_current: impl Fn() -> Result<(), DomainError> + 'static,
    ) -> Self {
        Self {
            principal: Some(ServerPrincipal::Executor {
                key: executor_id.clone(),
                executor_id,
            }),
            ingress: RouteIngress::Delegated,
            peer: None,
            assert_executor_authority: Some(Rc::new(assert_current)),
            cli_permissions: None,
            page_guard: Rc::default(),
            workspace_writes: None,
        }
    }

    pub(crate) fn private_cli(writes: Option<WorkspaceWriteFence>) -> Self {
        Self {
            principal: Some(ServerPrincipal::Local),
            ingress: RouteIngress::PrivateCli,
            peer: None,
            assert_executor_authority: None,
            cli_permissions: None,
            page_guard: Rc::default(),
            workspace_writes: writes,
        }
    }

    pub fn browser_principal(&self) -> Option<&ServerPrincipal> {
        match (self.ingress, &self.principal) {
            (
                RouteIngress::Browser,
                Some(principal @ (ServerPrincipal::Local | ServerPrincipal::Authenticated { .. })),
            ) => Some(principal),
            _ => None,
        }
    }

    pub fn is_cli(&self) -> bool {
        self.ingress != RouteIngress::Browser
    }

    pub fn transcript_presentation_audience(
        &self,
    ) -> garcon_ledger::presentation::PresentationAudience {
        if self.browser_principal().is_some() {
            garcon_ledger::presentation::PresentationAudience::InteractiveBrowser
        } else {
            garcon_ledger::presentation::PresentationAudience::Redacted
        }
    }

    pub(crate) fn peer_ip(&self) -> Option<IpAddr> {
        self.peer.map(|peer| peer.ip())
    }

    pub(crate) fn is_forwarded_cli(&self) -> bool {
        self.ingress == RouteIngress::Delegated
    }

    pub(crate) fn cli_has_workspace_read(&self) -> bool {
        use garcon_contract::script_permissions::{CliPermissionKey, CliTargetScope};
        self.cli_permissions.as_ref().is_some_and(|permissions| {
            permissions.scope == CliTargetScope::AllExecutors
                && permissions.allows(CliPermissionKey::WorkspaceRead)
        })
    }

    pub(crate) fn forwarded_cli_origin(&self) -> Option<&str> {
        match &self.principal {
            Some(ServerPrincipal::Executor { executor_id, .. }) if self.is_forwarded_cli() => {
                Some(executor_id)
            }
            _ => None,
        }
    }

    pub fn assert_current(&self) -> Result<(), DomainError> {
        self.assert_executor_authority
            .as_ref()
            .map_or(Ok(()), |assert| assert())
    }

    pub(crate) fn executor_authority(
        &self,
    ) -> Option<garcon_interface::domain_error::AssertAuthority> {
        self.assert_executor_authority.clone()
    }

    pub(crate) fn with_cli_permissions(
        mut self,
        permissions: garcon_contract::script_permissions::EffectiveCliPermissions,
    ) -> Self {
        self.cli_permissions = Some(permissions);
        self
    }

    pub(crate) fn chat_read_access(&self) -> garcon_chats::workspace_reads::ChatListAccess<'_> {
        use garcon_contract::script_permissions::CliTargetScope;
        let mut access = self.chat_list_access();
        if self
            .cli_permissions
            .as_ref()
            .is_some_and(|permissions| permissions.scope == CliTargetScope::AllExecutors)
        {
            access.executor_id = None;
        }
        access
    }

    pub(crate) fn chat_list_access(&self) -> garcon_chats::workspace_reads::ChatListAccess<'_> {
        use garcon_contract::script_permissions::CliPermissionKey;
        match (&self.principal, &self.cli_permissions) {
            (Some(ServerPrincipal::Executor { executor_id, .. }), Some(permissions)) => {
                garcon_chats::workspace_reads::ChatListAccess {
                    executor_id: (!self.cli_has_workspace_read()).then_some(executor_id.as_str()),
                    transcript_previews: permissions.allows(CliPermissionKey::Transcripts),
                }
            }
            _ => garcon_chats::workspace_reads::ChatListAccess {
                executor_id: None,
                transcript_previews: true,
            },
        }
    }

    pub(crate) fn bind_page<'a>(
        &self,
        registry: &Rc<garcon_chats::store::ChatRegistry>,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<(), DomainError> {
        let Some(executor) = self.chat_list_access().executor_id else {
            return Ok(());
        };
        let executor = executor.to_owned();
        let registry = registry.clone();
        let mut targets = Vec::new();
        for id in ids {
            let owner = registry
                .chat_ownership(id, &executor)
                .ok_or_else(crate::controller_cli_routes::scope_denied)?;
            targets.push((id.to_owned(), owner));
        }
        self.page_guard
            .set(Rc::new(move || {
                if targets.iter().all(|(id, owner)| {
                    registry.chat_ownership(id, &executor).as_ref() == Some(owner)
                }) {
                    Ok(())
                } else {
                    Err(crate::controller_cli_routes::scope_denied())
                }
            }))
            .map_err(|_| crate::controller_cli_routes::scope_denied())
    }

    pub(crate) fn with_workspace_writes(mut self, writes: Option<WorkspaceWriteFence>) -> Self {
        self.workspace_writes = writes;
        self
    }

    pub(crate) fn assert_workspace_write(&self) -> Result<(), DomainError> {
        self.workspace_writes
            .as_ref()
            .map_or(Ok(()), WorkspaceWriteFence::check)
    }

    pub(crate) fn track_workspace_write(&self) -> Result<Option<TaskTrackerToken>, DomainError> {
        self.workspace_writes
            .as_ref()
            .map(|writes| writes.try_begin(TaskTracker::token))
            .transpose()
    }

    pub(crate) async fn workspace_write<T: 'static>(
        &self,
        work: impl Future<Output = Result<T, Box<dyn Error>>> + 'static,
    ) -> Result<T, Box<dyn Error>> {
        let Some(admission) = self.track_workspace_write()? else {
            return work.await;
        };
        spawn_started(async move {
            let _admission = admission;
            own_detached_route("http.workspace_write", work).await
        })
        .await?
    }
}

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

pub(crate) async fn own_detached_route<T>(
    site: &'static str,
    work: impl Future<Output = Result<T, Box<dyn Error>>>,
) -> Result<T, Box<dyn Error>> {
    own_detached(site, work)
        .await
        .unwrap_or_else(|failure| Err(failure.into()))
}

#[derive(Debug, thiserror::Error)]
#[error("Internal server error")]
pub(crate) struct LoggedRouteFailure;

#[derive(Clone, Default)]
pub struct WorkspaceWriteFence(Arc<Mutex<TaskTracker>>);

impl WorkspaceWriteFence {
    pub(crate) fn check(&self) -> Result<(), DomainError> {
        Self::check_open(&self.lock())
    }

    fn try_begin(
        &self,
        register: impl FnOnce(&TaskTracker) -> TaskTrackerToken,
    ) -> Result<TaskTrackerToken, DomainError> {
        let tracker = self.lock();
        Self::check_open(&tracker)?;
        Ok(register(&tracker))
    }

    pub fn close(&self) {
        self.lock().close();
    }

    pub async fn wait(&self) {
        let tracker = self.lock().clone();
        tracker.wait().await;
    }

    fn check_open(tracker: &TaskTracker) -> Result<(), DomainError> {
        if tracker.is_closed() {
            Err(server_shutting_down_error())
        } else {
            Ok(())
        }
    }

    fn lock(&self) -> MutexGuard<'_, TaskTracker> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub type RouteResponse = Response<Option<Bytes>>;
pub type RouteResult = Result<RouteResponse, Box<dyn Error>>;
pub type FileRouteResult = Result<Response<RouteBody>, Box<dyn Error>>;
pub type RouteFuture<'a, Output> = Pin<Box<dyn Future<Output = Output> + 'a>>;
type HttpRouteHandler =
    Rc<dyn Fn(HttpRequest, Url, HttpRouteContext) -> RouteFuture<'static, FileRouteResult>>;
pub(crate) type SharedRouteHandler =
    Rc<dyn Fn(RouteRequest, HttpRouteContext) -> RouteFuture<'static, RouteResult>>;

#[derive(Clone)]
enum RouteHandler {
    Http(HttpRouteHandler),
    Shared(SharedRouteHandler),
}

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

impl RouteMetadata {
    pub fn sensitive() -> Self {
        Self {
            no_store: true,
            response_headers: HeaderMap::from_iter([(
                http::header::CACHE_CONTROL,
                http::HeaderValue::from_static("no-store"),
            )]),
            ..Default::default()
        }
    }
}

#[derive(Clone)]
pub struct Route {
    pub metadata: RouteMetadata,
    handler: RouteHandler,
}

impl Route {
    pub fn handle(
        &self,
        request: HttpRequest,
        url: Url,
        context: HttpRouteContext,
    ) -> RouteFuture<'static, FileRouteResult> {
        match &self.handler {
            RouteHandler::Http(handler) => handler(request, url, context),
            RouteHandler::Shared(handler) => {
                let reply = handler(RouteRequest::http(request, url), context);
                Box::pin(async move { reply.await.map(|reply| reply.map(RouteBody::Buffered)) })
            }
        }
    }

    pub(crate) fn shared_handler(&self) -> Option<&SharedRouteHandler> {
        match &self.handler {
            RouteHandler::Shared(handler) => Some(handler),
            RouteHandler::Http(_) => None,
        }
    }

    pub(crate) fn handle_forwarded(
        &self,
        call: ForwardedCall,
        context: HttpRouteContext,
    ) -> Option<RouteFuture<'static, RouteResult>> {
        self.shared_handler()
            .map(|handler| handler(RouteRequest::forwarded(call), context))
    }

    pub fn workspace_mutation(mut self) -> Self {
        self.metadata.workspace_mutation = true;
        self.handler = match self.handler {
            RouteHandler::Http(handler) => {
                RouteHandler::Http(Rc::new(move |mut request, url, context| {
                    match admitted_writes(&context) {
                        Err(error) => return Box::pin(async move { Err(error.into()) }),
                        Ok(Some(fence)) => {
                            request.extensions_mut().insert(fence);
                        }
                        Ok(None) => {}
                    }
                    handler(request, url, context)
                }))
            }
            RouteHandler::Shared(handler) => {
                RouteHandler::Shared(Rc::new(move |request, context| {
                    let request = match admitted_writes(&context) {
                        Err(error) => return Box::pin(async move { Err(error.into()) }),
                        Ok(Some(fence)) => request.with_workspace_writes(fence),
                        Ok(None) => request,
                    };
                    handler(request, context)
                }))
            }
        };
        self
    }

    pub fn shared<F, R>(metadata: RouteMetadata, handler: F) -> Self
    where
        F: Fn(RouteRequest, HttpRouteContext) -> R + 'static,
        R: Future<Output = RouteResult> + 'static,
    {
        Self {
            metadata,
            handler: RouteHandler::Shared(Rc::new(move |request, context| {
                Box::pin(handler(request, context))
            })),
        }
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
            handler: RouteHandler::Http(Rc::new(move |request, url, context| {
                Box::pin(handler(request, url, context))
            })),
        }
    }
}

fn admitted_writes(context: &HttpRouteContext) -> Result<Option<WorkspaceWriteFence>, DomainError> {
    context
        .workspace_writes
        .as_ref()
        .map(|fence| fence.check().map(|()| fence.clone()))
        .transpose()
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
    use std::sync::{TryLockError, mpsc};
    use std::thread;
    use std::time::Duration;

    use garcon_base::log::create_logger;
    use garcon_contract::error_codes::ErrorCode;
    use tokio::{sync::oneshot, time::timeout};

    use super::*;
    use crate::{
        http_route::unhandled_route_error, listener::panic_child, route_error::RouteError,
    };

    async fn panicking_write(
        message: &'static str,
        release: impl Future<Output = ()>,
    ) -> Result<(), Box<dyn Error>> {
        release.await;
        panic!("{message}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn close_cannot_drain_between_write_check_and_registration() {
        const LIMIT: Duration = Duration::from_secs(5);
        let writes = WorkspaceWriteFence::default();
        let (checked, at_check) = oneshot::channel();
        let (register, resume) = mpsc::channel();
        let admitting = tokio::spawn({
            let writes = writes.clone();
            async move {
                writes
                    .try_begin(|tracker| {
                        checked.send(thread::current().id()).unwrap();
                        resume.recv_timeout(LIMIT).unwrap();
                        tracker.token()
                    })
                    .unwrap()
            }
        });
        let admission_thread = timeout(LIMIT, at_check).await.unwrap().unwrap();

        let (raced, race) = oneshot::channel();
        let closing = tokio::spawn({
            let writes = writes.clone();
            async move {
                assert_ne!(thread::current().id(), admission_thread);
                let exposed = !matches!(writes.0.try_lock(), Err(TryLockError::WouldBlock));
                if exposed {
                    writes.close();
                    writes.wait().await;
                }
                raced.send(exposed).unwrap();
                if !exposed {
                    writes.close();
                }
            }
        });
        let exposed = timeout(LIMIT, race).await.unwrap().unwrap();
        register.send(()).unwrap();
        let admission = timeout(LIMIT, admitting).await.unwrap().unwrap();
        timeout(LIMIT, closing).await.unwrap().unwrap();
        assert!(!exposed, "shutdown drained before an open write registered");

        let mut drain = std::pin::pin!(writes.wait());
        assert!(futures::poll!(&mut drain).is_pending());
        let error = writes
            .try_begin(|_| panic!("a closed gate cannot register"))
            .expect_err("new admissions must be refused");
        assert_eq!(error.code, ErrorCode::SERVER_SHUTTING_DOWN);
        assert_eq!(error.status, 503);
        assert!(error.retryable);
        drop(admission);
        timeout(LIMIT, drain).await.unwrap();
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
            let writes = WorkspaceWriteFence::default();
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
                unhandled_route_error(&create_logger("lib:http-route"), failure.as_ref()),
                RouteError::reported(failure).into_response().unwrap(),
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
            HttpRouteContext::delegated("executor-fixture".into(), || Ok(())),
        ] {
            let writes = WorkspaceWriteFence::default();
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
                .body(crate::listener::RequestBody::new(
                    crate::test_bodies::LateBody::new(Bytes::from_static(b"{}")),
                    Default::default(),
                ))
                .unwrap();
            let mut reply = route.handle(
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
        let writes = WorkspaceWriteFence::default();
        let mutated = Rc::new(Cell::new(false));
        let route = shared_body_mutation(Rc::default(), mutated.clone());
        writes.close();
        let Some(reply) = route.handle_forwarded(
            forwarded_call(),
            HttpRouteContext::delegated("executor-fixture".into(), || Ok(()))
                .with_workspace_writes(Some(writes.clone())),
        ) else {
            panic!("a shared route answers forwarded calls itself");
        };
        let error = reply
            .await
            .expect_err("a forwarded write behind a closed fence must be refused");
        let error = error.downcast_ref::<DomainError>().unwrap();
        assert_eq!(
            (error.code, error.status),
            (ErrorCode::SERVER_SHUTTING_DOWN, 503)
        );
        assert!(!mutated.get());
    }

    fn forwarded_call() -> ForwardedCall {
        ForwardedCall {
            path: "/api/v1/synthetic".into(),
            query: Vec::new(),
            body: garcon_js::json::Opaque::from_value(serde_json::json!({})),
            signal: Default::default(),
        }
    }

    fn shared_body_mutation(started: Rc<Cell<bool>>, mutated: Rc<Cell<bool>>) -> Route {
        Route::shared(Default::default(), move |mut request, _| {
            let (started, mutated) = (started.clone(), mutated.clone());
            async move {
                started.set(true);
                request.read_json_body().await?;
                mutated.set(true);
                Ok(Response::new(None))
            }
        })
        .workspace_mutation()
    }

    #[tokio::test]
    async fn shared_workspace_mutations_check_the_fence_before_the_handler_and_after_the_read() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let url = Url::parse("http://localhost/api/v1/synthetic").unwrap();
        for (forwarded, closed_before_dispatch) in [(false, true), (true, true), (false, false)] {
            let leg = format!("forwarded {forwarded}, closed early {closed_before_dispatch}");
            let writes = WorkspaceWriteFence::default();
            let started = Rc::new(Cell::new(false));
            let mutated = Rc::new(Cell::new(false));
            let route = shared_body_mutation(started.clone(), mutated.clone());
            if closed_before_dispatch {
                writes.close();
            }
            let mut reply: RouteFuture<'static, Result<(), Box<dyn Error>>> = if forwarded {
                let context = HttpRouteContext::delegated("executor-fixture".into(), || Ok(()))
                    .with_workspace_writes(Some(writes.clone()));
                let Some(reply) = route.handle_forwarded(forwarded_call(), context) else {
                    panic!("a shared route answers forwarded calls itself");
                };
                Box::pin(async move { reply.await.map(|_| ()) })
            } else {
                let request = http::Request::post(url.as_str())
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(crate::listener::RequestBody::new(
                        crate::test_bodies::LateBody::new(Bytes::from_static(b"{}")),
                        Default::default(),
                    ))
                    .unwrap();
                let context = HttpRouteContext::new(Some(ServerPrincipal::Local), peer)
                    .with_workspace_writes(Some(writes.clone()));
                let reply = route.handle(request, url.clone(), context);
                Box::pin(async move { reply.await.map(|_| ()) })
            };
            if !closed_before_dispatch {
                assert!(futures::poll!(&mut reply).is_pending(), "{leg}");
                assert!(started.get(), "{leg}");
                writes.close();
            }
            let error = reply
                .await
                .expect_err("a closed fence must refuse the write");
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::SERVER_SHUTTING_DOWN,
                "{leg}"
            );
            assert_eq!(started.get(), !closed_before_dispatch, "{leg}");
            assert!(!mutated.get(), "{leg}");
        }
    }

    #[test]
    fn only_shared_routes_answer_forwarded_calls() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let http_only = Route::new(Default::default(), |_, _, _| async {
            Ok(Response::new(None))
        });
        assert!(http_only.shared_handler().is_none());
        assert!(
            http_only
                .handle_forwarded(
                    forwarded_call(),
                    HttpRouteContext::delegated("executor-fixture".into(), || Ok(())),
                )
                .is_none()
        );
        let shared = shared_body_mutation(Rc::default(), Rc::default());
        assert!(shared.shared_handler().is_some());
        assert!(
            shared
                .handle_forwarded(
                    forwarded_call(),
                    HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
                )
                .is_some()
        );
    }

    #[test]
    fn rechecks_the_captured_executor_lease_without_reauthenticating_http() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let current = Rc::new(Cell::new(true));
        let context = HttpRouteContext::delegated("executor-fixture".into(), {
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
        assert_eq!(context.peer_ip(), None);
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

    #[test]
    fn grants_browser_authority_only_to_browser_ingress_principals() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let authenticated = ServerPrincipal::Authenticated {
            owner_key: "owner-a".into(),
            username: "user-a".into(),
            expires_at_ms: 1,
            credential_revision: 1,
            session_id: "session-a".into(),
        };
        assert_eq!(
            HttpRouteContext::new(Some(ServerPrincipal::Local), peer).browser_principal(),
            Some(&ServerPrincipal::Local)
        );
        assert_eq!(
            HttpRouteContext::new(Some(authenticated.clone()), peer).browser_principal(),
            Some(&authenticated)
        );
        assert_eq!(HttpRouteContext::new(None, peer).browser_principal(), None);
        assert_eq!(
            HttpRouteContext::private_cli(None).browser_principal(),
            None
        );
        assert_eq!(
            HttpRouteContext::delegated("executor-fixture".into(), || Ok(())).browser_principal(),
            None
        );
        assert_eq!(
            HttpRouteContext::new(
                Some(ServerPrincipal::Executor {
                    key: "executor-fixture".into(),
                    executor_id: "executor-fixture".into(),
                }),
                peer,
            )
            .browser_principal(),
            None
        );
    }

    #[test]
    fn grants_interactive_transcript_presentation_only_to_browser_principals() {
        use garcon_ledger::presentation::PresentationAudience;
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let authenticated = ServerPrincipal::Authenticated {
            owner_key: "owner-a".into(),
            username: "user-a".into(),
            expires_at_ms: 1,
            credential_revision: 1,
            session_id: "session-a".into(),
        };
        for context in [
            HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
            HttpRouteContext::new(Some(authenticated), peer),
        ] {
            assert_eq!(
                context.transcript_presentation_audience(),
                PresentationAudience::InteractiveBrowser
            );
        }
        for context in [
            HttpRouteContext::new(None, peer),
            HttpRouteContext::new(
                Some(ServerPrincipal::Executor {
                    key: "executor-fixture".into(),
                    executor_id: "executor-fixture".into(),
                }),
                peer,
            ),
            HttpRouteContext::private_cli(None),
            HttpRouteContext::delegated("executor-fixture".into(), || Ok(())),
        ] {
            assert_eq!(
                context.transcript_presentation_audience(),
                PresentationAudience::Redacted
            );
        }
    }
}
