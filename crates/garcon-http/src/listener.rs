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

// Bun counts the entire request head, including the request line and CRLFs.
const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
const MAX_REQUEST_HEADERS: usize = 198;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);

pub type HttpRequest = Request<RequestBody>;
pub type HttpResponse = Response<HttpResponseBody>;

thread_local! {
    // The original logs a route's thrown error through its route module's logger.
    static ROUTE_LOGGER: ScopedLogger = create_logger("lib:http-route");
}

/// Logs a contained route panic once, as Bun's error handler logs a thrown route error.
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

/// An available request body. A string-backed Bun Request resolves its text
/// in a later microtask, so a handler still suspends at its first read.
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

    /// Disables the idle timeout until this request's handler returns.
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
                // A connection reports its own contained panic and the process
                // hook reports any other, so a join result needs no second line.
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

/// Returns the instant `after` past `from` if a Tokio timer can wait for it.
/// Tokio rounds a deadline up by just under a millisecond without checking for
/// overflow, so an instant within a millisecond of the clock's range is treated
/// as never reached.
pub(crate) fn timer_deadline(from: Instant, after: Duration) -> Option<Instant> {
    from.checked_add(after)
        .filter(|deadline| deadline.checked_add(Duration::from_millis(1)).is_some())
}

struct ConnectionIdle {
    timeout: Duration,
    start: Instant,
    // Hyper requires the transport of an upgraded connection to be Send.
    // Only this socket timer, not any controller state, crosses that boundary.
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
            // Zero means disabled, so a sub-millisecond timeout still arms one millisecond.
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

/// Uses the same bounded request body and I/O idle handling without enabling upgrades.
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
    // Bun's error handler answers a thrown route error on the same connection.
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
        // Dropping an unread Hyper body can close the socket while the client
        // is uploading and reset the response. Discard it without delaying the
        // response or asking a client waiting on 100 Continue to start sending.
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
#[path = "listener/panic_child_tests.rs"]
pub(crate) mod panic_child;

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpSocket;
    use tokio::task::LocalSet;

    async fn exchange(addr: SocketAddr, request: impl AsRef<[u8]>) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_ref()).await.unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
            .await
            .expect("the server closes the connection")
            .unwrap();
        response
    }

    async fn server() -> (SocketAddr, Rc<Cell<usize>>, CancellationToken) {
        let listener = Listener::bind("127.0.0.1", 0, 64, Duration::ZERO)
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let calls = Rc::new(Cell::new(0));
        let calls_for_handler = Rc::clone(&calls);
        tokio::task::spawn_local(listener.serve(
            move |request, _| {
                calls_for_handler.set(calls_for_handler.get() + 1);
                async move {
                    let _ = request.into_body().collect().await;
                    Response::new(buffered_body(Bytes::from_static(b"accepted")))
                }
            },
            shutdown.clone(),
        ));
        (addr, calls, shutdown)
    }

    #[tokio::test]
    async fn validates_host_before_dispatch() {
        LocalSet::new()
            .run_until(async {
                let (addr, calls, shutdown) = server().await;
                for (version, host, status) in [
                    ("1.1", "", 400),
                    ("1.1", "Host:\r\n", 400),
                    ("1.1", "Host: a b\r\n", 400),
                    ("1.1", "Host: a\r\nHost: b\r\n", 400),
                    ("1.1", "Host: UPPERCASE.example\r\n", 200),
                    ("1.0", "Host: a b\r\n", 400),
                    ("1.0", "", 200),
                ] {
                    let response = exchange(
                        addr,
                        format!("GET / HTTP/{version}\r\n{host}Connection: close\r\n\r\n"),
                    )
                    .await;
                    assert_eq!(
                        response.split_ascii_whitespace().nth(1),
                        Some(status.to_string().as_str()),
                        "{response}"
                    );
                }
                assert_eq!(calls.get(), 2);
                shutdown.cancel();
            })
            .await;
    }

    #[tokio::test]
    async fn cancelling_a_connection_signals_the_request_after_its_body_is_consumed() {
        LocalSet::new()
            .run_until(async {
                let listener = Listener::bind("0.0.0.0", 0, 64, Duration::ZERO)
                    .await
                    .unwrap();
                let addr =
                    SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
                let shutdown = CancellationToken::new();
                let started = Rc::new(Cell::new(None));
                let (send, receive) = tokio::sync::oneshot::channel();
                started.set(Some(send));
                let task = tokio::task::spawn_local(listener.serve(
                    move |request, _| {
                        let started = started.take().unwrap();
                        async move {
                            let cancellation = request.body().cancellation().clone();
                            let body = request.into_body().collect().await.unwrap().to_bytes();
                            assert_eq!(body, "{}");
                            started.send(cancellation).unwrap();
                            std::future::pending::<HttpResponse>().await
                        }
                    },
                    shutdown.clone(),
                ));
                let mut stream = TcpStream::connect(addr).await.unwrap();
                stream
                    .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
                    .await
                    .unwrap();
                let cancellation = tokio::time::timeout(Duration::from_secs(3), receive)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!cancellation.is_cancelled());
                drop(stream);
                tokio::time::timeout(Duration::from_secs(3), cancellation.cancelled())
                    .await
                    .unwrap();
                shutdown.cancel();
                task.await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn rejection_replies_before_consuming_the_upload() {
        LocalSet::new().run_until(async {
            let listener = Listener::bind("0.0.0.0", 0, 2 * 1024 * 1024, Duration::from_secs(4)).await.unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
            let shutdown = CancellationToken::new();
            let server = tokio::task::spawn_local(listener.serve(
                |_, _| async {
                    Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .header("content-type", "application/json")
                        .body(buffered_body(Bytes::from_static(br#"{"success":false,"error":"Invalid token","errorCode":"AUTH_SESSION_INVALID","retryable":false}"#)))
                        .unwrap()
                },
                shutdown.clone(),
            ));
            let result = tokio::process::Command::new("bun")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/rejected-upload.ts"))
                .arg(format!("http://{addr}/upload"))
                .output()
                .await
                .unwrap();
            shutdown.cancel();
            server.await.unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        }).await;
    }

    #[tokio::test]
    async fn discard_after_rejection_stops_at_the_body_limit() {
        LocalSet::new()
            .run_until(async {
                let listener = Listener::bind("0.0.0.0", 0, 64, Duration::ZERO)
                    .await
                    .unwrap();
                let addr =
                    SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
                let shutdown = CancellationToken::new();
                let server = tokio::task::spawn_local(listener.serve(
                    |_, _| async {
                        let mut response =
                            Response::new(buffered_body(Bytes::from_static(b"Denied")));
                        *response.status_mut() = StatusCode::UNAUTHORIZED;
                        response
                    },
                    shutdown.clone(),
                ));
                let mut stream = TcpStream::connect(addr).await.unwrap();
                stream
                    .write_all(
                        b"POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n",
                    )
                    .await
                    .unwrap();
                let mut response = Vec::new();
                tokio::time::timeout(Duration::from_secs(3), async {
                    while !response.ends_with(b"\r\n\r\nDenied") {
                        response.push(stream.read_u8().await.unwrap());
                    }
                })
                .await
                .unwrap();
                assert!(response.starts_with(b"HTTP/1.1 401 "));
                stream
                    .write_all(format!("41\r\n{}\r\n", "x".repeat(65)).as_bytes())
                    .await
                    .unwrap();
                // The peer never finishes the chunked upload; the byte limit,
                // not an idle timeout, terminates the discard.
                let mut tail = Vec::new();
                tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut tail))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(tail.is_empty());
                shutdown.cancel();
                server.await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn listener_uses_the_configured_idle_timeout() {
        let listener = Listener::bind("0.0.0.0", 0, 1024, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(listener.idle_timeout, Duration::from_secs(5));
    }

    #[test]
    fn a_deadline_within_a_millisecond_of_the_clock_range_is_never_reached() {
        let now = Instant::now();
        let (mut low, mut high) = (Duration::ZERO, Duration::MAX);
        while high - low > Duration::from_nanos(1) {
            let middle = low + (high - low) / 2;
            if now.checked_add(middle).is_some() {
                low = middle;
            } else {
                high = middle;
            }
        }
        assert_eq!(timer_deadline(now, low), None);
        assert_eq!(
            timer_deadline(now, low - Duration::from_nanos(999_999)),
            None
        );
        assert!(timer_deadline(now, low - Duration::from_millis(1)).is_some());
    }

    #[tokio::test]
    async fn a_sub_millisecond_idle_timeout_still_arms_a_deadline() {
        let idle = ConnectionIdle {
            timeout: Duration::from_nanos(1),
            start: Instant::now(),
            deadline_millis: AtomicU64::new(0),
        };
        idle.reset();
        assert_ne!(idle.deadline_millis.load(Ordering::Relaxed), 0);
        assert!(idle.deadline().is_some());
    }

    #[tokio::test]
    async fn an_unbounded_idle_timeout_sets_no_reachable_deadline() {
        let idle = ConnectionIdle {
            timeout: Duration::MAX,
            start: Instant::now(),
            deadline_millis: AtomicU64::new(0),
        };
        let unreachable = |idle: &ConnectionIdle| {
            idle.deadline()
                .is_none_or(|deadline| deadline > Instant::now() + Duration::from_secs(1 << 40))
        };
        idle.reset();
        assert_eq!(idle.deadline_millis.load(Ordering::Relaxed), u64::MAX);
        assert!(unreachable(&idle));
        idle.activity();
        assert!(unreachable(&idle));
    }

    #[tokio::test(start_paused = true)]
    async fn vectored_writes_refresh_idle_only_on_progress_and_preserve_backpressure() {
        let listener = TcpSocket::new_v4().unwrap();
        listener.set_recv_buffer_size(4096).unwrap();
        listener.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let listener = listener.listen(1).unwrap();
        let sender = TcpSocket::new_v4().unwrap();
        sender.set_send_buffer_size(4096).unwrap();
        let socket = sender
            .connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut peer, _) = listener.accept().await.unwrap();
        let idle = Arc::new(ConnectionIdle {
            timeout: Duration::from_secs(1),
            start: Instant::now(),
            deadline_millis: AtomicU64::new(0),
        });
        idle.reset();
        let mut stream = ActivitySocket {
            socket,
            idle: Arc::clone(&idle),
        };
        assert!(stream.is_write_vectored());

        let start_deadline = idle.deadline();
        tokio::time::advance(Duration::from_millis(10)).await;
        let bufs = [IoSlice::new(b"head"), IoSlice::new(b"body")];
        assert_eq!(stream.write_vectored(&bufs).await.unwrap(), 8);
        assert!(idle.deadline() > start_deadline);
        let mut received = [0; 8];
        peer.read_exact(&mut received).await.unwrap();
        assert_eq!(&received, b"headbody");

        let deadline = idle.deadline_millis.load(Ordering::Relaxed);
        tokio::time::advance(Duration::from_millis(10)).await;
        assert_eq!(
            stream.write_vectored(&[IoSlice::new(b"")]).await.unwrap(),
            0
        );
        assert_eq!(idle.deadline_millis.load(Ordering::Relaxed), deadline);

        let batch = [0; 4096];
        let bufs = [IoSlice::new(&batch), IoSlice::new(&batch)];
        poll_fn(|cx| {
            // The peer stops reading; a full send buffer must return Pending.
            for _ in 0..64 {
                idle.deadline_millis.store(deadline, Ordering::Relaxed);
                match Pin::new(&mut stream).poll_write_vectored(cx, &bufs) {
                    Poll::Ready(Ok(written)) => {
                        assert!(written > 0);
                        assert!(idle.deadline_millis.load(Ordering::Relaxed) > deadline);
                    }
                    Poll::Ready(Err(error)) => panic!("vectored write failed: {error}"),
                    Poll::Pending => {
                        assert_eq!(idle.deadline_millis.load(Ordering::Relaxed), deadline);
                        return Poll::Ready(());
                    }
                }
            }
            panic!("vectored writes did not observe backpressure");
        })
        .await;
    }

    #[tokio::test]
    async fn the_idle_clock_starts_at_dispatch_and_can_be_disabled_by_a_handler() {
        LocalSet::new()
            .run_until(async {
                let mut listener = Listener::bind("0.0.0.0", 0, 64, Duration::from_secs(1))
                    .await
                    .unwrap();
                let addr =
                    SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
                listener.idle_timeout = Duration::from_millis(160);
                let shutdown = CancellationToken::new();
                tokio::task::spawn_local(listener.serve(
                    |request, _| async move {
                        let path = request.uri().path();
                        if path == "/disable" {
                            request.body().disable_idle_timeout();
                        }
                        if path == "/wait" || path == "/disable" {
                            tokio::time::sleep(Duration::from_millis(260)).await;
                        }
                        Response::new(buffered_body(Bytes::from_static(b"ok")))
                    },
                    shutdown.clone(),
                ));
                let mut stream = TcpStream::connect(addr).await.unwrap();
                stream.write_all(b"GET /").await.unwrap();
                tokio::time::sleep(Duration::from_millis(260)).await;
                stream
                    .write_all(b" HTTP/1.1\r\nHost: localhost\r\n\r\n")
                    .await
                    .unwrap();
                let mut response = String::new();
                tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
                let response =
                    exchange(addr, "GET /wait HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
                assert!(response.is_empty(), "{response}");
                let response =
                    exchange(addr, "GET /disable HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
                assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
                shutdown.cancel();
            })
            .await;
    }

    #[tokio::test]
    async fn uses_buns_wire_framing_for_range_responses() {
        LocalSet::new()
            .run_until(async {
                let listener = Listener::bind("0.0.0.0", 0, 64, Duration::ZERO).await.unwrap();
                let addr = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
                let shutdown = CancellationToken::new();
                tokio::task::spawn_local(listener.serve(
                    |request, _| async move {
                        let response = Response::builder()
                            .header("content-length", "4096")
                            .body(Some(Bytes::from(vec![b'a'; 4096])))
                            .unwrap();
                        crate::compression::finish_response(request.method(), request.headers(), response, true)
                            .await
                            .unwrap()
                            .map(|body| buffered_body(body.unwrap_or_default()))
                    },
                    shutdown.clone(),
                ));
                for (method, range, status, length) in [
                    ("GET", "bytes=0-254", "206", Some("255")),
                    ("GET", "bytes=0-255", "206", None),
                    ("GET", "bytes=9-2", "200", None),
                    ("HEAD", "bytes=0-254", "200", None),
                    ("GET", "bytes=4096-", "416", Some("0")),
                ] {
                    let response = exchange(
                        addr,
                        format!("{method} / HTTP/1.1\r\nHost: localhost\r\nRange: {range}\r\nConnection: close\r\n\r\n"),
                    )
                    .await;
                    let head = response.split("\r\n\r\n").next().unwrap();
                    assert_eq!(head.split_ascii_whitespace().nth(1), Some(status), "{head}");
                    assert_eq!(
                        head.split("\r\n").find_map(|line| line.strip_prefix("content-length: ")),
                        length,
                        "{method} {range}: {head}"
                    );
                }
                shutdown.cancel();
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_an_oversized_request_head_before_dispatching() {
        LocalSet::new()
            .run_until(async {
                let (addr, calls, shutdown) = server().await;
                for (prefix, suffix) in [
                    (
                        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Long: ",
                        "\r\n\r\n",
                    ),
                    (
                        "GET /",
                        " HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    ),
                ] {
                    for (head_bytes, status) in [(16_384, 200), (16_385, 431), (32_768, 431)] {
                        let request = format!(
                            "{prefix}{}{suffix}",
                            "a".repeat(head_bytes - prefix.len() - suffix.len())
                        );
                        let response = exchange(addr, request).await;
                        assert!(
                            response.starts_with(&format!("HTTP/1.1 {status} ")),
                            "{head_bytes} bytes: {response}"
                        );
                        if status == 431 {
                            assert!(response.ends_with("\r\n\r\n"), "{response}");
                            let headers = response.to_ascii_lowercase();
                            assert!(headers.contains("\r\nconnection: close\r\n"), "{response}");
                            // Hyper's empty parser error uses explicit zero-length framing.
                            assert!(headers.contains("\r\ncontent-length: 0\r\n"), "{response}");
                        }
                    }
                }
                assert_eq!(calls.get(), 2);
                shutdown.cancel();
            })
            .await;
    }

    #[tokio::test]
    async fn counts_header_fields_including_host_and_connection() {
        LocalSet::new()
            .run_until(async {
                let (addr, calls, shutdown) = server().await;
                for (extra_headers, status) in [(196, 200), (197, 431)] {
                    let mut request =
                        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n".to_owned();
                    for index in 0..extra_headers {
                        request.push_str(&format!("X-Test-{index}: present\r\n"));
                    }
                    request.push_str("\r\n");
                    let response = exchange(addr, request).await;
                    assert!(
                        response.starts_with(&format!("HTTP/1.1 {status} ")),
                        "{response}"
                    );
                    if status == 431 {
                        let headers = response.to_ascii_lowercase();
                        assert!(headers.contains("\r\nconnection: close\r\n"), "{response}");
                        assert!(headers.contains("\r\ncontent-length: 0\r\n"), "{response}");
                    }
                }
                assert_eq!(calls.get(), 1);
                shutdown.cancel();
            })
            .await;
    }

    #[tokio::test]
    async fn limits_fixed_length_and_chunked_request_bodies() {
        LocalSet::new().run_until(async {
            let (addr, calls, shutdown) = server().await;
            for (size, status) in [(64, 200), (65, 413)] {
                let body = "x".repeat(size);
                let request = format!("POST / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n{body}");
                let response = exchange(addr, request).await;
                assert!(response.starts_with(&format!("HTTP/1.1 {status} ")), "{response}");
            }
            assert_eq!(calls.get(), 1, "the declared oversized body is rejected before dispatch");
            for (size, status) in [(64, 200), (65, 413)] {
                let body = "x".repeat(size);
                let request = format!(
                    "POST / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n40\r\n{}\r\n{}0\r\n\r\n",
                    &body[..64],
                    if size > 64 { "1\r\nx\r\n" } else { "" },
                );
                let response = exchange(addr, request).await;
                assert!(response.starts_with(&format!("HTTP/1.1 {status} ")), "{response}");
            }
            assert_eq!(calls.get(), 3, "the handler encounters the oversized chunked body during its read");
            shutdown.cancel();
        }).await;
    }

    async fn exchange_on(stream: &mut TcpStream, path: &str) -> (String, Vec<u8>) {
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse().unwrap());
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            (head, body)
        })
        .await
        .expect("the server answers on the open connection")
    }

    #[test]
    fn route_panics_answer_500_on_the_same_connection_and_keep_serving() {
        const PANICS: [&str; 3] = [
            "panic before the route future",
            "panic on the first poll",
            "panic after suspension",
        ];
        if let Some(stderr) = panic_child::stderr_of(
            "listener::tests::route_panics_answer_500_on_the_same_connection_and_keep_serving",
        ) {
            for panic in PANICS {
                let logged = panic_child::report(
                    "[lib:http-route] Unhandled route error",
                    &format!("http.request panicked: {panic}"),
                );
                assert_eq!(stderr.matches(&logged).count(), 1, "{stderr}");
            }
            assert_eq!(
                stderr.matches("Unhandled route error").count(),
                3,
                "{stderr}"
            );
            assert_eq!(panic_child::backtraces(&stderr), 3, "{stderr}");
            assert!(!stderr.contains("[panic]"), "{stderr}");
            return;
        }
        panic_child::run_local(async {
            let listener = Listener::bind("0.0.0.0", 0, 64, Duration::ZERO)
                .await
                .unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
            let shutdown = CancellationToken::new();
            let server = tokio::task::spawn_local(listener.serve(
                |request, _| {
                    let path = request.uri().path().to_owned();
                    if path == "/call" {
                        panic!("{}", PANICS[0]);
                    }
                    async move {
                        match path.as_str() {
                            "/poll" => panic!("{}", PANICS[1]),
                            "/suspended" => {
                                tokio::task::yield_now().await;
                                panic!("{}", PANICS[2]);
                            }
                            _ => Response::new(buffered_body(Bytes::from_static(b"accepted"))),
                        }
                    }
                },
                shutdown.clone(),
            ));
            let mut connection = TcpStream::connect(addr).await.unwrap();
            for path in ["/call", "/poll", "/suspended"] {
                let (head, body) = exchange_on(&mut connection, path).await;
                assert!(head.starts_with("HTTP/1.1 500 "), "{head}");
                assert!(!head.contains("connection: close"), "{head}");
                assert_eq!(
                    garcon_js::json::from_slice::<serde_json::Value>(&body).unwrap(),
                    serde_json::json!({
                        "success": false,
                        "error": "Internal server error",
                        "errorCode": "INTERNAL_ERROR",
                        "retryable": true,
                    }),
                );
                let (head, body) = exchange_on(&mut connection, "/after").await;
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
                assert_eq!(body, b"accepted");
            }
            let mut fresh = TcpStream::connect(addr).await.unwrap();
            let (head, _) = exchange_on(&mut fresh, "/fresh").await;
            assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
            shutdown.cancel();
            server.await.unwrap();
        });
    }
}
