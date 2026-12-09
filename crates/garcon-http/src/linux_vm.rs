//! Linux VM sessions: a browser-hosted unkernel guest whose disk images come
//! from the controller and whose network leaves through an executor.
//!
//! See `docs/executor/linux-vm.md`.

mod assets;
mod network;
mod release;
mod sessions;

use std::path::PathBuf;
use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_base::http_error::json_error;
use garcon_contract::linux_vm::LinuxVmSession;
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::auth::service::AuthService;
use http::header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG};
use http::{Method, Response, StatusCode};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use url::Url;

use crate::compose_routes::RouteMap;
use crate::file_response::FileResponseBody;
use crate::http_route::{route_error, shutting_down, text_response};
use crate::http_route_types::{
    FileRouteResult, Route, RouteBody, RouteMetadata, RouteResult, ServerPrincipal,
};
use crate::json_route::{json_response, read_json_body, unknown_error_response};
use crate::listener::{HttpRequest, HttpResponse};
use crate::ws::{InvalidUpgrade, browser_handshake};

use network::{NetworkBridge, NetworkRelay};
use release::{release, release_asset};
use sessions::LinuxVmSessions;
pub(crate) use sessions::is_session_id;

const SESSIONS_PATH: &str = "/api/v1/linux-vm/sessions";

pub struct LinuxVm {
    executors: Rc<ExecutorManager>,
    sessions: LinuxVmSessions,
    assets: assets::LinuxVmAssets,
    sockets: TaskTracker,
    shutdown: CancellationToken,
}

impl LinuxVm {
    /// `auth` is absent when the server runs without authentication; images
    /// are cached under `cache_dir`.
    pub fn new(
        executors: Rc<ExecutorManager>,
        auth: Option<Rc<AuthService>>,
        cache_dir: PathBuf,
    ) -> Rc<Self> {
        Rc::new(Self {
            executors,
            sessions: LinuxVmSessions::new(auth),
            assets: assets::LinuxVmAssets::new(cache_dir.join(release::UNKERNEL_VERSION)),
            sockets: TaskTracker::new(),
            shutdown: CancellationToken::new(),
        })
    }

    /// Closes every network socket and waits for image downloads in progress.
    pub async fn close(&self) {
        self.shutdown.cancel();
        self.sockets.close();
        self.sockets.wait().await;
        self.assets.close().await;
    }

    async fn create(&self, principal: ServerPrincipal, body: &Value) -> RouteResult {
        let Some(executor_id) = body["executorId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(route_error("executorId is required", 400.0, None, None));
        };
        let executor = self.executors.require_executor(executor_id)?;
        executor.get_network_proxy_service(None).await?;
        let session_id = self.sessions.mint(principal, executor_id.to_owned())?;
        let base = format!("{SESSIONS_PATH}/{session_id}");
        Ok(json_response(
            StatusCode::OK,
            &LinuxVmSession {
                session_id,
                executor_id: executor_id.to_owned(),
                assets_path: format!("{base}/assets/"),
                network_path: format!("{base}/network/"),
                release: release(),
            },
        )?)
    }

    async fn asset(&self, request: &HttpRequest, url: &Url) -> FileRouteResult {
        let mut segments = url
            .path()
            .strip_prefix(&format!("{SESSIONS_PATH}/"))
            .unwrap_or_default()
            .split('/');
        let (Some(session_id), Some("assets"), Some(file), None) = (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ) else {
            return Ok(missing(request.method()));
        };
        let Some(asset) = release_asset(file).filter(|_| self.sessions.get(session_id).is_some())
        else {
            return Ok(missing(request.method()));
        };
        let path = match self.assets.path(asset).await {
            Ok(path) => path,
            Err(error) => {
                let reply = json_error(
                    &*error,
                    502.0,
                    Some("LINUX_VM_IMAGE_UNAVAILABLE"),
                    Some(true),
                    None,
                )?;
                return Ok(reply.map(|body| RouteBody::Buffered(Some(body))));
            }
        };
        let file = FileResponseBody::open(&path).await?;
        // Streaming compilation needs the WebAssembly media type.
        let content_type = if asset.file.ends_with(".wasm") {
            "application/wasm"
        } else {
            "application/octet-stream"
        };
        Ok(Response::builder()
            .header(CONTENT_TYPE, content_type)
            // Range selection reads the declared length.
            .header(CONTENT_LENGTH, file.len())
            .header(CACHE_CONTROL, "private, max-age=86400, immutable")
            // The pinned digest is a strong validator for range requests.
            .header(ETAG, format!("\"{}\"", asset.sha256))
            .body(RouteBody::File(file))?)
    }

    fn remove(&self, principal: &ServerPrincipal, url: &Url) -> RouteResult {
        let session_id = url
            .path()
            .strip_prefix(&format!("{SESSIONS_PATH}/"))
            .unwrap_or_default();
        if !is_session_id(session_id) || !self.sessions.remove(session_id, principal) {
            return Ok(route_error("Linux VM session not found", 404.0, None, None));
        }
        Ok(json_response(
            StatusCode::OK,
            &serde_json::json!({ "success": true }),
        )?)
    }

    /// Accepts a Wisp socket for a live session, replacing its previous one.
    pub(crate) async fn upgrade(
        self: &Rc<Self>,
        mut request: HttpRequest,
        session_id: &str,
    ) -> RouteResult {
        let method = request.method().clone();
        if self.shutdown.is_cancelled() {
            return Ok(shutting_down());
        }
        let Some(session) = self.sessions.get(session_id) else {
            return Ok(text_response(
                &method,
                StatusCode::NOT_FOUND,
                "Linux VM session not found",
            ));
        };
        let executor = match self.executors.require_executor(&session.executor_id) {
            Ok(executor) => executor,
            Err(_) => {
                return Ok(text_response(
                    &method,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Executor is unavailable",
                ));
            }
        };
        let handshake = match browser_handshake(&request) {
            Ok(handshake) => handshake.plain(),
            Err(InvalidUpgrade::InvalidRequest | InvalidUpgrade::UnsupportedVersion) => {
                return Ok(text_response(
                    &method,
                    StatusCode::BAD_REQUEST,
                    "WebSocket upgrade failed",
                ));
            }
        };
        let cancelled = session.claim_network();
        let shutdown = self.shutdown.clone();
        let live = {
            let (vm, session_id, session) = (
                Rc::downgrade(self),
                session_id.to_owned(),
                Rc::clone(&session),
            );
            Box::new(move || {
                vm.upgrade()
                    .is_some_and(|vm| vm.sessions.is_live(&session_id, &session))
            })
        };
        let bridge = NetworkBridge {
            upgrade: hyper::upgrade::on(&mut request),
            relay: NetworkRelay {
                executor,
                cancelled: cancelled.clone(),
                live,
            },
        };
        self.sockets.spawn_local(async move {
            let stop = shutdown.cancelled();
            tokio::pin!(stop);
            let run = bridge.run();
            tokio::pin!(run);
            tokio::select! {
                () = &mut run => {}
                () = &mut stop => {
                    cancelled.cancel();
                    run.await;
                }
            }
        });
        Ok(handshake.response())
    }
}

fn missing(method: &Method) -> Response<RouteBody> {
    text_response(method, StatusCode::NOT_FOUND, "Not found").map(RouteBody::Buffered)
}

fn principal(principal: Option<ServerPrincipal>) -> Result<ServerPrincipal, DomainError> {
    principal.ok_or_else(|| DomainError::new_validation("A signed-in principal is required"))
}

pub fn create_linux_vm_routes(vm: &Rc<LinuxVm>) -> RouteMap<Route> {
    let create = Route::new(Default::default(), {
        let vm = Rc::clone(vm);
        move |request, _, context| {
            let vm = Rc::clone(&vm);
            async move {
                let body = read_json_body(request).await?;
                let result = match principal(context.principal) {
                    Ok(principal) => vm.create(principal, &body).await,
                    Err(error) => Err(error.into()),
                };
                result.or_else(|error| unknown_error_response(error.as_ref()))
            }
        }
    });
    let remove = Route::new(Default::default(), {
        let vm = Rc::clone(vm);
        move |_, url, context| {
            let vm = Rc::clone(&vm);
            async move {
                principal(context.principal)
                    .map_err(Into::into)
                    .and_then(|principal| vm.remove(&principal, &url))
                    .or_else(|error| unknown_error_response(error.as_ref()))
            }
        }
    });
    // The session ID in the path is the capability; see `sessions`.
    let asset = Route::with_file_body(
        RouteMetadata {
            no_auth: true,
            ..Default::default()
        },
        {
            let vm = Rc::clone(vm);
            move |request, url, _| {
                let vm = Rc::clone(&vm);
                async move { vm.asset(&request, &url).await }
            }
        },
    );
    RouteMap::from([
        (SESSIONS_PATH.into(), [(Method::POST, create)].into()),
        (
            format!("{SESSIONS_PATH}/:sessionId"),
            [(Method::DELETE, remove)].into(),
        ),
        (
            format!("{SESSIONS_PATH}/:sessionId/assets/:file"),
            [(Method::GET, asset)].into(),
        ),
    ])
}

/// Serves an upgrade on the Linux VM network path.
pub(crate) async fn upgrade_network(
    vm: &Rc<LinuxVm>,
    request: HttpRequest,
    session_id: &str,
) -> HttpResponse {
    crate::http_route::into_http(
        vm.upgrade(request, session_id)
            .await
            .unwrap_or_else(|_| route_error("Internal server error", 500.0, None, None)),
    )
}
