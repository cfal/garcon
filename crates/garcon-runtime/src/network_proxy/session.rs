//! One Wisp v1 session: the guest's streams and the sockets behind them.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::rc::{Rc, Weak};
use std::time::Duration;

use garcon_interface::network_proxy::{NETWORK_PROXY_WINDOW_BYTES, NetworkProxySink};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::timeout;

use super::wisp::{self, ClientPacket, CloseReason, PacketError, StreamKind};

/// Packets a TCP stream may buffer before the client needs another CONTINUE.
pub(crate) const STREAM_CREDIT: u32 = 32;
/// Streams one session may hold open, like a modest browser's socket pool.
pub(crate) const MAX_STREAMS: usize = 256;
const READ_BYTES: usize = 32 * 1024;
const UDP_DATAGRAM_BYTES: usize = 65_535;
const UDP_QUEUED_DATAGRAMS: u32 = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const OFFER_RETRY: Duration = Duration::from_millis(50);

#[derive(Debug, thiserror::Error)]
#[error("Malformed Wisp packet")]
pub(crate) struct MalformedPacket;

struct Stream {
    kind: StreamKind,
    to_socket: mpsc::UnboundedSender<Vec<u8>>,
    queued: Rc<Cell<u32>>,
    task: JoinHandle<()>,
}

pub(crate) struct Session {
    sink: Rc<dyn NetworkProxySink>,
    streams: RefCell<HashMap<u32, Stream>>,
    outbox: RefCell<VecDeque<Vec<u8>>>,
    outbox_bytes: Cell<u64>,
    unacknowledged: Cell<u64>,
    window: Notify,
    retry: RefCell<Option<JoinHandle<()>>>,
    closed: Cell<bool>,
}

impl Session {
    pub(crate) fn open(sink: Rc<dyn NetworkProxySink>) -> Rc<Self> {
        let session = Rc::new(Self {
            sink,
            streams: RefCell::default(),
            outbox: RefCell::default(),
            outbox_bytes: Cell::new(0),
            unacknowledged: Cell::new(0),
            window: Notify::new(),
            retry: RefCell::default(),
            closed: Cell::new(false),
        });
        session.emit(wisp::continue_with(0, STREAM_CREDIT));
        session
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub(crate) fn receive(
        self: &Rc<Self>,
        packets: &[Vec<u8>],
        delivered_bytes: u64,
    ) -> Result<(), MalformedPacket> {
        self.acknowledge(delivered_bytes);
        for packet in packets {
            if self.closed.get() {
                break;
            }
            match wisp::parse(packet) {
                Ok(ClientPacket::Connect {
                    stream,
                    kind,
                    port,
                    host,
                }) => self.connect(stream, kind, host.to_owned(), port),
                Ok(ClientPacket::Data { stream, payload }) => self.forward(stream, payload),
                Ok(ClientPacket::Close { stream }) => self.drop_stream(stream),
                Ok(ClientPacket::Ignored) => {}
                Err(PacketError::Invalid { stream }) => {
                    self.drop_stream(stream);
                    self.emit(wisp::close(stream, CloseReason::InvalidInfo));
                }
                Err(PacketError::Malformed) => return Err(MalformedPacket),
            }
        }
        Ok(())
    }

    pub(crate) fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        for (_, stream) in self.streams.take() {
            stream.task.abort();
        }
        if let Some(retry) = self.retry.take() {
            retry.abort();
        }
        self.outbox.take();
        self.window.notify_waiters();
    }

    /// Ends a session the client did not close, such as at executor shutdown.
    pub(crate) fn end(&self) {
        if !self.closed.get() {
            self.close();
            self.sink.closed();
        }
    }

    fn acknowledge(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.unacknowledged
            .set(self.unacknowledged.get().saturating_sub(bytes));
        self.window.notify_waiters();
    }

    fn connect(self: &Rc<Self>, id: u32, kind: StreamKind, host: String, port: u16) {
        if self.streams.borrow().contains_key(&id) {
            self.drop_stream(id);
            self.emit(wisp::close(id, CloseReason::InvalidInfo));
            return;
        }
        if self.streams.borrow().len() >= MAX_STREAMS {
            self.emit(wisp::close(id, CloseReason::Throttled));
            return;
        }
        let (to_socket, from_client) = mpsc::unbounded_channel();
        let queued = Rc::new(Cell::new(0));
        let weak = Rc::downgrade(self);
        let task = match kind {
            StreamKind::Tcp => spawn_local(run_tcp(
                weak,
                id,
                host,
                port,
                from_client,
                Rc::clone(&queued),
            )),
            StreamKind::Udp => spawn_local(run_udp(
                weak,
                id,
                host,
                port,
                from_client,
                Rc::clone(&queued),
            )),
        };
        self.streams.borrow_mut().insert(
            id,
            Stream {
                kind,
                to_socket,
                queued,
                task,
            },
        );
    }

    fn forward(self: &Rc<Self>, id: u32, payload: &[u8]) {
        let overflow = {
            let streams = self.streams.borrow();
            // A stream this side already closed can still receive packets in flight.
            let Some(stream) = streams.get(&id) else {
                return;
            };
            let limit = match stream.kind {
                // The client may spend credit granted before the last packets were written.
                StreamKind::Tcp => 2 * STREAM_CREDIT,
                StreamKind::Udp => UDP_QUEUED_DATAGRAMS,
            };
            if stream.queued.get() >= limit {
                stream.kind == StreamKind::Tcp
            } else {
                stream.queued.set(stream.queued.get() + 1);
                let _ = stream.to_socket.send(payload.to_vec());
                false
            }
        };
        // UDP drops datagrams under pressure; TCP data beyond the credit is a client fault.
        if overflow {
            self.drop_stream(id);
            self.emit(wisp::close(id, CloseReason::Throttled));
        }
    }

    fn drop_stream(&self, id: u32) {
        let stream = self.streams.borrow_mut().remove(&id);
        if let Some(stream) = stream {
            stream.task.abort();
        }
    }

    /// Ends a stream from its own task, reporting why to the client.
    fn finish_stream(self: &Rc<Self>, id: u32, reason: CloseReason) {
        if self.streams.borrow_mut().remove(&id).is_some() {
            self.emit(wisp::close(id, reason));
        }
    }

    fn emit(self: &Rc<Self>, packet: Vec<u8>) {
        if self.closed.get() {
            return;
        }
        self.outbox_bytes
            .set(self.outbox_bytes.get() + packet.len() as u64);
        self.outbox.borrow_mut().push_back(packet);
        self.flush();
    }

    fn flush(self: &Rc<Self>) {
        if self.closed.get() || self.retry.borrow().is_some() || self.outbox.borrow().is_empty() {
            return;
        }
        let packets: Vec<Vec<u8>> = self.outbox.borrow().iter().cloned().collect();
        if self.sink.offer(&packets) {
            self.outbox.borrow_mut().clear();
            let bytes = self.outbox_bytes.replace(0);
            self.unacknowledged.set(self.unacknowledged.get() + bytes);
            return;
        }
        let weak = Rc::downgrade(self);
        self.retry.replace(Some(spawn_local(async move {
            tokio::time::sleep(OFFER_RETRY).await;
            if let Some(session) = weak.upgrade() {
                session.retry.take();
                session.flush();
            }
        })));
    }

    /// Waits until the client has consumed enough output to read more.
    async fn reserve_window(&self) -> bool {
        loop {
            let notified = self.window.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.closed.get() {
                return false;
            }
            if self.unacknowledged.get() + self.outbox_bytes.get() < NETWORK_PROXY_WINDOW_BYTES {
                return true;
            }
            notified.await;
        }
    }
}

fn connect_failure(error: &io::Error) -> CloseReason {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => CloseReason::Refused,
        io::ErrorKind::TimedOut => CloseReason::ConnectTimeout,
        io::ErrorKind::NotFound
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::AddrNotAvailable => CloseReason::Unreachable,
        // Name resolution failures surface as uncategorized errors.
        _ => CloseReason::Unreachable,
    }
}

async fn resolve(host: &str, port: u16) -> Result<SocketAddr, CloseReason> {
    let lookup = timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| CloseReason::ConnectTimeout)?;
    lookup
        .map_err(|error| connect_failure(&error))?
        .next()
        .ok_or(CloseReason::Unreachable)
}

async fn run_tcp(
    owner: Weak<Session>,
    id: u32,
    host: String,
    port: u16,
    mut from_client: mpsc::UnboundedReceiver<Vec<u8>>,
    queued: Rc<Cell<u32>>,
) {
    let reason = match timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
        Err(_) => CloseReason::ConnectTimeout,
        Ok(Err(error)) => connect_failure(&error),
        Ok(Ok(socket)) => {
            let _ = socket.set_nodelay(true);
            let (mut reader, mut writer) = socket.into_split();
            let write = async {
                let mut since_continue = 0;
                while let Some(chunk) = from_client.recv().await {
                    writer.write_all(&chunk).await?;
                    queued.set(queued.get().saturating_sub(1));
                    since_continue += 1;
                    if since_continue >= STREAM_CREDIT / 2 {
                        since_continue = 0;
                        let Some(session) = owner.upgrade() else {
                            break;
                        };
                        let credit = STREAM_CREDIT.saturating_sub(queued.get());
                        session.emit(wisp::continue_with(id, credit));
                    }
                }
                io::Result::Ok(())
            };
            let read = async {
                let mut buffer = vec![0; READ_BYTES];
                loop {
                    let Some(session) = owner.upgrade() else {
                        return io::Result::Ok(CloseReason::Voluntary);
                    };
                    if !session.reserve_window().await {
                        return Ok(CloseReason::Voluntary);
                    }
                    drop(session);
                    let read = reader.read(&mut buffer).await?;
                    if read == 0 {
                        return Ok(CloseReason::Voluntary);
                    }
                    let Some(session) = owner.upgrade() else {
                        return Ok(CloseReason::Voluntary);
                    };
                    session.emit(wisp::data(id, &buffer[..read]));
                }
            };
            tokio::select! {
                result = write => match result {
                    Ok(()) => CloseReason::Voluntary,
                    Err(_) => CloseReason::NetworkError,
                },
                result = read => result.unwrap_or(CloseReason::NetworkError),
            }
        }
    };
    if let Some(session) = owner.upgrade() {
        session.finish_stream(id, reason);
    }
}

async fn run_udp(
    owner: Weak<Session>,
    id: u32,
    host: String,
    port: u16,
    mut from_client: mpsc::UnboundedReceiver<Vec<u8>>,
    queued: Rc<Cell<u32>>,
) {
    let reason = async {
        let address = resolve(&host, port).await?;
        let local: SocketAddr = if address.is_ipv4() {
            ([0, 0, 0, 0], 0).into()
        } else {
            ([0u16; 8], 0).into()
        };
        let socket = UdpSocket::bind(local)
            .await
            .map_err(|_| CloseReason::NetworkError)?;
        socket
            .connect(address)
            .await
            .map_err(|error| connect_failure(&error))?;
        let write = async {
            while let Some(datagram) = from_client.recv().await {
                queued.set(queued.get().saturating_sub(1));
                // A datagram the host refuses is lost, as on a real network.
                let _ = socket.send(&datagram).await;
            }
        };
        let read = async {
            let mut buffer = vec![0; UDP_DATAGRAM_BYTES];
            loop {
                let Some(session) = owner.upgrade() else {
                    return;
                };
                if !session.reserve_window().await {
                    return;
                }
                drop(session);
                let Ok(read) = socket.recv(&mut buffer).await else {
                    continue;
                };
                let Some(session) = owner.upgrade() else {
                    return;
                };
                session.emit(wisp::data(id, &buffer[..read]));
            }
        };
        tokio::select! {
            () = write => {}
            () = read => {}
        }
        Ok::<_, CloseReason>(CloseReason::Voluntary)
    }
    .await
    .unwrap_or_else(|reason| reason);
    if let Some(session) = owner.upgrade() {
        session.finish_stream(id, reason);
    }
}
