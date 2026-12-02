//! Browser framing and client-facing outbound buffering.

use std::cell::{Cell, OnceCell, RefCell};
use std::future::poll_fn;
use std::io;
use std::mem::MaybeUninit;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use futures::Sink;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Instant;
use yawc::close::CloseCode;
use yawc::{Frame, OpCode, Options, Role, WebSocket, WebSocketError};

use crate::websocket_auth::BrowserClose;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SendResult {
    Sent(usize),
    Queued,
    Dropped,
}

/// The only extension a browser upgrade negotiates. Without server context
/// takeover every outgoing message is deflated from a reset state, so all
/// sockets that negotiated it can be sent one shared deflated frame.
pub(super) const PERMESSAGE_DEFLATE: &str =
    "permessage-deflate; client_no_context_takeover; server_no_context_takeover";

pub(crate) trait PrimaryTransport {
    fn send(&self, payload: Bytes) -> SendResult;
    /// Sends one message of a broadcast. Transports that cannot reuse the
    /// broadcast's shared encoding send the payload as a direct message.
    fn send_broadcast(&self, message: &BroadcastText<'_>) -> SendResult {
        self.send(message.payload.clone())
    }
    fn buffered_amount(&self) -> usize;
    fn close(&self, close: BrowserClose);
    fn terminate(&self);
}

/// A text message published to many sockets. The deflated frame is encoded
/// at most once, on first use, instead of once per subscribed socket.
pub(crate) struct BroadcastText<'a> {
    payload: &'a Bytes,
    encoder: &'a SharedDeflate,
    deflated: OnceCell<Option<Bytes>>,
}

impl<'a> BroadcastText<'a> {
    pub(crate) fn new(payload: &'a Bytes, encoder: &'a SharedDeflate) -> Self {
        Self {
            payload,
            encoder,
            deflated: OnceCell::new(),
        }
    }

    /// The complete wire frame for a socket that negotiated
    /// [`PERMESSAGE_DEFLATE`], or `None` when shared encoding failed and each
    /// socket must encode the message itself.
    fn deflated_frame(&self) -> Option<&Bytes> {
        self.deflated
            .get_or_init(|| self.encoder.encode(self.payload).ok())
            .as_ref()
    }
}

/// Encodes broadcast frames with the same codec and options as a browser
/// socket that negotiated [`PERMESSAGE_DEFLATE`], into memory instead of a
/// socket. Deflate bytes depend on the codec's buffer history, so the frames
/// can differ from a socket's own, but they inflate to the same text.
#[derive(Default)]
pub(crate) struct SharedDeflate {
    codec: RefCell<Option<WebSocket<CapturedFrames>>>,
    output: Rc<RefCell<BytesMut>>,
    #[cfg(test)]
    pub(super) encoded: Cell<usize>,
}

impl SharedDeflate {
    fn encode(&self, payload: &Bytes) -> yawc::Result<Bytes> {
        #[cfg(test)]
        self.encoded.set(self.encoded.get() + 1);
        let mut slot = self.codec.borrow_mut();
        let result = (|| {
            let codec = match slot.as_mut() {
                Some(codec) => codec,
                None => slot.insert(WebSocket::from_stream_with_extensions(
                    CapturedFrames(Rc::clone(&self.output)),
                    Role::Server,
                    Some(PERMESSAGE_DEFLATE),
                    codec_options(usize::MAX),
                )?),
            };
            let mut cx = Context::from_waker(Waker::noop());
            stage_frame(codec, &mut cx, Frame::text(payload.clone()))?;
            Ok(self.output.borrow_mut().split().freeze())
        })();
        if result.is_err() {
            // A codec that failed mid-frame is not reused for the next message.
            *slot = None;
            self.output.borrow_mut().clear();
        }
        result
    }
}

/// An in-memory sink for [`SharedDeflate`]; it never has input.
struct CapturedFrames(Rc<RefCell<BytesMut>>);

impl AsyncRead for CapturedFrames {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Pending
    }
}

impl AsyncWrite for CapturedFrames {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn codec_options(message_limit: usize) -> Options {
    Options::default()
        .with_limits(message_limit, message_limit)
        .with_utf8()
        .with_balanced_compression()
        .with_compression_threshold(0)
}

/// Encodes `frame` and hands the codec's output to its stream. Both browser
/// streams accept every byte synchronously, so neither step can be pending.
fn stage_frame<S: AsyncRead + AsyncWrite + Unpin>(
    codec: &mut WebSocket<S>,
    cx: &mut Context<'_>,
    frame: Frame,
) -> yawc::Result<()> {
    let mut sink = Pin::new(codec);
    match sink.as_mut().poll_ready(cx) {
        Poll::Ready(result) => result?,
        Poll::Pending => return Err(unexpected_pending()),
    }
    sink.as_mut().start_send(frame)?;
    flush_codec(sink, cx)
}

fn flush_codec<S: AsyncRead + AsyncWrite + Unpin>(
    sink: Pin<&mut WebSocket<S>>,
    cx: &mut Context<'_>,
) -> yawc::Result<()> {
    match sink.poll_flush(cx) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(unexpected_pending()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketState {
    Open,
    Closing,
    Terminated,
}

pub(crate) enum BrowserRead {
    Frame(Frame),
    NextBatch,
    Closed,
}

#[derive(PartialEq, Eq)]
enum ReadBatch {
    Ready,
    HasFrame,
    Prefetched,
}

const READ_AHEAD_LIMIT: usize = 8 * 1024;

pub(crate) struct BrowserTransport<S> {
    codec: RefCell<WebSocket<ClientSocket<S>>>,
    socket: Rc<RefCell<ClientIo<S>>>,
    task: RefCell<Option<Waker>>,
    state: Cell<SocketState>,
    local_close: Cell<Option<BrowserClose>>,
    shares_deflated_frames: bool,
}

struct ClientIo<S> {
    socket: S,
    pending: BytesMut,
    hard_limit: usize,
    last_input: Instant,
    read_batch: ReadBatch,
    next_read: Bytes,
}

impl<S: AsyncWrite + Unpin> ClientIo<S> {
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.pending.is_empty() {
            let written =
                std::task::ready!(Pin::new(&mut self.socket).poll_write(cx, &self.pending))?;
            if written == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.pending.advance(written);
        }
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn stage(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> io::Result<usize> {
        if self.hard_limit != 0 && self.pending.len() > self.hard_limit {
            return Err(io::Error::other(
                "WebSocket native send queue exceeded its limit",
            ));
        }
        let written = match self.poll_drain(cx) {
            Poll::Ready(Ok(())) => match Pin::new(&mut self.socket).poll_write(cx, bytes) {
                Poll::Ready(result) => result?,
                Poll::Pending => 0,
            },
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Pending => 0,
        };
        self.pending.extend_from_slice(&bytes[written..]);
        Ok(bytes.len())
    }
}

struct ClientSocket<S>(Rc<RefCell<ClientIo<S>>>);

impl<S: AsyncRead + Unpin> AsyncRead for ClientSocket<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut socket = self.0.borrow_mut();
        if socket.read_batch == ReadBatch::Prefetched {
            return Poll::Pending;
        }
        if !socket.next_read.is_empty() {
            let count = buf.remaining().min(socket.next_read.len());
            buf.put_slice(&socket.next_read.split_to(count));
            return Poll::Ready(Ok(()));
        }
        if socket.read_batch == ReadBatch::HasFrame && buf.remaining() > 0 {
            socket.read_batch = ReadBatch::Ready;
            // A real I/O wait already returns to the runtime. Only hold bytes
            // from an immediately ready read, before the codec can process them.
            let mut storage = [MaybeUninit::uninit(); READ_AHEAD_LIMIT];
            let mut next = ReadBuf::uninit(&mut storage[..buf.remaining().min(READ_AHEAD_LIMIT)]);
            std::task::ready!(Pin::new(&mut socket.socket).poll_read(cx, &mut next))?;
            if next.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
            socket.last_input = Instant::now();
            socket.next_read = Bytes::copy_from_slice(next.filled());
            socket.read_batch = ReadBatch::Prefetched;
            return Poll::Pending;
        }
        let before = buf.filled().len();
        let result = Pin::new(&mut socket.socket).poll_read(cx, buf);
        if buf.filled().len() > before {
            socket.last_input = Instant::now();
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for ClientSocket<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(self.0.borrow_mut().stage(cx, bytes))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The codec hands off encoded bytes synchronously; the socket loop
        // flushes staged bytes independently of reads and the codec.
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.0.borrow_mut();
        std::task::ready!(state.poll_drain(cx))?;
        Pin::new(&mut state.socket).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> BrowserTransport<S> {
    pub(crate) fn new(
        socket: S,
        extension: Option<&str>,
        shared_message_limit: usize,
        hard_write_limit: usize,
    ) -> yawc::Result<Rc<Self>> {
        let socket = Rc::new(RefCell::new(ClientIo {
            socket,
            pending: BytesMut::new(),
            hard_limit: hard_write_limit,
            last_input: Instant::now(),
            read_batch: ReadBatch::Ready,
            next_read: Bytes::new(),
        }));
        // The inflater checks an exclusive boundary; the shared Bun limit is inclusive.
        let limit = shared_message_limit.saturating_add(1);
        let codec = WebSocket::from_stream_with_extensions(
            ClientSocket(Rc::clone(&socket)),
            Role::Server,
            extension,
            codec_options(limit),
        )?;
        Ok(Rc::new(Self {
            codec: RefCell::new(codec),
            socket,
            task: RefCell::new(None),
            state: Cell::new(SocketState::Open),
            local_close: Cell::new(None),
            shares_deflated_frames: extension == Some(PERMESSAGE_DEFLATE),
        }))
    }

    pub(crate) fn poll_frame(&self, cx: &mut Context<'_>) -> Poll<yawc::Result<BrowserRead>> {
        self.task.replace(Some(cx.waker().clone()));
        if self.state.get() != SocketState::Open {
            return Poll::Ready(Ok(BrowserRead::Closed));
        }
        if let Poll::Ready(Err(error)) = self.socket.borrow_mut().poll_drain(cx) {
            return Poll::Ready(Err(error.into()));
        }
        let mut codec = self.codec.borrow_mut();
        let result = match codec.poll_next_frame(cx) {
            Poll::Ready(result) => result,
            Poll::Pending => {
                let mut socket = self.socket.borrow_mut();
                if socket.read_batch == ReadBatch::Prefetched {
                    socket.read_batch = ReadBatch::Ready;
                    return Poll::Ready(Ok(BrowserRead::NextBatch));
                }
                return Poll::Pending;
            }
        };
        if let Ok(frame) = &result {
            self.socket.borrow_mut().read_batch = ReadBatch::HasFrame;
            match frame.opcode() {
                OpCode::Ping => {
                    // The codec stages the owed pong when the sink is driven.
                    if let Poll::Ready(Err(error)) = Pin::new(&mut *codec).poll_ready(cx) {
                        return Poll::Ready(Err(error));
                    }
                }
                OpCode::Close => {
                    // Stages the protocol's own close acknowledgement, without
                    // waiting for more input after the application retires it.
                    let _ = codec.poll_next_frame(cx);
                    self.state.set(SocketState::Closing);
                }
                _ => {}
            }
        }
        Poll::Ready(result.map(BrowserRead::Frame))
    }

    pub(crate) fn ping(&self) -> yawc::Result<()> {
        self.queue_frame(Frame::ping(&b""[..]))
    }

    pub(crate) fn last_input(&self) -> Instant {
        self.socket.borrow().last_input
    }

    pub(crate) fn local_close(&self) -> Option<BrowserClose> {
        self.local_close.get()
    }

    pub(crate) async fn finish(&self) {
        if self.state.get() == SocketState::Closing {
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                poll_fn(|cx| self.socket.borrow_mut().poll_drain(cx)),
            )
            .await;
        }
    }

    fn queue_frame(&self, frame: Frame) -> yawc::Result<()> {
        let task = self.task.borrow().clone();
        let mut cx = Context::from_waker(task.as_ref().unwrap_or(Waker::noop()));
        stage_frame(&mut self.codec.borrow_mut(), &mut cx, frame)?;
        self.wake_if_buffered(task);
        Ok(())
    }

    /// Stages a frame the shared encoder already built, after any control
    /// frames the codec owes, so the socket writes them in the order the
    /// codec would have.
    fn queue_encoded(&self, frame: &[u8]) -> yawc::Result<()> {
        let task = self.task.borrow().clone();
        let mut cx = Context::from_waker(task.as_ref().unwrap_or(Waker::noop()));
        {
            let mut codec = self.codec.borrow_mut();
            let mut sink = Pin::new(&mut *codec);
            match sink.as_mut().poll_ready(&mut cx) {
                Poll::Ready(result) => result?,
                Poll::Pending => return Err(unexpected_pending()),
            }
            flush_codec(sink, &mut cx)?;
        }
        self.socket.borrow_mut().stage(&mut cx, frame)?;
        self.wake_if_buffered(task);
        Ok(())
    }

    fn wake_if_buffered(&self, task: Option<Waker>) {
        if self.buffered_amount() > 0
            && let Some(task) = task
        {
            task.wake();
        }
    }

    fn sent_or_queued(&self, bytes: usize) -> SendResult {
        if self.buffered_amount() == 0 {
            SendResult::Sent(bytes)
        } else {
            SendResult::Queued
        }
    }

    fn wake(&self) {
        if let Some(task) = self.task.borrow().as_ref() {
            task.wake_by_ref();
        }
    }
}

fn unexpected_pending() -> WebSocketError {
    io::Error::other("WebSocket codec did not finish staging an outbound frame").into()
}

impl<S: AsyncRead + AsyncWrite + Unpin> PrimaryTransport for BrowserTransport<S> {
    fn send(&self, payload: Bytes) -> SendResult {
        if self.state.get() != SocketState::Open {
            return SendResult::Dropped;
        }
        let bytes = payload.len();
        if self.queue_frame(Frame::text(payload)).is_err() {
            self.terminate();
            return SendResult::Dropped;
        }
        self.sent_or_queued(bytes)
    }

    fn send_broadcast(&self, message: &BroadcastText<'_>) -> SendResult {
        if !self.shares_deflated_frames {
            return self.send(message.payload.clone());
        }
        if self.state.get() != SocketState::Open {
            return SendResult::Dropped;
        }
        let Some(frame) = message.deflated_frame() else {
            return self.send(message.payload.clone());
        };
        if self.queue_encoded(frame).is_err() {
            self.terminate();
            return SendResult::Dropped;
        }
        self.sent_or_queued(message.payload.len())
    }

    fn buffered_amount(&self) -> usize {
        self.socket.borrow().pending.len()
    }

    fn close(&self, close: BrowserClose) {
        if self.state.get() != SocketState::Open {
            return;
        }
        if self
            .queue_frame(Frame::close(CloseCode::from(close.code), close.reason))
            .is_err()
        {
            self.terminate();
            return;
        }
        self.local_close.set(Some(close));
        self.state.set(SocketState::Closing);
        self.wake();
    }

    fn terminate(&self) {
        self.state.set(SocketState::Terminated);
        self.socket.borrow_mut().pending.clear();
        self.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    async fn wire_bytes(
        extension: Option<&str>,
        send: impl FnOnce(&BrowserTransport<DuplexStream>) -> SendResult,
    ) -> Vec<u8> {
        let (socket, mut client) = duplex(1 << 22);
        let peer = BrowserTransport::new(socket, extension, 1 << 22, 1 << 22).unwrap();
        assert!(matches!(send(&peer), SendResult::Sent(_)));
        drop(peer);
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        wire
    }

    /// The opcode byte and inflated text of the one server frame in `wire`.
    fn inflate_frame(wire: &[u8]) -> (u8, Vec<u8>) {
        let (length, start) = match wire[1] {
            126 => (usize::from(u16::from_be_bytes([wire[2], wire[3]])), 4),
            127 => (
                usize::try_from(u64::from_be_bytes(wire[2..10].try_into().unwrap())).unwrap(),
                10,
            ),
            length => (usize::from(length), 2),
        };
        assert_eq!(wire.len(), start + length, "one complete frame");
        let mut payload = wire[start..].to_vec();
        if wire[0] & 0x40 == 0 {
            return (wire[0], payload);
        }
        // RFC 7692 omits the empty block at the end of a compressed message.
        payload.extend_from_slice(&[0, 0, 0xff, 0xff]);
        let mut text = Vec::with_capacity(1 << 20);
        flate2::Decompress::new(false)
            .decompress_vec(&payload, &mut text, flate2::FlushDecompress::Sync)
            .unwrap();
        (wire[0], text)
    }

    #[tokio::test]
    async fn broadcast_frames_carry_the_same_message_as_each_sockets_own_frame() {
        let mut state = 0x9e37_79b9_u32;
        let noise: Vec<u8> = (0..70_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                b'a' + (state >> 24) as u8 % 26
            })
            .collect();
        let payloads = [
            Bytes::new(),
            Bytes::from_static(br#"{"type":"chat-messages","messages":[]}"#),
            Bytes::from(r#"{"row":"compressible"}"#.repeat(10_000)),
            Bytes::from(noise),
        ];
        let encoder = SharedDeflate::default();
        for payload in &payloads {
            let direct =
                wire_bytes(Some(PERMESSAGE_DEFLATE), |peer| peer.send(payload.clone())).await;
            let shared = wire_bytes(Some(PERMESSAGE_DEFLATE), |peer| {
                peer.send_broadcast(&BroadcastText::new(payload, &encoder))
            })
            .await;
            assert_eq!(inflate_frame(&direct), (0xc1, payload.to_vec()));
            assert_eq!(inflate_frame(&shared), (0xc1, payload.to_vec()));
            let plain = wire_bytes(None, |peer| {
                peer.send_broadcast(&BroadcastText::new(payload, &encoder))
            })
            .await;
            assert_eq!(
                plain,
                wire_bytes(None, |peer| peer.send(payload.clone())).await
            );
            assert_eq!(inflate_frame(&plain), (0x81, payload.to_vec()));
        }
        // Sockets without deflate never ask for the shared encoding.
        assert_eq!(encoder.encoded.get(), payloads.len());
    }

    #[test]
    fn distinguishes_closed_dropped_queued_and_delivered_direct_json_sends() {
        let payload = Bytes::from_static(br#"{"type":"direct"}"#);
        let (socket, _client) = duplex(1024);
        let sent = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
        assert_eq!(sent.send(payload.clone()), SendResult::Sent(payload.len()));
        sent.close(BrowserClose {
            code: 1001,
            reason: "Closing",
        });
        assert_eq!(sent.send(payload.clone()), SendResult::Dropped);

        let (socket, _client) = duplex(1);
        let queued = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
        assert_eq!(queued.send(payload.clone()), SendResult::Queued);
        assert!(queued.buffered_amount() > 0);

        let (socket, client) = duplex(1024);
        drop(client);
        let dropped = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
        assert_eq!(dropped.state.get(), SocketState::Open);
        assert_eq!(dropped.send(payload), SendResult::Dropped);
        assert_eq!(dropped.state.get(), SocketState::Terminated);
    }

    #[tokio::test]
    async fn counts_only_encoded_bytes_that_the_client_socket_did_not_accept() {
        let (socket, mut client) = duplex(16);
        let peer = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
        let data = Bytes::from(vec![b'a'; 80]);
        assert_eq!(peer.send(data.clone()), SendResult::Queued);
        assert_eq!(peer.buffered_amount(), 66);

        let read = async {
            let mut wire = [0; 82];
            client.read_exact(&mut wire).await.unwrap();
            assert_eq!(&wire[..2], &[0x81, 80]);
            assert_eq!(&wire[2..], data.as_ref());
        };
        let drain = poll_fn(|cx| peer.socket.borrow_mut().poll_drain(cx));
        let (_, drained) = tokio::join!(read, drain);
        drained.unwrap();
        assert_eq!(peer.buffered_amount(), 0);
    }

    #[test]
    fn bases_backpressure_on_compressed_wire_bytes() {
        let (socket, _client) = duplex(1);
        let peer = BrowserTransport::new(
            socket,
            Some("permessage-deflate; client_no_context_takeover; server_no_context_takeover"),
            65_535,
            65_535,
        )
        .unwrap();
        let data = Bytes::from(vec![b'x'; 32_768]);
        assert_eq!(peer.send(data), SendResult::Queued);
        assert!(peer.buffered_amount() < 1024);
    }

    #[tokio::test]
    async fn preserves_control_ping_payload_and_named_application_close() {
        let (socket, mut client) = duplex(1024);
        let peer = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
        let mask = [1, 2, 3, 4];
        client
            .write_all(&[
                0x89,
                0x83,
                1,
                2,
                3,
                4,
                b'a' ^ mask[0],
                b'b' ^ mask[1],
                b'c' ^ mask[2],
            ])
            .await
            .unwrap();
        let BrowserRead::Frame(ping) = poll_fn(|cx| peer.poll_frame(cx)).await.unwrap() else {
            panic!("expected a ping frame");
        };
        assert_eq!(ping.opcode(), OpCode::Ping);
        assert_eq!(ping.payload(), &Bytes::from_static(b"abc"));

        let mut pong = [0; 5];
        client.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"\x8a\x03abc");

        peer.ping().unwrap();
        let mut automatic = [0; 2];
        client.read_exact(&mut automatic).await.unwrap();
        assert_eq!(&automatic, b"\x89\x00");

        peer.close(BrowserClose {
            code: 4001,
            reason: "AUTH_REVOKED",
        });
        peer.finish().await;
        let mut close = [0; 16];
        client.read_exact(&mut close).await.unwrap();
        assert_eq!(&close, b"\x88\x0e\x0f\xa1AUTH_REVOKED");
    }
}
