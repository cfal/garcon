use std::cell::RefCell;
use std::convert::Infallible;
use std::future::Future;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use garcon_base::log::{Logger, create_logger};
use garcon_base::panic_containment::{LoopPolicy, LoopStep, spawn_supervised_loop, test_fault};
use http_body_util::Full;
use hyper::{
    Request, Response, StatusCode, body::Incoming, server::conn::http1, service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::create_response_with_body;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::message_session::SessionError;
use crate::noise_ws::{
    NoiseConnection, NoiseServer, NoiseServerOptions, PendingNoiseConnection, UpgradeFailure,
    create_noise_server,
};

use super::{MAX_SOCKETS, State, WebSocketLink, displaceable_socket, link_error};

pub(super) const LISTENER_ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
pub(super) const LISTENER_MAX_PANICS: u32 = 5;
const LISTENER_MAX_PANIC_BACKOFF: Duration = Duration::from_secs(2);
const LISTENER_HTTP_IDLE: Duration = Duration::from_secs(10);

const LISTENER_STOP_SETTLE_MS: u64 = 25;

pub struct ExecutorListenerTls {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}

impl ExecutorListenerTls {
    pub fn validate(&self) -> Result<(), SessionError> {
        listener_tls(self).map(|_| ())
    }
}

pub(super) struct Listener {
    stop: CancellationToken,
    noise: Rc<NoiseServer>,
    task: JoinHandle<()>,
}

struct StartingListener<'a>(&'a RefCell<State>);

impl Drop for StartingListener<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().starting_listener = false;
    }
}

fn listener_tls(tls: &ExecutorListenerTls) -> Result<TlsAcceptor, SessionError> {
    let cert = CertificateDer::pem_slice_iter(&tls.cert)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Rc::new(error) as SessionError)?;
    let key =
        PrivateKeyDer::from_pem_slice(&tls.key).map_err(|error| Rc::new(error) as SessionError)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|error| Rc::new(error) as SessionError)?
    .with_no_client_auth()
    .with_single_cert(cert, key)
    .map_err(|error| Rc::new(error) as SessionError)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

pub(super) async fn accept_client<T, F>(
    stop: &CancellationToken,
    mut accept: impl FnMut() -> F,
) -> Option<T>
where
    F: Future<Output = std::io::Result<T>>,
{
    use std::io::ErrorKind;

    let mut reported = false;
    loop {
        let accepted = tokio::select! {
            biased;
            _ = stop.cancelled() => return None,
            accepted = accept() => accepted,
        };
        match accepted {
            Ok(client) => return Some(client),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionRefused
                        | ErrorKind::Interrupted
                ) =>
            {
                tokio::task::yield_now().await
            }
            Err(error) => {
                if !reported {
                    create_logger("executor-link")
                        .warn(&format!("Executor listener accept failed: {error}"));
                    reported = true;
                }
                tokio::select! {
                    _ = stop.cancelled() => return None,
                    () = tokio::time::sleep(LISTENER_ACCEPT_BACKOFF) => {}
                }
            }
        }
    }
}

fn accept_connections(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    link: Weak<WebSocketLink>,
    noise: Rc<NoiseServer>,
    stop: CancellationToken,
    exhausted: CancellationToken,
) -> JoinHandle<()> {
    let listener = Rc::new(listener);
    spawn_supervised_loop(
        "executor-link.accept",
        Rc::new(create_logger("executor-link")),
        stop.clone(),
        LoopPolicy::RestartWithBackoff {
            base_backoff: LISTENER_ACCEPT_BACKOFF,
            max_backoff: LISTENER_MAX_PANIC_BACKOFF,
            max_consecutive: LISTENER_MAX_PANICS,
            on_exhausted: Some(exhausted),
        },
        move || {
            let (listener, tls, link, noise, stop) = (
                Rc::clone(&listener),
                tls.clone(),
                link.clone(),
                Rc::clone(&noise),
                stop.clone(),
            );
            async move {
                test_fault::maybe_panic("executor-link.accept");
                let Some((stream, _)) = accept_client(&stop, || listener.accept()).await else {
                    return LoopStep::Done;
                };
                let _ = stream.set_nodelay(true);
                spawn_local(async move {
                    let serve = async move {
                        if let Some(tls) = tls {
                            if let Ok(Ok(stream)) =
                                timeout(LISTENER_HTTP_IDLE, tls.accept(stream)).await
                            {
                                listener_connection(stream, link, noise).await;
                            }
                        } else {
                            listener_connection(stream, link, noise).await;
                        }
                    };
                    tokio::select! {
                        _ = stop.cancelled() => {}
                        () = serve => {}
                    }
                });
                LoopStep::Continue
            }
        },
    )
}

type HttpResponse = Response<Full<Bytes>>;

async fn listener_connection(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    link: Weak<WebSocketLink>,
    noise: Rc<NoiseServer>,
) {
    let service = service_fn(move |request| {
        let response = respond_to_upgrade(request, &link, &noise);
        async move { Ok::<_, Infallible>(response) }
    });
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(LISTENER_HTTP_IDLE)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

fn respond_to_upgrade(
    request: Request<Incoming>,
    link: &Weak<WebSocketLink>,
    noise: &NoiseServer,
) -> HttpResponse {
    if request.uri().path() != "/executor" {
        return empty_response(StatusCode::NOT_FOUND).map(|()| Full::default());
    }
    let Some(link) = link.upgrade() else {
        return empty_response(StatusCode::SERVICE_UNAVAILABLE).map(|()| Full::default());
    };
    link.upgrade_http(request, noise).map(|()| Full::default())
}

fn upgrade_http<B>(
    mut request: Request<B>,
    link: &Rc<WebSocketLink>,
    noise: &NoiseServer,
) -> Response<()> {
    let is_upgrade = is_web_socket_upgrade(&request);
    let mut response = None;
    let mut native_upgrade_called = false;
    let pending = link.upgrade(noise, is_upgrade, |_| {
        native_upgrade_called = true;
        let mut head = Request::new(());
        *head.method_mut() = request.method().clone();
        *head.uri_mut() = request.uri().clone();
        *head.version_mut() = request.version();
        *head.headers_mut() = request.headers().clone();
        if upgrade_headers(&request) {
            head.headers_mut().insert(
                hyper::header::CONNECTION,
                hyper::header::HeaderValue::from_static("Upgrade"),
            );
        }
        response = create_response_with_body(&head, || ()).ok();
        response.is_some()
    });
    match pending {
        Ok(pending) => {
            let upgraded = hyper::upgrade::on(&mut request);
            spawn_local(async move {
                if let Ok(socket) = upgraded.await {
                    pending.open(TokioIo::new(socket)).await;
                }
            });
            response.expect("an admitted upgrade has an HTTP response")
        }
        Err(UpgradeFailure::ServiceUnavailable) => empty_response(StatusCode::SERVICE_UNAVAILABLE),
        Err(UpgradeFailure::BadRequest)
            if native_upgrade_called
                && upgrade_headers(&request)
                && header(&request, "sec-websocket-version") != Some("13") =>
        {
            let mut required = empty_response(StatusCode::UPGRADE_REQUIRED);
            required.headers_mut().insert(
                "sec-websocket-version",
                hyper::header::HeaderValue::from_static("13"),
            );
            required
        }
        Err(UpgradeFailure::BadRequest) => empty_response(StatusCode::BAD_REQUEST),
        Err(UpgradeFailure::InvalidOptions(_)) => empty_response(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

pub fn is_web_socket_upgrade<T>(request: &Request<T>) -> bool {
    upgrade_headers(request)
        && ["upgrade", "sec-websocket-version", "sec-websocket-key"]
            .into_iter()
            .all(|name| request.headers().get_all(name).iter().count() == 1)
        && header(request, "sec-websocket-version") == Some("13")
        && header(request, "sec-websocket-key").is_some_and(|key| {
            key.as_bytes().strip_suffix(b"==").is_some_and(|digits| {
                digits.len() == 22
                    && digits
                        .iter()
                        .all(|digit| digit.is_ascii_alphanumeric() || matches!(digit, b'+' | b'/'))
            })
        })
}

fn upgrade_headers<T>(request: &Request<T>) -> bool {
    request.method() == hyper::Method::GET
        && header(request, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && request
            .headers()
            .get_all(hyper::header::CONNECTION)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
}

fn header<'a, T>(request: &'a Request<T>, name: &str) -> Option<&'a str> {
    request.headers().get(name)?.to_str().ok()
}

fn empty_response(status: StatusCode) -> Response<()> {
    let mut response = Response::new(());
    *response.status_mut() = status;
    response
}

impl WebSocketLink {
    pub fn upgrade(
        self: &Rc<Self>,
        noise: &NoiseServer,
        is_websocket_upgrade: bool,
        accept: impl FnOnce(&Rc<NoiseConnection>) -> bool,
    ) -> Result<PendingNoiseConnection, UpgradeFailure> {
        if !self.accepts_socket() {
            return Err(UpgradeFailure::ServiceUnavailable);
        }
        let mut lease = self
            .options
            .socket_admission
            .as_ref()
            .and_then(|admission| admission.acquire());
        if self.options.socket_admission.is_some() && lease.is_none() {
            return Err(UpgradeFailure::ServiceUnavailable);
        }
        let full = self.state.borrow().sockets.len() >= MAX_SOCKETS;
        if full {
            if !is_websocket_upgrade {
                if let Some(lease) = lease {
                    lease.release();
                }
                return Err(UpgradeFailure::BadRequest);
            }
            let displaced = displaceable_socket(&self.state.borrow());
            if let Some(displaced) = displaced {
                displaced.close();
            }
        }
        let admitted = noise.upgrade(self.noise_options(None), |socket| {
            self.track_socket(Rc::clone(socket), lease.take());
            let accepted = accept(socket);
            if !accepted {
                self.forget_socket(socket);
            }
            accepted
        });
        if let Some(lease) = lease {
            lease.release();
        }
        admitted
    }

    pub fn upgrade_http<B>(
        self: &Rc<Self>,
        request: Request<B>,
        noise: &NoiseServer,
    ) -> Response<()> {
        upgrade_http(request, self, noise)
    }

    pub async fn listen(
        self: &Rc<Self>,
        port: u16,
        hostname: &str,
        tls: Option<ExecutorListenerTls>,
    ) -> Result<String, SessionError> {
        if tls.is_some() && self.options.no_tls {
            return Err(link_error(
                "TLS credentials and no-TLS mode are mutually exclusive",
            ));
        }
        if tls.is_none() && !self.options.no_tls {
            return Err(link_error(
                "A listener requires TLS credentials or explicit no-TLS mode",
            ));
        }
        {
            let mut state = self.state.borrow_mut();
            if state.starting_listener || state.listener.is_some() || state.disposed {
                return Err(link_error("Executor listener cannot start"));
            }
            state.starting_listener = true;
        }
        let _starting = StartingListener(&self.state);
        self.start_listener(port, hostname, tls).await
    }

    async fn start_listener(
        self: &Rc<Self>,
        port: u16,
        hostname: &str,
        tls: Option<ExecutorListenerTls>,
    ) -> Result<String, SessionError> {
        let tls = tls.as_ref().map(listener_tls).transpose()?;
        let listener = TcpListener::bind((hostname, port))
            .await
            .map_err(|error| Rc::new(error) as SessionError)?;
        if self.state.borrow().disposed {
            return Err(link_error("Executor listener cannot start"));
        }
        let bound = listener
            .local_addr()
            .map_err(|error| Rc::new(error) as SessionError)?;
        let scheme = if tls.is_some() { "wss" } else { "ws" };
        let host = match hostname {
            "0.0.0.0" => "127.0.0.1".to_owned(),
            host if host.parse::<std::net::Ipv6Addr>().is_ok() => format!("[{host}]"),
            host => host.to_owned(),
        };
        let address = Url::parse(&format!("{scheme}://{host}:{}/executor", bound.port()))
            .map_err(|error| Rc::new(error) as SessionError)?;
        let noise = Rc::new(
            create_noise_server(NoiseServerOptions {
                max_connections: Some(MAX_SOCKETS),
                max_pending_handshakes: Some(MAX_SOCKETS),
            })
            .map_err(|error| Rc::new(error) as SessionError)?,
        );
        let stop = CancellationToken::new();
        let task = accept_connections(
            listener,
            tls,
            Rc::downgrade(self),
            Rc::clone(&noise),
            stop.clone(),
            self.listener_failed.clone(),
        );
        self.state.borrow_mut().listener = Some(Listener { stop, noise, task });
        Ok(address.into())
    }

    pub async fn wait_for_listener_failure(&self) {
        self.listener_failed.cancelled().await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn listener_stopped(&self) -> Option<bool> {
        self.state.borrow().listener_stopped
    }

    pub async fn dispose(&self) {
        if !self.dispose_connections() {
            return;
        }
        let listener = self.state.borrow_mut().listener.take();
        if let Some(listener) = listener {
            listener.noise.close();
            listener.stop.cancel();
            let mut task = listener.task;
            let _ = timeout(Duration::from_millis(LISTENER_STOP_SETTLE_MS), &mut task).await;
            #[cfg(any(test, feature = "test-support"))]
            {
                self.state.borrow_mut().listener_stopped = Some(task.is_finished());
            }
        }
    }
}
