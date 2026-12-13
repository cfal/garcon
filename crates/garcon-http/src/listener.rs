use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::error::Error;
use std::future::{Future, poll_fn};
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use garcon_base::log::{ScopedLogger, create_logger};
use garcon_base::panic_containment::{PanicReport, contain_future};
use http::header::{CONNECTION, EXPECT, HOST, HeaderValue};
use http::{Request, Response, StatusCode, Version};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::file_response::{HttpResponseBody, buffered_body};
use crate::http_request::valid_host;
use crate::http_route::{into_http, route_error};

const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
const MAX_REQUEST_HEADERS: usize = 198;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);

pub type HttpRequest = Request<RequestBody>;
pub type HttpResponse = Response<HttpResponseBody>;

thread_local! {
    static ROUTE_LOGGER: ScopedLogger = create_logger("lib:http-route");
}

pub(crate) fn log_route_panic(report: &PanicReport) {
    ROUTE_LOGGER.with(|logger| report.log(logger, "Unhandled route error"));
}

pub(crate) async fn contain_http_connection(connection: impl Future<Output = ()>) {
    if let Err(report) = contain_future("http.connection", connection).await {
        ROUTE_LOGGER.with(|logger| report.log(logger, "HTTP connection failed"));
    }
}

pub struct RequestBody {
    source: RequestBodySource,
    cancellation: CancellationToken,
}

enum RequestBodySource {
    Incoming {
        body: Rc<RefCell<Limited<Incoming>>>,
        exceeded: Rc<Cell<bool>>,
        idle: Arc<ConnectionIdle>,
    },
    Buffered(DeferredBody),
    #[cfg(test)]
    Failed(Option<Box<dyn Error + Send + Sync>>),
}

struct DeferredBody {
    body: Full<Bytes>,
    arrived: Cell<bool>,
}

impl Body for DeferredBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if !this.arrived.replace(true) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Pin::new(&mut this.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.arrived.get() && self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl RequestBody {
    #[cfg(feature = "test-support")]
    pub fn empty_for_test(cancellation: CancellationToken) -> Self {
        Self::buffered(Bytes::new(), cancellation)
    }

    #[cfg(feature = "test-support")]
    pub fn buffered_for_test(body: Bytes, cancellation: CancellationToken) -> Self {
        Self::buffered(body, cancellation)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn buffered(body: Bytes, cancellation: CancellationToken) -> Self {
        Self {
            source: RequestBodySource::Buffered(DeferredBody {
                body: Full::new(body),
                arrived: Cell::new(true),
            }),
            cancellation,
        }
    }

    pub(crate) fn deferred(body: Bytes, cancellation: CancellationToken) -> Self {
        Self {
            source: RequestBodySource::Buffered(DeferredBody {
                body: Full::new(body),
                arrived: Cell::new(false),
            }),
            cancellation,
        }
    }

    #[cfg(test)]
    pub(crate) fn failed(error: impl Error + Send + Sync + 'static) -> Self {
        Self {
            source: RequestBodySource::Failed(Some(Box::new(error))),
            cancellation: CancellationToken::new(),
        }
    }

    pub fn disable_idle_timeout(&self) {
        if let RequestBodySource::Incoming { idle, .. } = &self.source {
            idle.deadline_millis.store(0, Ordering::Relaxed);
        }
    }

    pub(crate) fn idle_timeout_disabler(&self) -> impl FnOnce() + use<> {
        let idle = match &self.source {
            RequestBodySource::Incoming { idle, .. } => Some(idle.clone()),
            _ => None,
        };
        move || {
            if let Some(idle) = idle {
                idle.deadline_millis.store(0, Ordering::Relaxed);
            }
        }
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = Box<dyn Error + Send + Sync>;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        match &mut self.source {
            RequestBodySource::Incoming { body, exceeded, .. } => {
                let result = Pin::new(&mut *body.borrow_mut()).poll_frame(cx);
                if matches!(&result, Poll::Ready(Some(Err(error))) if error.is::<LengthLimitError>())
                {
                    exceeded.set(true);
                }
                result
            }
            RequestBodySource::Buffered(body) => Pin::new(body)
                .poll_frame(cx)
                .map(|frame| frame.map(|frame| frame.map_err(|never| match never {}))),
            #[cfg(test)]
            RequestBodySource::Failed(error) => Poll::Ready(error.take().map(Err)),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.source {
            RequestBodySource::Incoming { body, .. } => body.borrow().is_end_stream(),
            RequestBodySource::Buffered(body) => body.is_end_stream(),
            #[cfg(test)]
            RequestBodySource::Failed(error) => error.is_none(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.source {
            RequestBodySource::Incoming { body, .. } => body.borrow().size_hint(),
            RequestBodySource::Buffered(body) => body.size_hint(),
            #[cfg(test)]
            RequestBodySource::Failed(_) => SizeHint::default(),
        }
    }
}

pub struct Listener {
    tcp: TcpListener,
    body_limit: usize,
    idle_timeout: Duration,
}

impl Listener {
    pub async fn bind(
        address: &str,
        port: u16,
        body_limit: usize,
        idle_timeout: Duration,
    ) -> io::Result<Self> {
        let address = address
            .strip_prefix('[')
            .and_then(|address| address.strip_suffix(']'))
            .unwrap_or(address);
        Ok(Self {
            tcp: TcpListener::bind((address, port)).await?,
            body_limit,
            idle_timeout,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    pub async fn serve<F, ResponseFuture>(self, handler: F, shutdown: CancellationToken)
    where
        F: Fn(HttpRequest, SocketAddr) -> ResponseFuture + 'static,
        ResponseFuture: Future<Output = HttpResponse> + 'static,
    {
        let handler = Rc::new(handler);
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                Some(_finished) = connections.join_next(), if !connections.is_empty() => {}
                accepted = self.tcp.accept() => {
                    let Ok((socket, peer)) = accepted else {
                        tokio::time::sleep(ACCEPT_ERROR_BACKOFF).await;
                        continue;
                    };
                    if socket.set_nodelay(true).is_err() {
                        continue;
                    }
                    let handler = Rc::clone(&handler);
                    let connection = serve_connection(
                        socket, peer, self.body_limit, self.idle_timeout, handler,
                    );
                    connections.spawn_local(contain_http_connection(connection));
                }
            }
        }
        connections.shutdown().await;
    }
}

pub(crate) fn timer_deadline(from: Instant, after: Duration) -> Option<Instant> {
    from.checked_add(after)
        .filter(|deadline| deadline.checked_add(Duration::from_millis(1)).is_some())
}

struct ConnectionIdle {
    timeout: Duration,
    start: Instant,
    deadline_millis: AtomicU64,
}

impl ConnectionIdle {
    fn reset(&self) {
        if !self.timeout.is_zero() {
            let millis = self
                .start
                .elapsed()
                .saturating_add(self.timeout)
                .as_millis();
            let millis = u64::try_from(millis).unwrap_or(u64::MAX).max(1);
            self.deadline_millis.store(millis, Ordering::Relaxed);
        }
    }

    fn deadline(&self) -> Option<Instant> {
        let millis = self.deadline_millis.load(Ordering::Relaxed);
        (millis != 0)
            .then(|| timer_deadline(self.start, Duration::from_millis(millis)))
            .flatten()
    }

    fn activity(&self) {
        if self.deadline_millis.load(Ordering::Relaxed) != 0 {
            self.reset();
        }
    }
}

struct ActivitySocket<I> {
    socket: I,
    idle: Arc<ConnectionIdle>,
}

impl<I: AsyncRead + Unpin> AsyncRead for ActivitySocket<I> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let socket = self.get_mut();
        let before = buf.filled().len();
        let result = Pin::new(&mut socket.socket).poll_read(cx, buf);
        if buf.filled().len() > before {
            socket.idle.activity();
        }
        result
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for ActivitySocket<I> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let socket = self.get_mut();
        let result = Pin::new(&mut socket.socket).poll_write(cx, bytes);
        if matches!(result, Poll::Ready(Ok(written)) if written > 0) {
            socket.idle.activity();
        }
        result
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let socket = self.get_mut();
        let result = Pin::new(&mut socket.socket).poll_write_vectored(cx, bufs);
        if matches!(result, Poll::Ready(Ok(written)) if written > 0) {
            socket.idle.activity();
        }
        result
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}

async fn serve_connection<F, ResponseFuture>(
    socket: TcpStream,
    peer: SocketAddr,
    body_limit: usize,
    idle_timeout: Duration,
    handler: Rc<F>,
) where
    F: Fn(HttpRequest, SocketAddr) -> ResponseFuture,
    ResponseFuture: Future<Output = HttpResponse>,
{
    let idle = Arc::new(ConnectionIdle {
        timeout: idle_timeout,
        start: Instant::now(),
        deadline_millis: AtomicU64::new(0),
    });
    let request_idle = Arc::clone(&idle);
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Rc::clone(&handler);
        let idle = Arc::clone(&request_idle);
        async move {
            idle.reset();
            let response = handle_request(request, body_limit, Arc::clone(&idle), |request| {
                handler(request, peer)
            })
            .await;
            idle.reset();
            Ok::<_, std::convert::Infallible>(response)
        }
    });
    let connection = http1::Builder::new()
        .max_buf_size(MAX_REQUEST_HEAD_BYTES)
        .max_headers(MAX_REQUEST_HEADERS)
        .serve_connection(
            TokioIo::new(ActivitySocket {
                socket,
                idle: Arc::clone(&idle),
            }),
            service,
        )
        .with_upgrades();
    drive_connection(connection, &idle).await;
}

pub(crate) async fn serve_private_cli<F, ResponseFuture>(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    body_limit: usize,
    idle_timeout: Duration,
    handler: F,
) where
    F: Fn(HttpRequest) -> ResponseFuture + 'static,
    ResponseFuture: Future<Output = HttpResponse>,
{
    let idle = Arc::new(ConnectionIdle {
        timeout: idle_timeout,
        start: Instant::now(),
        deadline_millis: AtomicU64::new(0),
    });
    let handler = Rc::new(handler);
    let request_idle = Arc::clone(&idle);
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Rc::clone(&handler);
        let idle = Arc::clone(&request_idle);
        async move {
            idle.reset();
            let response = handle_request(request, body_limit, Arc::clone(&idle), &*handler).await;
            idle.reset();
            Ok::<_, std::convert::Infallible>(response)
        }
    });
    let connection = http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_buf_size(MAX_REQUEST_HEAD_BYTES)
        .max_headers(MAX_REQUEST_HEADERS)
        .keep_alive(false)
        .serve_connection(
            TokioIo::new(ActivitySocket {
                socket,
                idle: Arc::clone(&idle),
            }),
            service,
        );
    drive_connection(connection, &idle).await;
}

async fn drive_connection(connection: impl Future, idle: &ConnectionIdle) {
    let mut connection = std::pin::pin!(connection);
    let mut timer = std::pin::pin!(sleep_until(Instant::now()));
    poll_fn(|cx| {
        if connection.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        if let Some(deadline) = idle.deadline() {
            if timer.deadline() != deadline {
                timer.as_mut().reset(deadline);
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(());
            }
        }
        Poll::Pending
    })
    .await;
}

async fn handle_request<F, ResponseFuture>(
    request: Request<Incoming>,
    body_limit: usize,
    idle: Arc<ConnectionIdle>,
    handler: F,
) -> HttpResponse
where
    F: FnOnce(HttpRequest) -> ResponseFuture,
    ResponseFuture: Future<Output = HttpResponse>,
{
    let hosts = request.headers().get_all(HOST);
    let mut hosts = hosts.iter();
    let invalid_host = match hosts.next() {
        Some(host) => hosts.next().is_some() || !valid_host(host),
        None => request.version() == Version::HTTP_11,
    };
    if invalid_host {
        return empty_and_close(StatusCode::BAD_REQUEST);
    }
    if request
        .body()
        .size_hint()
        .exact()
        .is_some_and(|length| length > body_limit as u64)
    {
        return empty_and_close(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let exceeded = Rc::new(Cell::new(false));
    let cancellation = CancellationToken::new();
    let _cancel_on_drop = cancellation.clone().drop_guard();
    let expects_continue = request
        .headers()
        .get(EXPECT)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"100-continue"));
    let (parts, body) = request.into_parts();
    let body = Rc::new(RefCell::new(Limited::new(body, body_limit)));
    let request = Request::from_parts(
        parts,
        RequestBody {
            source: RequestBodySource::Incoming {
                body: body.clone(),
                exceeded: Rc::clone(&exceeded),
                idle,
            },
            cancellation,
        },
    );
    let response = match contain_future("http.request", async move { handler(request).await }).await
    {
        Ok(response) => response,
        Err(report) => {
            log_route_panic(&report);
            into_http(route_error(
                "Internal server error",
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                None,
            ))
        }
    };
    if exceeded.get() {
        empty_and_close(StatusCode::PAYLOAD_TOO_LARGE)
    } else {
        if !expects_continue
            && !body.borrow().is_end_stream()
            && let Ok(body) = Rc::try_unwrap(body)
        {
            tokio::task::spawn_local(async move {
                let mut body = body.into_inner();
                while let Some(Ok(_)) = body.frame().await {}
            });
        }
        response
    }
}

fn empty_and_close(status: StatusCode) -> HttpResponse {
    let mut response = Response::new(buffered_body(Bytes::new()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    response
}

#[cfg(test)]
pub(crate) mod panic_child;

#[cfg(test)]
mod tests;
