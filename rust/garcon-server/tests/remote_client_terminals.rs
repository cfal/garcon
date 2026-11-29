//! Native counterpart to server/remote/__tests__/terminals-rpc.test.js.

#![cfg(unix)]

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{cell::RefCell, rc::Rc};

use garcon_contract::{
    terminal::{
        TerminalAttachIntent, TerminalCreateRequest, TerminalErrorCode,
        TerminalStreamServerMessage, TerminalStreamServerPayload,
    },
    terminal_error::TerminalError,
};
use garcon_interface::terminals::{
    TerminalAttachKind, TerminalAttachRequest, TerminalAuthority, TerminalPeer,
};
use garcon_js::Number;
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
