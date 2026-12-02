//! The native WebSocket transport of the adapters, on tokio-tungstenite. The
//! original has this part from Bun: a socket that queues writes, reports the
//! bytes still queued, and closes with code 1000 or terminates.

use std::cell::Cell;
use std::collections::VecDeque;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::poll_fn;
use futures::{Sink, SinkExt, Stream, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::task::spawn_local;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error as WebSocketError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_util::sync::CancellationToken;

use garcon_base::event_loop::{microtask_hop, yield_to_event_loop};
use garcon_base::log::create_logger;
use garcon_base::panic_containment::contain_sync;

use super::connection::{NoiseConnection, NoiseFrame, NoiseTransport, RejectedWrite};
use super::errors::NoiseErrorCode;
use super::options::MAX_FRAME_BYTES;

/// `maxPayloadLength: MAX_FRAME_BYTES` of the dedicated listener. The client
/// bounds what it reads the same way, before the connection sees it.
pub(super) fn frame_limit() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES))
}

/// The dedicated listener's `backpressureLimit` with `closeOnBackpressureLimit`.
const BACKPRESSURE_LIMIT: usize = 128 * 1024 * 1024;
/// How long our close frame waits for the peer's before the socket is dropped.
const CLOSE_HANDSHAKE: std::time::Duration = std::time::Duration::from_secs(30);

/// Which side the stream serves: only the dedicated listener has a
/// `backpressureLimit` that closes a socket.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Client,
    Server,
}

enum Outbound {
    Frame(Vec<u8>),
    Close,
}

enum Activity {
    Flushed(Result<(), WebSocketError>),
    Outgoing(Option<Outbound>),
    Incoming(Option<Result<Message, WebSocketError>>),
}

/// Why the driver left the loop that serves the connection.
enum End {
    /// The connection is finished and reported an error; the socket is only dropped.
    Aborted,
    /// The connection is finished and closed well; the socket closes with code 1000.
    Closing,
    /// The peer sent its close frame, which Bun reports as a `close` event.
    PeerClosed,
    Failed(NoiseErrorCode),
}

pub(super) struct WebSocketTransport {
    outgoing: UnboundedSender<Outbound>,
    aborted: CancellationToken,
    buffered: Rc<WriteBuffer>,
}

#[derive(Default)]
struct WriteBuffer {
    /// Wire bytes handed to `write` and not yet flushed to the socket.
    bytes: Cell<usize>,
    drain: Notify,
}

impl WebSocketTransport {
    /// Starts driving `stream` for `socket` and returns the transport to attach.
    pub(super) fn start<S>(
        socket: Rc<NoiseConnection>,
        stream: WebSocketStream<S>,
        side: Side,
    ) -> Rc<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + 'static,
    {
        let (outgoing, signals) = unbounded();
        let buffered = Rc::new(WriteBuffer::default());
        let aborted = CancellationToken::new();
        spawn_local(drive(
            socket,
            stream,
            signals,
            Rc::clone(&buffered),
            aborted.clone(),
            side,
        ));
        Rc::new(Self {
            outgoing,
            buffered,
            aborted,
        })
    }
}

impl NoiseTransport for WebSocketTransport {
    fn buffered_amount(&self) -> usize {
        self.buffered.bytes.get()
    }

    fn write_drain(&self) -> Option<&Notify> {
        Some(&self.buffered.drain)
    }

    fn write(&self, frame: Vec<u8>) -> Result<(), RejectedWrite> {
        let length = frame.len();
        self.outgoing
            .unbounded_send(Outbound::Frame(frame))
            .map_err(|_| RejectedWrite)?;
        self.buffered.bytes.set(self.buffered.bytes.get() + length);
        Ok(())
    }

    fn close(&self) {
        let _ = self.outgoing.unbounded_send(Outbound::Close);
    }

    fn abort(&self) {
        self.aborted.cancel();
    }
}

/// How a failed stream reaches the connection. Once the socket is open, Bun
/// reports every failure only as a `close` event, on either side: a reset, a
/// bare end of stream, a protocol violation, and a close frame alike. An
/// oversized message is delivered to the connection before Bun closes it.
fn failure(error: &WebSocketError) -> NoiseErrorCode {
    match error {
        WebSocketError::Capacity(_) => NoiseErrorCode::ProtocolError,
        _ => NoiseErrorCode::TransportClosed,
    }
}

/// Hands every queued frame to the socket. What is left when the socket would
/// block stays in the sink, so a poll that is dropped loses nothing.
fn flush<S>(
    writer: &mut futures::stream::SplitSink<WebSocketStream<S>, Message>,
    pending: &mut VecDeque<Vec<u8>>,
    flushing_bytes: &mut usize,
    cx: &mut Context<'_>,
) -> Poll<Result<(), WebSocketError>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut sink = Pin::new(writer);
    while let Some(frame) = pending.pop_front() {
        match sink.as_mut().poll_ready(cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Pending => {
                pending.push_front(frame);
                return Poll::Pending;
            }
        }
        *flushing_bytes += frame.len();
        if let Err(error) = sink
            .as_mut()
            .start_send(Message::Binary(Bytes::from(frame)))
        {
            return Poll::Ready(Err(error));
        }
    }
    sink.poll_flush(cx)
}

/// Reads until the peer's close frame.
async fn peer_close<S>(reader: &mut futures::stream::SplitStream<WebSocketStream<S>>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    while let Some(Ok(message)) = reader.next().await {
        if matches!(message, Message::Close(_)) {
            break;
        }
    }
}

async fn drive<S>(
    socket: Rc<NoiseConnection>,
    stream: WebSocketStream<S>,
    mut signals: UnboundedReceiver<Outbound>,
    buffered: Rc<WriteBuffer>,
    aborted: CancellationToken,
    side: Side,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut writer, mut reader) = stream.split();
    let mut pending = VecDeque::new();
    let mut flushing_bytes = 0;
    let mut closing = false;
    let mut read_first = false;
    let mut handler_panic = None;
    let end = loop {
        let can_flush = !pending.is_empty() || flushing_bytes != 0;
        let next = poll_fn(|cx| {
            let mut incoming =
                |cx: &mut Context<'_>| Pin::new(&mut reader).poll_next(cx).map(Activity::Incoming);
            // Give each direction a turn under sustained bidirectional traffic.
            if read_first && let Poll::Ready(activity) = incoming(cx) {
                return Poll::Ready(activity);
            }
            if can_flush
                && let Poll::Ready(result) =
                    flush(&mut writer, &mut pending, &mut flushing_bytes, cx)
            {
                return Poll::Ready(Activity::Flushed(result));
            }
            if !closing && let Poll::Ready(signal) = Pin::new(&mut signals).poll_next(cx) {
                return Poll::Ready(Activity::Outgoing(signal));
            }
            if read_first {
                Poll::Pending
            } else {
                incoming(cx)
            }
        });
        let activity = tokio::select! {
            biased;
            _ = aborted.cancelled() => break End::Aborted,
            activity = next => activity,
        };
        read_first = !matches!(activity, Activity::Incoming(_));
        // Bun runs what a message queued, and its nested microtasks, before the next message's
        // callback starts, so a read that holds several messages is not applied in one poll.
        let delivered = matches!(
            activity,
            Activity::Incoming(Some(Ok(Message::Binary(_) | Message::Text(_))))
        );
        match activity {
            Activity::Flushed(result) => match result {
                Ok(()) => {
                    let bytes = std::mem::take(&mut flushing_bytes);
                    buffered.bytes.set(buffered.bytes.get() - bytes);
                    buffered.drain.notify_waiters();
                }
                Err(_) => break End::Failed(NoiseErrorCode::TransportClosed),
            },
            Activity::Outgoing(signal) => match signal {
                Some(Outbound::Frame(frame)) => {
                    pending.push_back(frame);
                    if side == Side::Server && buffered.bytes.get() > BACKPRESSURE_LIMIT {
                        break End::Failed(NoiseErrorCode::TransportClosed);
                    }
                }
                Some(Outbound::Close) => closing = true,
                None => break End::Aborted,
            },
            Activity::Incoming(message) => match message {
                Some(Ok(message @ (Message::Binary(_) | Message::Text(_)))) => {
                    let frame = match &message {
                        Message::Binary(bytes) => NoiseFrame::Binary(bytes),
                        _ => NoiseFrame::Other,
                    };
                    if let Err(report) = contain_sync("noise.receive", || socket.receive(frame)) {
                        handler_panic = Some(report);
                        break End::Failed(NoiseErrorCode::HandlerError);
                    }
                }
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) => break End::PeerClosed,
                Some(Ok(Message::Frame(_))) => {}
                Some(Err(error)) => break End::Failed(failure(&error)),
                None => break End::Failed(NoiseErrorCode::TransportClosed),
            },
        }
        if closing && buffered.bytes.get() == 0 {
            break End::Closing;
        }
        // One hop lets what the message queued run. A continuation chain with several hops of its
        // own is not covered: it resumes after the next message.
        if delivered && !aborted.is_cancelled() {
            if socket.take_post_receive_turn() {
                // Producer rows can queue runnable fanout behind a continuation's first hop.
                yield_to_event_loop().await;
            } else {
                microtask_hop().await;
            }
        }
    };
    match end {
        End::Aborted => {}
        End::Failed(code) => {
            socket.fail(code);
            // Logged once the connection is released, so a failing logger cannot keep it open.
            if let Some(report) = handler_panic {
                report.log(
                    &create_logger("executor-link"),
                    "Noise frame handler failed",
                );
            }
        }
        End::PeerClosed => {
            socket.fail(NoiseErrorCode::TransportClosed);
            let _ = timeout(CLOSE_HANDSHAKE, writer.flush()).await;
        }
        End::Closing => {
            let _ = timeout(CLOSE_HANDSHAKE, async {
                if writer
                    .send(Message::Close(Some(CloseFrame {
                        code: CloseCode::Normal,
                        reason: "".into(),
                    })))
                    .await
                    .is_ok()
                {
                    peer_close(&mut reader).await;
                }
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise_ws::{NoiseMessage, NoiseOptions};
    use crate::rpc_lane::RpcLane;
    use crate::session_socket::{SESSION_SOCKET_BUFFER_BYTES, SessionSocketFrames};
    use crate::session_transport::{SessionTransport, SessionTransportOptions};
    use std::cell::RefCell;
    use tokio::io::duplex;
    use tokio::task::LocalSet;
    use tokio::time::Instant;
    use tokio_tungstenite::tungstenite::protocol::Role;

    #[tokio::test]
    async fn reads_and_writes_both_progress_when_both_queues_are_ready() {
        LocalSet::new()
            .run_until(exchange_with_both_queues_ready())
            .await;
    }

    async fn exchange_with_both_queues_ready() {
        let (local, remote) = duplex(4096);
        let stream = WebSocketStream::from_raw_socket(local, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(remote, Role::Server, None).await;
        let (outgoing, signals) = unbounded();
        for _ in 0..32 {
            outgoing.unbounded_send(Outbound::Frame(vec![1])).unwrap();
        }
        let buffered = Rc::new(WriteBuffer {
            bytes: Cell::new(32),
            ..WriteBuffer::default()
        });
        for _ in 0..8 {
            peer.send(Message::Pong(Bytes::new())).await.unwrap();
        }
        peer.send(Message::Close(None)).await.unwrap();
        let socket = NoiseConnection::new(
            true,
            NoiseOptions {
                psk: vec![7; 32],
                context: "synthetic-scheduler".into(),
                limits: None,
                on_message: Rc::new(|_, _| Ok(())),
                on_open: None,
                on_error: None,
                on_close: None,
            },
            None,
        )
        .unwrap();
        // Both sides fit in the duplex buffer: there is no OS scheduling or backpressure.
        drive(
            socket,
            stream,
            signals,
            buffered.clone(),
            CancellationToken::new(),
            Side::Client,
        )
        .await;
        assert!(
            (1..32).contains(&buffered.bytes.get()),
            "queued bytes: {}",
            buffered.bytes.get()
        );
    }

    #[tokio::test]
    async fn a_receive_that_aborts_the_transport_does_not_spend_a_pending_turn() {
        LocalSet::new()
            .run_until(async {
                let (local, remote) = duplex(4096);
                let stream = WebSocketStream::from_raw_socket(local, Role::Server, None).await;
                let mut peer = WebSocketStream::from_raw_socket(remote, Role::Client, None).await;
                let socket = NoiseConnection::new(
                    false,
                    NoiseOptions {
                        psk: vec![7; 32],
                        context: "synthetic-abort".into(),
                        limits: None,
                        on_message: Rc::new(|_, _| Ok(())),
                        on_open: None,
                        on_error: None,
                        on_close: None,
                    },
                    None,
                )
                .unwrap();
                let (outgoing, signals) = unbounded();
                let buffered = Rc::new(WriteBuffer::default());
                let aborted = CancellationToken::new();
                socket.attach(Rc::new(WebSocketTransport {
                    outgoing,
                    buffered: buffered.clone(),
                    aborted: aborted.clone(),
                }));
                socket.defer_next_message();
                // The invalid frame aborts the attached transport from inside receive.
                peer.send(Message::Text("not a Noise frame".into()))
                    .await
                    .unwrap();
                let mut task = std::pin::pin!(drive(
                    socket,
                    stream,
                    signals,
                    buffered,
                    aborted.clone(),
                    Side::Server
                ));
                let result = futures::poll!(&mut task);
                assert!(aborted.is_cancelled());
                assert!(result.is_ready(), "an aborted receive must not yield");
            })
            .await;
    }

    #[tokio::test]
    async fn what_a_message_queues_runs_before_the_next_message_of_the_same_read_is_applied() {
        LocalSet::new()
            .run_until(async {
                let order = two_messages_in_one_read(|_, queued| {
                    spawn_local(async move {
                        queued.borrow_mut().push("queued".to_owned());
                    });
                })
                .await;
                assert_eq!(order, ["first", "queued", "second"]);
            })
            .await;
    }

    #[tokio::test]
    async fn a_producer_turn_runs_a_second_queued_task_before_the_next_message() {
        LocalSet::new()
            .run_until(async {
                let order = two_messages_in_one_read(|socket, queued| {
                    socket.defer_next_message();
                    spawn_local(async move {
                        microtask_hop().await;
                        spawn_local(async move {
                            queued.borrow_mut().push("queued".to_owned());
                        });
                    });
                })
                .await;
                assert_eq!(order, ["first", "queued", "second"]);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_bulk_sender_resumes_on_write_drain_without_a_timer() {
        LocalSet::new()
            .run_until(async {
                let (local, remote) = duplex(64 * 1024);
                let local = WebSocketStream::from_raw_socket(local, Role::Server, None).await;
                let remote = WebSocketStream::from_raw_socket(remote, Role::Client, None).await;
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let options = |on_message| NoiseOptions {
                    psk: vec![7; 32],
                    context: "bulk-write-drain".into(),
                    limits: None,
                    on_message,
                    on_open: None,
                    on_error: None,
                    on_close: None,
                };
                let writer =
                    NoiseConnection::new(false, options(Rc::new(|_, _| Ok(()))), None).unwrap();
                let reader = NoiseConnection::new(
                    true,
                    options(Rc::new(move |_, frame| {
                        let NoiseMessage::Binary(fragment) = frame else {
                            panic!("expected a session fragment");
                        };
                        tx.send(fragment).unwrap();
                        Ok(())
                    })),
                    None,
                )
                .unwrap();
                writer.attach(WebSocketTransport::start(
                    Rc::clone(&writer),
                    local,
                    Side::Server,
                ));
                reader.attach(WebSocketTransport::start(
                    Rc::clone(&reader),
                    remote,
                    Side::Client,
                ));
                writer.ready().await.unwrap();
                reader.ready().await.unwrap();

                let bulk = SessionTransport::new(
                    "bulk".into(),
                    "worker".into(),
                    Rc::new(|_| {}),
                    SessionTransportOptions {
                        lane: RpcLane::Bulk,
                        ..Default::default()
                    },
                )
                .unwrap();
                let frames = Rc::new(SessionSocketFrames::new(
                    Rc::clone(&writer),
                    Rc::new(|| {}),
                    None,
                ));
                let _attached = bulk.attach(frames).unwrap();
                let first = "x".repeat(2 * 1024 * 1024);
                let start = Instant::now();
                bulk.send(first.clone()).unwrap();
                bulk.send("next".to_owned()).unwrap();
                assert_eq!(bulk.channel.queued_frames(), 1);
                let fragment_bytes = super::super::records::encoded_bytes(32 * 1024 + 1);
                assert!(
                    (SESSION_SOCKET_BUFFER_BYTES..SESSION_SOCKET_BUFFER_BYTES + fragment_bytes)
                        .contains(&writer.buffered_amount())
                );
                let assembled = timeout(std::time::Duration::from_secs(1), async {
                    let mut assembled = Vec::new();
                    loop {
                        let fragment = rx.recv().await.unwrap();
                        assembled.extend_from_slice(&fragment[1..]);
                        if fragment[0] == 1 {
                            break;
                        }
                    }
                    assert_eq!(rx.recv().await.unwrap(), b"\x01next");
                    assembled
                })
                .await
                .unwrap();
                assert_eq!(assembled, first.as_bytes());
                assert_eq!(
                    Instant::now(),
                    start,
                    "both packets progress without polling time"
                );
                assert_eq!(bulk.channel.queued_frames(), 0);
                bulk.close(None);
                writer.close();
            })
            .await;
    }

    type ReceivedOrder = Rc<RefCell<Vec<String>>>;

    async fn two_messages_in_one_read(
        queue_first: impl Fn(&Rc<NoiseConnection>, ReceivedOrder) + 'static,
    ) -> Vec<String> {
        let (local, remote) = duplex(64 * 1024);
        let stream = WebSocketStream::from_raw_socket(local, Role::Client, None).await;
        let peer = WebSocketStream::from_raw_socket(remote, Role::Server, None).await;
        let order = Rc::new(RefCell::new(Vec::<String>::new()));
        let received = {
            let order = Rc::clone(&order);
            Rc::new(move |socket: &Rc<NoiseConnection>, message: NoiseMessage| {
                if order.borrow().is_empty() {
                    queue_first(socket, Rc::clone(&order));
                }
                let NoiseMessage::Text(text) = message else {
                    panic!("a text message");
                };
                order.borrow_mut().push(text);
                Ok(())
            })
        };
        let options = |on_message| NoiseOptions {
            psk: vec![7; 32],
            context: "synthetic-boundary".into(),
            limits: None,
            on_message,
            on_open: None,
            on_error: None,
            on_close: None,
        };
        let client = NoiseConnection::new(true, options(Rc::new(|_, _| Ok(()))), None).unwrap();
        let server = NoiseConnection::new(false, options(received), None).unwrap();
        let started = WebSocketTransport::start(Rc::clone(&client), stream, Side::Client);
        client.attach(started);
        let started = WebSocketTransport::start(Rc::clone(&server), peer, Side::Server);
        server.attach(started);
        timeout(std::time::Duration::from_secs(5), async {
            client.ready().await.unwrap();
            server.ready().await.unwrap();
        })
        .await
        .unwrap();

        // Both leave in one turn, so the server reads them together.
        client.send(NoiseMessage::Text("first".into())).unwrap();
        client.send(NoiseMessage::Text("second".into())).unwrap();
        timeout(std::time::Duration::from_secs(5), async {
            while order.borrow().len() < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        order.take()
    }
}
