//! Tests remote terminals under saturated RPC admission and across session
//! replacement.

#![cfg(unix)]

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, rc::Rc};

use futures::{future::join_all, poll};
use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::{
    terminal::{
        TerminalAttachIntent, TerminalCreateRequest, TerminalErrorCode,
        TerminalServerAttachmentStatus, TerminalStreamServerMessage, TerminalStreamServerPayload,
    },
    terminal_error::TerminalError,
};
use garcon_interface::terminals::{
    TerminalAttachKind, TerminalAttachRequest, TerminalAuthority, TerminalPeer,
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode, execution_runtime::ExecutionProjectInspectRequest,
};
use garcon_js::Number;
use garcon_link::limits::RPC_CALL_LIMIT;
use indexmap::IndexSet;
use remote_faults::in_both_directions;
use tokio::sync::Notify;

#[derive(Default)]
struct Peer {
    id: String,
    owned: RefCell<IndexSet<String>>,
    events: RefCell<Vec<TerminalStreamServerPayload>>,
    changed: Notify,
}

impl Peer {
    fn new(id: &str) -> Rc<Self> {
        Rc::new(Self {
            id: id.to_owned(),
            ..Default::default()
        })
    }

    async fn wait_text(&self, text: &str) {
        while !self
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                TerminalStreamServerPayload::TerminalOutput { data, .. } => Some(data.as_str()),
                _ => None,
            })
            .collect::<String>()
            .contains(text)
        {
            self.changed.notified().await;
        }
    }
}

impl TerminalPeer for Peer {
    fn connection_id(&self) -> &str {
        &self.id
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.owned
    }
    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        self.events.borrow_mut().push(message.payload);
        self.changed.notify_one();
    }
}

fn terminal_error(error: &(dyn std::error::Error + 'static), code: TerminalErrorCode) {
    assert_eq!(error.downcast_ref::<TerminalError>().unwrap().code, code);
}

remote_fault_test! {
async fn terminal_detach_bypasses_saturated_rpc_admission_even_before_the_attach_reply() {
    for pending_attach in [false, true] {
        in_both_directions(async |fixture| {
            let authority = TerminalAuthority {
                key: "synthetic-user".into(),
                expires_at_ms: None,
            };
            let terminals = fixture.client.get_terminal_service(None).await.unwrap();
            let projects = fixture.client.get_project_service(None).await.unwrap();
            let inventory = terminals.list(authority.clone(), None).await.unwrap();
            let id = terminals
                .create(
                    authority.clone(),
                    TerminalCreateRequest {
                        request_id: "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into(),
                        executor_id: Some(fixture.client.id().into()),
                        expected_terminal_runtime_id: inventory.terminal_runtime_id,
                        requested_initial_working_directory: None,
                    },
                    None,
                )
                .await
                .unwrap()
                .terminal
                .terminal_id;
            let peer = Peer::new("browser");
            let mut reply =
                pending_attach.then(|| fixture.from_worker.hold("result", "terminals.attach"));
            let mut attaching = Box::pin(terminals.attach(
                authority.clone(),
                peer.clone(),
                TerminalAttachRequest {
                    r#type: TerminalAttachKind::TerminalAttach,
                    terminal_id: id.clone(),
                    client_id: "browser".into(),
                    after_sequence: Number(0.0),
                    intent: TerminalAttachIntent::Restore,
                    attachment_epoch: inventory.attachment_epoch,
                    attachment_id: None,
                },
            ));
            let attach_reply = if let Some(reply) = reply.as_mut() {
                assert!(poll!(&mut attaching).is_pending());
                let held = reply.recv().await.unwrap();
                assert_eq!(
                    terminals.list(authority.clone(), None).await.unwrap().terminals[0]
                        .attachment_status,
                    TerminalServerAttachmentStatus::Attached
                );
                Some(held)
            } else {
                attaching.as_mut().await.unwrap();
                assert!(peer.owned.borrow().contains(&id));
                None
            };
            let request = ExecutionProjectInspectRequest {
                project_path: fixture.project.clone(),
                include_git_repository: None,
            };
            let mut held = fixture.from_worker.hold("result", "projects.inspect");
            let count = RPC_CALL_LIMIT - usize::from(pending_attach);
            let mut calls = Box::pin(join_all(
                (0..count).map(|_| projects.inspect(request.clone(), None)),
            ));
            let replies = tokio::select! {
                _ = &mut calls => panic!("calls completed before their replies were released"),
                replies = async {
                    let mut replies = Vec::with_capacity(count);
                    for _ in 0..count {
                        replies.push(held.recv().await.unwrap());
                    }
                    replies
                } => replies,
            };
            let busy = projects.inspect(request, None).await.unwrap_err();
            assert_eq!(
                as_agent_call_error(busy.as_ref()).unwrap().code,
                AgentIntegrationErrorCode::EXECUTOR_BUSY
            );
            let mut detaches = fixture.from_controller.observe("terminal-detach", "");
            let session = fixture.controller.current().unwrap();
            terminals.detach_peer(authority.clone(), peer.clone());
            let detach = detaches.recv().await.unwrap();
            assert_eq!(detach.session.id, session.id);
            assert_eq!(detach.body["request"]["terminalId"], id);
            assert!(peer.owned.borrow().is_empty());
            if let Some(attach_reply) = attach_reply {
                attach_reply.release();
                attaching.await.unwrap();
            }
            for reply in replies {
                reply.release();
            }
            for result in calls.await {
                result.unwrap();
            }
            let after = terminals.list(authority.clone(), None).await.unwrap();
            assert_eq!(after.terminals[0].terminal_id, id);
            assert_eq!(
                after.terminals[0].attachment_status,
                TerminalServerAttachmentStatus::Detached
            );
            assert!(peer.owned.borrow().is_empty());
            assert!(Rc::ptr_eq(&fixture.controller.current().unwrap(), &session));
            assert!(fixture.worker_link.current().unwrap().connected());
            assert!(detaches.try_recv().is_err());
            terminals
                .terminate(
                    authority,
                    id,
                    "dddddddd-dddd-4ddd-8ddd-dddddddddddd".into(),
                    None,
                )
                .await
                .unwrap();
        })
        .await;
    }
}
}

remote_fault_test! {
async fn terminal_lifetime_and_replay_survive_replacement_in_both_dial_directions() {
    in_both_directions(async |fixture| {
        let authority = TerminalAuthority {
            key: "synthetic-user".into(),
            expires_at_ms: None,
        };
        let service = fixture.client.get_terminal_service(None).await.unwrap();
        let before = service.list(authority.clone(), None).await.unwrap();
        let request = TerminalCreateRequest {
            request_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
            executor_id: Some(fixture.client.id().into()),
            expected_terminal_runtime_id: before.terminal_runtime_id.clone(),
            requested_initial_working_directory: None,
        };
        let id = service
            .create(authority.clone(), request.clone(), None)
            .await
            .unwrap()
            .terminal
            .terminal_id;
        assert_eq!(
            service
                .create(authority.clone(), request.clone(), None)
                .await
                .unwrap()
                .terminal
                .terminal_id,
            id
        );
        assert!(
            service
                .list(
                    TerminalAuthority {
                        key: "other".into(),
                        ..authority.clone()
                    },
                    None
                )
                .await
                .unwrap()
                .terminals
                .is_empty()
        );
        let attach = |client: &str, epoch: Option<String>, intent| TerminalAttachRequest {
            r#type: TerminalAttachKind::TerminalAttach,
            terminal_id: id.clone(),
            client_id: client.into(),
            after_sequence: Number(0.0),
            intent,
            attachment_epoch: epoch,
            attachment_id: None,
        };
        let first = Peer::new("first");
        service
            .attach(
                authority.clone(),
                first.clone(),
                attach(
                    "first",
                    before.attachment_epoch.clone(),
                    TerminalAttachIntent::Restore,
                ),
            )
            .await
            .unwrap();
        service
            .resize(
                authority.clone(),
                first.clone(),
                id.clone(),
                Number(120.0),
                Number(40.0),
            )
            .await
            .unwrap();
        service
            .input(
                authority.clone(),
                first.clone(),
                id.clone(),
                "printf '%s%s\\n' synthetic-pty -before; stty size\r".into(),
            )
            .await
            .unwrap();
        first.wait_text("synthetic-pty-before").await;
        first.wait_text("40 120").await;
        let second = Peer::new("second");
        let restore = attach(
            "second",
            before.attachment_epoch.clone(),
            TerminalAttachIntent::Restore,
        );
        let error = service
            .attach(authority.clone(), second.clone(), restore.clone())
            .await
            .unwrap_err();
        terminal_error(
            error.as_ref(),
            TerminalErrorCode::TERMINAL_TAKEOVER_REQUIRED,
        );
        service.detach_peer(authority.clone(), second.clone());
        service
            .attach(
                authority.clone(),
                second.clone(),
                attach(
                    "second",
                    before.attachment_epoch.clone(),
                    TerminalAttachIntent::Takeover,
                ),
            )
            .await
            .unwrap();
        let error = service
            .input(authority.clone(), first, id.clone(), "stale".into())
            .await
            .unwrap_err();
        terminal_error(error.as_ref(), TerminalErrorCode::TERMINAL_NOT_ATTACHED);
        let old = fixture.controller.current().unwrap();
        old.close(None);
        fixture.ready_after(Some(&old.id)).await;
        let after = service.list(authority.clone(), None).await.unwrap();
        assert_eq!(after.terminal_runtime_id, before.terminal_runtime_id);
        assert_ne!(after.attachment_epoch, before.attachment_epoch);
        assert_eq!(after.terminals[0].terminal_id, id);
        assert_eq!(
            service
                .create(authority.clone(), request, None)
                .await
                .unwrap()
                .terminal
                .terminal_id,
            id
        );
        let restored = Peer::new("restored");
        let error = service
            .attach(authority.clone(), restored.clone(), restore)
            .await
            .unwrap_err();
        terminal_error(error.as_ref(), TerminalErrorCode::TERMINAL_NOT_ATTACHED);
        service
            .attach(
                authority.clone(),
                restored.clone(),
                attach(
                    "second",
                    after.attachment_epoch,
                    TerminalAttachIntent::Restore,
                ),
            )
            .await
            .unwrap();
        let replay: String = restored
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                TerminalStreamServerPayload::TerminalAttached { replay, .. } => Some(
                    replay
                        .iter()
                        .map(|chunk| chunk.data.as_str())
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect();
        assert!(replay.contains("synthetic-pty-before"));
        service
            .input(
                authority.clone(),
                restored.clone(),
                id.clone(),
                "printf '%s%s\\n' synthetic-pty -after\r".into(),
            )
            .await
            .unwrap();
        restored.wait_text("synthetic-pty-after").await;
        assert_eq!(
            service
                .terminate(
                    authority.clone(),
                    id.clone(),
                    "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into(),
                    None
                )
                .await
                .unwrap()
                .terminal_id,
            id
        );
        assert!(
            service
                .list(authority, None)
                .await
                .unwrap()
                .terminals
                .is_empty()
        );
    })
    .await;
}
}
