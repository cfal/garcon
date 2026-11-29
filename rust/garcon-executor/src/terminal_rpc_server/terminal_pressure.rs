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
