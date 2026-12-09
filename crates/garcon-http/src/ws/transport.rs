//! Browser framing and client-facing outbound buffering.

use std::cell::{Cell, OnceCell, RefCell};
use std::future::poll_fn;
use std::io;
use std::mem::MaybeUninit;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use flate2::{Compress, Compression, FlushCompress};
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

/// The only permessage-deflate response the server gives, whatever window the
/// client offered, as Bun does. Every compressing peer therefore reads the same
/// stateless 15-bit-window raw deflate, so one compressed broadcast frame
/// serves them all.
pub(super) const PERMESSAGE_DEFLATE: &str =
    "permessage-deflate; client_no_context_takeover; server_no_context_takeover";

const DEFLATE_TAIL: [u8; 4] = [0, 0, 0xff, 0xff];

pub(crate) trait PrimaryTransport {
    fn send(&self, payload: Bytes) -> SendResult;
    fn send_broadcast(&self, message: &BroadcastMessage<'_>) -> SendResult {
        self.send(message.payload.clone())
    }
    fn buffered_amount(&self) -> usize;
    fn close(&self, close: BrowserClose);
    fn terminate(&self);
}

/// Deflate state reused across broadcasts and reset for each message.
#[derive(Default)]
pub(crate) struct BroadcastDeflate(RefCell<Option<Compress>>);

impl BroadcastDeflate {
    fn frame(&self, payload: &[u8]) -> Option<Bytes> {
        let mut state = self.0.borrow_mut();
        let deflate = state.get_or_insert_with(|| Compress::new(Compression::default(), false));
        deflate.reset();
        let mut output = Vec::with_capacity(payload.len() / 2 + 1024);
        loop {
            let consumed = deflate.total_in() as usize;
            output.reserve(1024);
            deflate
                .compress_vec(&payload[consumed..], &mut output, FlushCompress::Sync)
                .ok()?;
            // A sync flush is complete once it returns with output space to spare.
            if deflate.total_in() == payload.len() as u64 && output.len() < output.capacity() {
                break;
            }
        }
        Some(text_frame(true, output.strip_suffix(&DEFLATE_TAIL)?))
    }
}

/// One text message published to many peers. Each encoding is framed at most
/// once, when the first open peer that reads it is sent the message.
pub(crate) struct BroadcastMessage<'a> {
    payload: &'a Bytes,
    deflate: &'a BroadcastDeflate,
    plain: OnceCell<Bytes>,
    compressed: OnceCell<Option<Bytes>>,
}

impl<'a> BroadcastMessage<'a> {
    pub(crate) fn new(payload: &'a Bytes, deflate: &'a BroadcastDeflate) -> Self {
        Self {
            payload,
            deflate,
            plain: OnceCell::new(),
            compressed: OnceCell::new(),
        }
    }

    fn frame(&self, compressed: bool) -> Option<&Bytes> {
        if compressed {
            self.compressed
                .get_or_init(|| self.deflate.frame(self.payload))
                .as_ref()
        } else {
            Some(self.plain.get_or_init(|| text_frame(false, self.payload)))
        }
    }
}

/// Frames a whole unmasked server text message as the codec does.
fn text_frame(compressed: bool, payload: &[u8]) -> Bytes {
    let mut frame = BytesMut::with_capacity(10 + payload.len());
    frame.put_u8(if compressed { 0xc1 } else { 0x81 });
    match payload.len() {
        len @ ..126 => frame.put_u8(len as u8),
        len @ ..65_536 => {
            frame.put_u8(126);
            frame.put_u16(len as u16);
        }
        len => {
            frame.put_u8(127);
            frame.put_u64(len as u64);
        }
    }
    frame.put_slice(payload);
    frame.freeze()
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
    deflate: bool,
    task: RefCell<Option<Waker>>,
    state: Cell<SocketState>,
    local_close: Cell<Option<BrowserClose>>,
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
        deflate: bool,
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
        let options = Options::default()
            .with_limits(limit, limit)
            .with_utf8()
            .with_balanced_compression()
            .with_compression_threshold(0);
        let codec = WebSocket::from_stream_with_extensions(
            ClientSocket(Rc::clone(&socket)),
            Role::Server,
            deflate.then_some(PERMESSAGE_DEFLATE),
            options,
        )?;
        Ok(Rc::new(Self {
            codec: RefCell::new(codec),
            socket,
            deflate,
            task: RefCell::new(None),
            state: Cell::new(SocketState::Open),
            local_close: Cell::new(None),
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

    /// Queues one binary message, as Wisp packets travel. Returns false when the
    /// socket is no longer open.
    pub(crate) fn send_binary(&self, payload: Bytes) -> bool {
        if self.state.get() != SocketState::Open {
            return false;
        }
        if self.queue_frame(Frame::binary(payload)).is_err() {
            self.terminate();
            return false;
        }
        true
    }

    /// Writes queued output without reading, for a caller that has paused input.
    pub(crate) fn poll_drain(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.task.replace(Some(cx.waker().clone()));
        self.socket.borrow_mut().poll_drain(cx)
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
        let mut codec = self.codec.borrow_mut();
        let mut sink = Pin::new(&mut *codec);
        match sink.as_mut().poll_ready(&mut cx) {
            Poll::Ready(result) => result?,
            Poll::Pending => return Err(unexpected_pending()),
        }
        sink.as_mut().start_send(frame)?;
        match sink.poll_flush(&mut cx) {
            Poll::Ready(result) => result?,
            Poll::Pending => return Err(unexpected_pending()),
        }
        self.wake_to_drain(task);
        Ok(())
    }

    /// Stages a frame encoded outside the codec, after any control frames the
    /// codec owes. The codec hands each frame it encodes to `ClientIo` before
    /// returning, so these bytes never land inside one of its frames.
    fn queue_encoded(&self, frame: &[u8]) -> yawc::Result<()> {
        let task = self.task.borrow().clone();
        let mut cx = Context::from_waker(task.as_ref().unwrap_or(Waker::noop()));
        match Pin::new(&mut *self.codec.borrow_mut()).poll_ready(&mut cx) {
            Poll::Ready(result) => result?,
            Poll::Pending => return Err(unexpected_pending()),
        }
        self.socket.borrow_mut().stage(&mut cx, frame)?;
        self.wake_to_drain(task);
        Ok(())
    }

    fn wake_to_drain(&self, task: Option<Waker>) {
        if self.buffered_amount() > 0
            && let Some(task) = task
        {
            task.wake();
        }
    }

    fn deliver(&self, bytes: usize, queue: impl FnOnce() -> yawc::Result<()>) -> SendResult {
        if self.state.get() != SocketState::Open {
            return SendResult::Dropped;
        }
        if queue().is_err() {
            self.terminate();
            return SendResult::Dropped;
        }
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

fn compression_failed() -> WebSocketError {
    io::Error::other("WebSocket broadcast compression failed").into()
}

impl<S: AsyncRead + AsyncWrite + Unpin> PrimaryTransport for BrowserTransport<S> {
    fn send(&self, payload: Bytes) -> SendResult {
        self.deliver(payload.len(), || self.queue_frame(Frame::text(payload)))
    }

    fn send_broadcast(&self, message: &BroadcastMessage<'_>) -> SendResult {
        self.deliver(message.payload.len(), || {
            let frame = message.frame(self.deflate).ok_or_else(compression_failed)?;
            self.queue_encoded(frame)
        })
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
    use flate2::{Decompress, FlushDecompress};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    #[derive(Debug, PartialEq)]
    struct WireFrame {
        raw: Vec<u8>,
        head: u8,
        payload: Vec<u8>,
    }

    async fn next_frame(client: &mut DuplexStream) -> WireFrame {
        let mut raw = vec![0; 2];
        client.read_exact(&mut raw).await.unwrap();
        assert_eq!(raw[1] & 0x80, 0, "server frames are unmasked");
        let extended = match raw[1] {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        raw.resize(2 + extended, 0);
        client.read_exact(&mut raw[2..]).await.unwrap();
        let length = match extended {
            0 => usize::from(raw[1]),
            _ => raw[2..]
                .iter()
                .fold(0, |length, byte| length << 8 | usize::from(*byte)),
        };
        let start = raw.len();
        raw.resize(start + length, 0);
        client.read_exact(&mut raw[start..]).await.unwrap();
        WireFrame {
            head: raw[0],
            payload: raw[start..].to_vec(),
            raw,
        }
    }

    /// Inflates one message with fresh state, as a no-context-takeover peer does.
    fn inflate(compressed: &[u8]) -> Vec<u8> {
        let input = [compressed, &DEFLATE_TAIL].concat();
        let mut output = Vec::with_capacity(1 << 20);
        Decompress::new(false)
            .decompress_vec(&input, &mut output, FlushDecompress::Sync)
            .unwrap();
        output
    }

    /// Empty, 100 B, 16 KB and 60 KB multibyte text, and 100 KB of noise whose
    /// compressed frame needs a 64-bit length.
    fn broadcast_payloads() -> Vec<Bytes> {
        let text = "Grüße, garçon ✓ ";
        let mut seed = 0x2545_f491_u32;
        let noise: String = (0..100_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                char::from(b'0' + (seed >> 16) as u8 % 64)
            })
            .collect();
        vec![
            Bytes::new(),
            Bytes::from(text.repeat(5)),
            Bytes::from(text.repeat(800)),
            Bytes::from(text.repeat(2_900)),
            Bytes::from(noise),
        ]
    }

    #[tokio::test]
    async fn shares_one_deflate_frame_and_frames_plain_peers_as_the_codec_does() {
        let deflate = BroadcastDeflate::default();
        let (socket, mut first) = duplex(1 << 20);
        let first_peer = BrowserTransport::new(socket, true, 1 << 20, 0).unwrap();
        let (socket, mut second) = duplex(1 << 20);
        let second_peer = BrowserTransport::new(socket, true, 1 << 20, 0).unwrap();
        let (socket, mut plain) = duplex(1 << 20);
        let plain_peer = BrowserTransport::new(socket, false, 1 << 20, 0).unwrap();
        let (socket, mut direct) = duplex(1 << 20);
        let direct_peer = BrowserTransport::new(socket, false, 1 << 20, 0).unwrap();
        let mut heads = Vec::new();
        for payload in broadcast_payloads() {
            let message = BroadcastMessage::new(&payload, &deflate);
            for peer in [&first_peer, &second_peer, &plain_peer] {
                assert_eq!(
                    peer.send_broadcast(&message),
                    SendResult::Sent(payload.len())
                );
            }
            assert_eq!(
                direct_peer.send(payload.clone()),
                SendResult::Sent(payload.len())
            );

            let compressed = next_frame(&mut first).await;
            assert_eq!(compressed.head, 0xc1);
            assert_eq!(inflate(&compressed.payload), payload);
            assert_eq!(next_frame(&mut second).await, compressed);
            heads.push(compressed.raw[1]);

            let uncompressed = next_frame(&mut plain).await;
            assert_eq!(uncompressed.head, 0x81);
            assert_eq!(uncompressed.payload, payload);
            assert_eq!(next_frame(&mut direct).await, uncompressed);
        }
        assert_eq!(heads.first(), Some(&1));
        assert_eq!(heads.last(), Some(&127));
    }

    #[test]
    fn compresses_a_broadcast_only_once_an_open_deflate_peer_reads_it() {
        let deflate = BroadcastDeflate::default();
        let payload = Bytes::from_static(br#"{"type":"broadcast"}"#);
        let message = BroadcastMessage::new(&payload, &deflate);
        let (socket, _plain) = duplex(1024);
        let plain = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
        let (socket, _closed) = duplex(1024);
        let closed = BrowserTransport::new(socket, true, 1024, 1024).unwrap();
        closed.close(BrowserClose {
            code: 1001,
            reason: "Closing",
        });
        assert_eq!(
            plain.send_broadcast(&message),
            SendResult::Sent(payload.len())
        );
        assert_eq!(closed.send_broadcast(&message), SendResult::Dropped);
        assert!(message.compressed.get().is_none());

        let (socket, _open) = duplex(1024);
        let open = BrowserTransport::new(socket, true, 1024, 1024).unwrap();
        assert_eq!(
            open.send_broadcast(&message),
            SendResult::Sent(payload.len())
        );
        assert!(message.compressed.get().is_some_and(Option::is_some));
    }

    #[tokio::test]
    async fn interleaves_shared_frames_with_codec_frames_for_a_deflate_client() {
        let deflate = BroadcastDeflate::default();
        let (socket, client) = duplex(1 << 20);
        let peer = BrowserTransport::new(socket, true, 1 << 20, 0).unwrap();
        let mut client = WebSocket::from_stream_with_extensions(
            client,
            Role::Client,
            Some(PERMESSAGE_DEFLATE),
            Options::default()
                .with_limits(1 << 20, 1 << 20)
                .with_utf8()
                .with_balanced_compression(),
        )
        .unwrap();
        let payloads = broadcast_payloads();
        let reply = Bytes::from_static(br#"{"type":"reply"}"#);
        for payload in &payloads {
            assert_eq!(peer.send(reply.clone()), SendResult::Sent(reply.len()));
            let message = BroadcastMessage::new(payload, &deflate);
            assert_eq!(
                peer.send_broadcast(&message),
                SendResult::Sent(payload.len())
            );
        }
        peer.ping().unwrap();
        peer.close(BrowserClose {
            code: 4001,
            reason: "AUTH_REVOKED",
        });
        let late = BroadcastMessage::new(&reply, &deflate);
        assert_eq!(peer.send_broadcast(&late), SendResult::Dropped);

        for payload in &payloads {
            let direct = client.next_frame().await.unwrap();
            assert_eq!((direct.opcode(), direct.payload()), (OpCode::Text, &reply));
            let shared = client.next_frame().await.unwrap();
            assert_eq!((shared.opcode(), shared.payload()), (OpCode::Text, payload));
        }
        assert_eq!(client.next_frame().await.unwrap().opcode(), OpCode::Ping);
        let close = client.next_frame().await.unwrap();
        assert_eq!(close.opcode(), OpCode::Close);
        assert_eq!(close.close_code(), Some(CloseCode::from(4001)));
    }

    #[test]
    fn terminates_a_peer_whose_shared_broadcasts_exceed_the_hard_write_limit() {
        let deflate = BroadcastDeflate::default();
        let (socket, _client) = duplex(1);
        let peer = BrowserTransport::new(socket, false, 4096, 1024).unwrap();
        let payload = Bytes::from(vec![b'x'; 2048]);
        let message = BroadcastMessage::new(&payload, &deflate);
        assert_eq!(peer.send_broadcast(&message), SendResult::Queued);
        assert_eq!(peer.buffered_amount(), 4 + 2048 - 1);
        assert_eq!(peer.send_broadcast(&message), SendResult::Dropped);
        assert_eq!(peer.state.get(), SocketState::Terminated);
        assert_eq!(peer.buffered_amount(), 0);
    }

    #[test]
    fn distinguishes_closed_dropped_queued_and_delivered_direct_json_sends() {
        let payload = Bytes::from_static(br#"{"type":"direct"}"#);
        let (socket, _client) = duplex(1024);
        let sent = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
        assert_eq!(sent.send(payload.clone()), SendResult::Sent(payload.len()));
        sent.close(BrowserClose {
            code: 1001,
            reason: "Closing",
        });
        assert_eq!(sent.send(payload.clone()), SendResult::Dropped);

        let (socket, _client) = duplex(1);
        let queued = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
        assert_eq!(queued.send(payload.clone()), SendResult::Queued);
        assert!(queued.buffered_amount() > 0);

        let (socket, client) = duplex(1024);
        drop(client);
        let dropped = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
        assert_eq!(dropped.state.get(), SocketState::Open);
        assert_eq!(dropped.send(payload), SendResult::Dropped);
        assert_eq!(dropped.state.get(), SocketState::Terminated);
    }

    #[tokio::test]
    async fn counts_only_encoded_bytes_that_the_client_socket_did_not_accept() {
        let (socket, mut client) = duplex(16);
        let peer = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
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
        let peer = BrowserTransport::new(socket, true, 65_535, 65_535).unwrap();
        let data = Bytes::from(vec![b'x'; 32_768]);
        assert_eq!(peer.send(data), SendResult::Queued);
        assert!(peer.buffered_amount() < 1024);
    }

    #[tokio::test]
    async fn preserves_control_ping_payload_and_named_application_close() {
        let (socket, mut client) = duplex(1024);
        let peer = BrowserTransport::new(socket, false, 1024, 1024).unwrap();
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
