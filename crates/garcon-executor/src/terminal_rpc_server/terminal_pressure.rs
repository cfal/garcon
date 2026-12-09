//! Native counterpart to integration-tests/tests/server/executor-terminal-pressure.test.ts.

use std::{cell::RefCell, rc::Rc, time::Duration};

use garcon_contract::terminal::{
    TerminalAttachIntent, TerminalCreateRequest, TerminalProcessStatus,
    TerminalServerAttachmentStatus,
};
use garcon_js::{
    Number,
    json::{Opaque, parse},
};
use garcon_link::{
    message_session::SessionSocket,
    rpc::RpcCallOptions,
    session_transport::{SessionTransport, SessionTransportOptions},
};
use garcon_runtime::terminals::{
    runtime::TerminalRuntime, terminal_manager::TerminalManagerOptions,
};
use indexmap::IndexSet;
use serde_json::{Value, json};
use tokio::{
    process::Command,
    sync::{mpsc, oneshot},
    task::LocalSet,
    time::timeout,
};

use super::*;

struct PressureSocket {
    writable: Cell<bool>,
    output: mpsc::UnboundedSender<Value>,
}

impl SessionSocket for PressureSocket {
    fn send(&self, encoded: String) -> Result<(), SessionError> {
        self.output.send(parse(&encoded).unwrap()).unwrap();
        Ok(())
    }
    fn close(&self) {}
    fn can_send(&self, _: usize) -> bool {
        self.writable.get()
    }
}

#[derive(Default)]
struct Peer {
    terminals: RefCell<IndexSet<String>>,
    messages: RefCell<Vec<Message>>,
}

impl TerminalPeer for Peer {
    fn connection_id(&self) -> &str {
        "synthetic-replacement"
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.terminals
    }
    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        self.messages.borrow_mut().push(message.payload);
    }
}

async fn unblock(project: &std::path::Path, gate: &str) {
    assert!(
        Command::new("/bin/sh")
            .args(["-c", "printf '\\n' > \"$1\"", "gate", gate])
            .current_dir(project)
            .kill_on_drop(true)
            .status()
            .await
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn real_pty_keeps_draining_and_records_exit_after_reliable_transport_saturation() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), exercise_pressure()))
        .await
        .expect("PTY did not detach, continue draining, and record its exit under pressure");
}

#[tokio::test]
async fn refused_terminal_output_leaves_reliable_control_and_an_unrelated_rpc_alive() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let project = tempfile::tempdir().unwrap();
            let project = project.path().to_str().unwrap();
            let mut options = TerminalManagerOptions::new(project.into());
            options.user_shell = Some("/bin/sh".into());
            let runtime = TerminalRuntime::new(options);
            let service = Rc::new(runtime.service("local").unwrap());
            let authority = TerminalAuthority {
                key: "synthetic-user".into(),
                expires_at_ms: None,
            };
            let faults = Rc::new(RefCell::new(Vec::new()));
            let transport = SessionTransport::new(
                "session".into(),
                "runtime".into(),
                Rc::new({
                    let faults = faults.clone();
                    move |error| faults.borrow_mut().push(error)
                }),
                Default::default(),
            )
            .unwrap();
            let (output, mut frames) = mpsc::unbounded_channel();
            let socket = Rc::new(PressureSocket {
                writable: Cell::new(true),
                output,
            });
            let attached = transport.attach(socket.clone()).unwrap();
            let rpc = ExecutorRpc::new(transport.clone(), Default::default());
            let worker = TerminalRpcServer::new(service.clone(), &rpc);
            let inventory = service.list(authority.clone(), None).await.unwrap();
            let terminal = service
                .create(
                    authority.clone(),
                    TerminalCreateRequest {
                        request_id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into(),
                        executor_id: None,
                        expected_terminal_runtime_id: inventory.terminal_runtime_id,
                        requested_initial_working_directory: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .terminal
                .terminal_id;
            worker
                .attach(
                    authority.clone(),
                    "attachment".into(),
                    TerminalAttachRequest {
                        r#type: TerminalAttachKind::TerminalAttach,
                        terminal_id: terminal.clone(),
                        client_id: "synthetic".into(),
                        after_sequence: Number(0.0),
                        intent: TerminalAttachIntent::Restore,
                        attachment_epoch: inventory.attachment_epoch,
                        attachment_id: Some("attachment".into()),
                    },
                )
                .await
                .unwrap();
            let peer = worker
                .require_attachment("attachment", &authority, &terminal)
                .unwrap();
            let mut unrelated = Box::pin(rpc.call(
                "",
                "projects.inspect",
                Opaque::from_value(json!({
                    "projectPath": project,
                })),
                RpcCallOptions::default(),
            ));
            assert!(futures::poll!(&mut unrelated).is_pending());
            let request = loop {
                let frame = frames.recv().await.unwrap();
                if frame["type"] == "request" {
                    break frame;
                }
            };
            socket.writable.set(false);
            peer.send_terminal_message(TerminalStreamServerMessage {
                attachment_id: None,
                payload: Message::TerminalOutput {
                    terminal_id: terminal.clone(),
                    sequence: Number(1.0),
                    data: "x".into(),
                },
            });
            assert_eq!(
                service.list(authority, None).await.unwrap().terminals[0].attachment_status,
                TerminalServerAttachmentStatus::Detached
            );
            assert!(transport.connected());
            assert!(faults.borrow().is_empty());
            socket.writable.set(true);
            let control = loop {
                let frame = frames.recv().await.unwrap();
                if frame["message"]["code"] == "terminal-backpressure" {
                    break frame;
                }
            };
            assert_eq!(control["type"], "terminal");
            assert_eq!(control["message"]["terminalId"], terminal);
            attached.receive(
                json!({"type":"result","id":request["id"],"value":"still available"}).to_string(),
            );
            assert_eq!(
                unrelated.await.unwrap().unwrap().as_value(),
                "still available"
            );
            assert!(transport.connected());
            assert!(faults.borrow().is_empty());
            worker.disconnect();
            transport.close(None);
            service.dispose();
            runtime.shutdown();
        }))
        .await
        .expect("terminal pressure blocked an unrelated RPC or its reliable control");
}

async fn exercise_pressure() {
    let project = tempfile::tempdir().unwrap();
    for name in ["first", "second"] {
        assert!(
            Command::new("mkfifo")
                .arg(name)
                .current_dir(project.path())
                .status()
                .await
                .unwrap()
                .success()
        );
    }
    let mut options = TerminalManagerOptions::new(project.path().to_str().unwrap().into());
    options.user_shell = Some("/bin/sh".into());
    options.child_environment = Some(
        vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("HOME".into(), project.path().as_os_str().to_owned()),
        ]
        .into(),
    );
    let runtime = TerminalRuntime::new(options);
    let service = Rc::new(runtime.service("local").unwrap());
    let authority = TerminalAuthority {
        key: "synthetic-user".into(),
        expires_at_ms: None,
    };
    let (retire, retired) = oneshot::channel();
    let retire = Cell::new(Some(retire));
    let transport = SessionTransport::new(
        "session".into(),
        "runtime".into(),
        Rc::new(move |error| {
            retire.take().unwrap().send(error).unwrap();
        }),
        SessionTransportOptions {
            max_queued_frames: Some(4),
            ..Default::default()
        },
    )
    .unwrap();
    let (output, mut frames) = mpsc::unbounded_channel();
    let socket = Rc::new(PressureSocket {
        writable: Cell::new(true),
        output,
    });
    let _attached = transport.attach(socket.clone()).unwrap();
    let rpc = ExecutorRpc::new(transport.clone(), Default::default());
    let worker = TerminalRpcServer::new(service.clone(), &rpc);
    let inventory = service.list(authority.clone(), None).await.unwrap();
    let created = service
        .create(
            authority.clone(),
            TerminalCreateRequest {
                request_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
                executor_id: None,
                expected_terminal_runtime_id: inventory.terminal_runtime_id.clone(),
                requested_initial_working_directory: None,
            },
            None,
        )
        .await
        .unwrap();
    let id = created.terminal.terminal_id;
    let attach = TerminalAttachRequest {
        r#type: TerminalAttachKind::TerminalAttach,
        terminal_id: id.clone(),
        client_id: "synthetic-browser".into(),
        after_sequence: Number(0.0),
        intent: TerminalAttachIntent::Restore,
        attachment_epoch: inventory.attachment_epoch,
        attachment_id: Some("attachment".into()),
    };
    worker
        .attach(authority.clone(), "attachment".into(), attach.clone())
        .await
        .unwrap();
    let peer = worker
        .require_attachment("attachment", &authority, &id)
        .unwrap();
    service
        .input(
            authority.clone(),
            peer,
            id.clone(),
            concat!(
                "stty -echo; printf 'pty-%s\\n' ready; ",
                "read x <first; printf 'first-%s\\n' pressure; ",
                "read x <second; printf 'drained-%s\\n' after-pressure; exit 7\n",
            )
            .into(),
        )
        .await
        .unwrap();
    let mut text = String::new();
    while !text.contains("pty-ready") {
        let frame = frames.recv().await.unwrap();
        text.push_str(frame["message"]["data"].as_str().unwrap_or_default());
    }
    socket.writable.set(false);
    while transport.channel.queued_frames() < 4 {
        transport.send("reliable traffic".into()).unwrap();
    }
    unblock(project.path(), "first").await;
    let error = retired.await.unwrap();
    assert!(error.to_string().contains("budget exhausted"));
    assert!(!transport.connected());
    assert_eq!(
        service
            .list(authority.clone(), None)
            .await
            .unwrap()
            .terminals[0]
            .attachment_status,
        TerminalServerAttachmentStatus::Detached
    );
    service.dispose();
    unblock(project.path(), "second").await;
    let replacement = runtime.service("local").unwrap();
    let mut after = replacement.list(authority.clone(), None).await.unwrap();
    while after.terminals[0].process_status != TerminalProcessStatus::Exited {
        tokio::time::sleep(Duration::from_millis(10)).await;
        after = replacement.list(authority.clone(), None).await.unwrap();
    }
    assert_eq!(after.terminal_runtime_id, inventory.terminal_runtime_id);
    assert_eq!(after.terminals[0].terminal_id, id);
    assert_eq!(after.terminals[0].exit_code, Some(Number(7.0)));
    let peer = Rc::new(Peer::default());
    replacement
        .attach(
            authority,
            peer.clone(),
            TerminalAttachRequest {
                attachment_id: None,
                attachment_epoch: after.attachment_epoch,
                ..attach
            },
        )
        .await
        .unwrap();
    let replay = peer
        .messages
        .borrow()
        .iter()
        .find_map(|message| match message {
            Message::TerminalAttached { replay, .. } => Some(
                replay
                    .iter()
                    .map(|chunk| chunk.data.as_str())
                    .collect::<String>(),
            ),
            _ => None,
        })
        .unwrap();
    assert!(replay.contains("first-pressure"));
    assert!(replay.contains("drained-after-pressure"));
    replacement.dispose();
    worker.disconnect();
    runtime.shutdown();
}

/// Forwards one dialed link and can stop reading what the worker sends, as a stalled reader does.
/// Every proxied connection, primary and bulk alike, watches the same stall state.
#[cfg(target_os = "linux")]
struct StallingProxy {
    port: u16,
    stalled: tokio::sync::watch::Sender<bool>,
}

#[cfg(target_os = "linux")]
impl StallingProxy {
    async fn start(target: std::net::SocketAddr) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stalled, stall) = tokio::sync::watch::channel(false);
        tokio::task::spawn_local(async move {
            while let Ok((client, _)) = listener.accept().await {
                let upstream = TcpStream::connect(target).await.unwrap();
                let (mut client_read, mut client_write) = client.into_split();
                let (mut upstream_read, mut upstream_write) = upstream.into_split();
                tokio::task::spawn_local(async move {
                    let _ = tokio::io::copy(&mut client_read, &mut upstream_write).await;
                });
                let mut stall = stall.clone();
                tokio::task::spawn_local(async move {
                    let mut buffer = vec![0; 64 * 1024];
                    loop {
                        if stall.wait_for(|stalled| !*stalled).await.is_err() {
                            return;
                        }
                        let count = match upstream_read.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(count) => count,
                        };
                        if client_write.write_all(&buffer[..count]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Self { port, stalled }
    }

    fn stall(&self) {
        self.stalled.send_replace(true);
    }

    fn resume(&self) {
        self.stalled.send_replace(false);
    }
}

/// The most a stalled reader's link can absorb: both loopback socket buffers at their limit.
#[cfg(target_os = "linux")]
fn loopback_buffer_limit() -> usize {
    ["tcp_rmem", "tcp_wmem"]
        .into_iter()
        .map(|name| {
            let fields = std::fs::read_to_string(format!("/proc/sys/net/ipv4/{name}")).unwrap();
            fields
                .split_whitespace()
                .nth(2)
                .unwrap()
                .parse::<usize>()
                .unwrap()
        })
        .sum()
}

// The native worker reads the PTY through a bounded channel and refuses terminal output once its
// session queue and socket are full, so a reader that stops detaches the subscriber instead of
// growing the worker's memory. Controller-dials only: the proxy sits on the controller's dial.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stalled_reader_detaches_terminal_output_with_the_worker_queue_bounded() {
    use garcon_base::executor_connection_url::create_executor_secret;
    use garcon_link::link_handshake::LinkRole;
    use garcon_link::rpc_connection::ExecutorRpcConnection;
    use garcon_link::session_socket::SESSION_SOCKET_BUFFER_BYTES;
    use garcon_link::websocket_link::{WebSocketLink, WebSocketLinkOptions};

    const QUEUE_BOUND: usize = 2 * 1024 * 1024;
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(60), async {
            let secret = create_executor_secret().unwrap();
            let link = |role: LinkRole| {
                let mut options = WebSocketLinkOptions::new(role, secret.clone());
                options.no_tls = true;
                if role == LinkRole::Controller {
                    options.executor_id = Some("12345678-1234-4abc-8abd-1234567890ab".into());
                }
                WebSocketLink::new(options).unwrap()
            };
            let (worker, controller) = (link(LinkRole::Worker), link(LinkRole::Controller));
            let sessions = |link: &Rc<WebSocketLink>| {
                let (send, receive) = mpsc::unbounded_channel();
                let weak = Rc::downgrade(link);
                let subscription = link
                    .on_session(Rc::new(move |session| {
                        let connection = ExecutorRpcConnection::new(
                            weak.upgrade().unwrap(),
                            session,
                            Default::default(),
                        )?;
                        let _ = send.send(connection);
                        Ok(())
                    }))
                    .unwrap();
                (subscription, receive)
            };
            let (_worker_sessions, mut worker_sessions) = sessions(&worker);
            let (_controller_sessions, mut controller_sessions) = sessions(&controller);
            let mut address =
                url::Url::parse(&worker.listen(0, "127.0.0.1", None).await.unwrap()).unwrap();
            let target = format!("127.0.0.1:{}", address.port().unwrap())
                .parse()
                .unwrap();
            let proxy = StallingProxy::start(target).await;
            address.set_port(Some(proxy.port)).unwrap();
            controller.dial(address.as_str()).unwrap();
            let controller_connection = controller_sessions.recv().await.unwrap();
            let worker_connection = worker_sessions.recv().await.unwrap();
            let (notices, mut noticed) = mpsc::unbounded_channel();
            controller_connection
                .primary
                .set_terminal_handler(Rc::new(move |frame| {
                    let _ = notices.send(frame.message.payload);
                    Ok(())
                }));
            controller_connection
                .primary
                .transport
                .ready()
                .await
                .unwrap();
            worker_connection.primary.transport.ready().await.unwrap();
            controller_connection.activate().unwrap();
            worker_connection.activate().unwrap();

            let project = tempfile::tempdir().unwrap();
            let mut options = TerminalManagerOptions::new(project.path().to_str().unwrap().into());
            options.user_shell = Some("/bin/sh".into());
            let runtime = TerminalRuntime::new(options);
            let service = Rc::new(runtime.service("local").unwrap());
            let server = TerminalRpcServer::new(service.clone(), &worker_connection.primary);
            let authority = TerminalAuthority {
                key: "synthetic-user".into(),
                expires_at_ms: None,
            };
            let inventory = service.list(authority.clone(), None).await.unwrap();
            let terminal = service
                .create(
                    authority.clone(),
                    TerminalCreateRequest {
                        request_id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee".into(),
                        executor_id: None,
                        expected_terminal_runtime_id: inventory.terminal_runtime_id,
                        requested_initial_working_directory: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .terminal
                .terminal_id;
            server
                .attach(
                    authority.clone(),
                    "attachment".into(),
                    TerminalAttachRequest {
                        r#type: TerminalAttachKind::TerminalAttach,
                        terminal_id: terminal.clone(),
                        client_id: "synthetic".into(),
                        after_sequence: Number(0.0),
                        intent: TerminalAttachIntent::Restore,
                        attachment_epoch: inventory.attachment_epoch,
                        attachment_id: Some("attachment".into()),
                    },
                )
                .await
                .unwrap();
            let peer = server
                .require_attachment("attachment", &authority, &terminal)
                .unwrap();

            proxy.stall();
            let output = 2 * (loopback_buffer_limit() + QUEUE_BOUND + SESSION_SOCKET_BUFFER_BYTES);
            service
                .input(
                    authority.clone(),
                    peer,
                    terminal.clone(),
                    format!("head -c {output} /dev/zero | tr '\\000' x\r"),
                )
                .await
                .unwrap();
            // The worker's own state shows the detach. Its only detach signal is the notice that
            // crosses the stalled link, so the attachment map is polled.
            let channel = worker_connection.primary.transport.channel.clone();
            let mut most_queued = 0;
            while !server.attachments.borrow().is_empty() {
                most_queued = most_queued.max(channel.queued_bytes());
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            most_queued = most_queued.max(channel.queued_bytes());
            assert!(
                most_queued <= QUEUE_BOUND,
                "the worker queued {most_queued} bytes behind a stalled reader"
            );

            proxy.resume();
            loop {
                if let Message::TerminalError { code, .. } = noticed.recv().await.unwrap()
                    && code == Code::TERMINAL_BACKPRESSURE
                {
                    break;
                }
            }
            server.disconnect();
            service.dispose();
            runtime.shutdown();
            controller.dispose().await;
            worker.dispose().await;
        }))
        .await
        .expect("a stalled reader did not detach terminal output");
}

/// Writes terminal input in-process and records what the terminal prints.
#[derive(Default)]
struct OutputPeer {
    terminals: RefCell<IndexSet<String>>,
    text: RefCell<String>,
}

impl TerminalPeer for OutputPeer {
    fn connection_id(&self) -> &str {
        "synthetic-writer"
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.terminals
    }
    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        if let Message::TerminalOutput { data, .. } = message.payload {
            self.text.borrow_mut().push_str(&data);
        }
    }
}

// The worker's socket writer runs on its own task and counts a frame as buffered once it is
// handed over, so a full replay split for delivery crosses the socket's threshold mid-message.
#[tokio::test]
async fn a_full_replay_buffer_crosses_a_real_link_whole() {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use garcon_base::executor_connection_url::create_executor_secret;
    use garcon_base::terminal_framing::TERMINAL_STREAM_TARGET_MESSAGE_BYTES;
    use garcon_link::link_handshake::LinkRole;
    use garcon_link::rpc_connection::ExecutorRpcConnection;
    use garcon_link::session_socket::SESSION_SOCKET_BUFFER_BYTES;
    use garcon_link::websocket_link::{WebSocketLink, WebSocketLinkOptions};
    use garcon_runtime::terminals::terminal_replay_buffer::DEFAULT_TERMINAL_REPLAY_BYTES;

    const MARKER: &str = "synthetic-burst-complete";
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(60), async {
            let secret = create_executor_secret().unwrap();
            let link = |role: LinkRole| {
                let mut options = WebSocketLinkOptions::new(role, secret.clone());
                options.no_tls = true;
                if role == LinkRole::Controller {
                    options.executor_id = Some("12345678-1234-4abc-8abd-1234567890ab".into());
                }
                WebSocketLink::new(options).unwrap()
            };
            let (worker, controller) = (link(LinkRole::Worker), link(LinkRole::Controller));
            let sessions = |link: &Rc<WebSocketLink>| {
                let (send, receive) = mpsc::unbounded_channel();
                let weak = Rc::downgrade(link);
                let subscription = link
                    .on_session(Rc::new(move |session| {
                        let connection = ExecutorRpcConnection::new(
                            weak.upgrade().unwrap(),
                            session,
                            Default::default(),
                        )?;
                        let _ = send.send(connection);
                        Ok(())
                    }))
                    .unwrap();
                (subscription, receive)
            };
            let (_worker_sessions, mut worker_sessions) = sessions(&worker);
            let (_controller_sessions, mut controller_sessions) = sessions(&controller);
            let address = worker.listen(0, "127.0.0.1", None).await.unwrap();
            controller.dial(&address).unwrap();
            let controller_connection = controller_sessions.recv().await.unwrap();
            let worker_connection = worker_sessions.recv().await.unwrap();
            let (notices, mut noticed) = mpsc::unbounded_channel();
            controller_connection
                .primary
                .set_terminal_handler(Rc::new(move |frame| {
                    let _ = notices.send(frame.message.payload);
                    Ok(())
                }));
            controller_connection
                .primary
                .transport
                .ready()
                .await
                .unwrap();
            worker_connection.primary.transport.ready().await.unwrap();
            controller_connection.activate().unwrap();
            worker_connection.activate().unwrap();

            let project = tempfile::tempdir().unwrap();
            let mut options = TerminalManagerOptions::new(project.path().to_str().unwrap().into());
            options.user_shell = Some("/bin/sh".into());
            options.child_environment = Some(
                vec![
                    ("PATH".into(), std::env::var_os("PATH").unwrap()),
                    ("HOME".into(), project.path().as_os_str().to_owned()),
                ]
                .into(),
            );
            let runtime = TerminalRuntime::new(options);
            let service = Rc::new(runtime.service("local").unwrap());
            let server = TerminalRpcServer::new(service.clone(), &worker_connection.primary);
            let authority = TerminalAuthority {
                key: "synthetic-user".into(),
                expires_at_ms: None,
            };
            let inventory = service.list(authority.clone(), None).await.unwrap();
            let terminal = service
                .create(
                    authority.clone(),
                    TerminalCreateRequest {
                        request_id: "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into(),
                        executor_id: None,
                        expected_terminal_runtime_id: inventory.terminal_runtime_id,
                        requested_initial_working_directory: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .terminal
                .terminal_id;
            let attach = TerminalAttachRequest {
                r#type: TerminalAttachKind::TerminalAttach,
                terminal_id: terminal.clone(),
                client_id: "synthetic-browser".into(),
                after_sequence: Number(0.0),
                intent: TerminalAttachIntent::Restore,
                attachment_epoch: inventory.attachment_epoch,
                attachment_id: None,
            };
            let writer = Rc::new(OutputPeer::default());
            service
                .attach(authority.clone(), writer.clone(), attach.clone())
                .await
                .unwrap();
            let burst = DEFAULT_TERMINAL_REPLAY_BYTES + SESSION_SOCKET_BUFFER_BYTES;
            service
                .input(
                    authority.clone(),
                    writer.clone(),
                    terminal.clone(),
                    format!(
                        "stty -echo; head -c {burst} /dev/zero | tr '\\000' x; printf 'synthetic-burst-%s\\n' complete\r"
                    ),
                )
                .await
                .unwrap();
            while !writer.text.borrow().contains(MARKER) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }

            server
                .attach(
                    authority.clone(),
                    "attachment".into(),
                    TerminalAttachRequest {
                        attachment_id: Some("attachment".into()),
                        ..attach
                    },
                )
                .await
                .unwrap();
            let mut replay = Vec::new();
            let mut parts = 0;
            while !String::from_utf8_lossy(&replay).contains(MARKER) {
                match noticed.recv().await.unwrap() {
                    Message::TerminalAttached { replay: chunks, .. } => {
                        for chunk in chunks {
                            replay.extend_from_slice(chunk.data.as_bytes());
                        }
                    }
                    Message::TerminalReplayBatch { chunks, .. } => {
                        for chunk in chunks {
                            replay.extend(STANDARD.decode(chunk.data_base64).unwrap());
                        }
                    }
                    Message::TerminalError { code, message, .. } => {
                        panic!("replay interrupted: {code:?}: {message}")
                    }
                    _ => continue,
                }
                parts += 1;
            }
            assert!(
                parts * TERMINAL_STREAM_TARGET_MESSAGE_BYTES > SESSION_SOCKET_BUFFER_BYTES,
                "the replay fit under the socket threshold in {parts} parts"
            );
            assert!(server.attachments.borrow().contains_key("attachment"));
            assert_eq!(
                service.list(authority, None).await.unwrap().terminals[0].attachment_status,
                TerminalServerAttachmentStatus::Attached
            );
            server.disconnect();
            service.dispose();
            runtime.shutdown();
            controller.dispose().await;
            worker.dispose().await;
        }))
        .await
        .expect("a full replay buffer did not cross the link");
}
