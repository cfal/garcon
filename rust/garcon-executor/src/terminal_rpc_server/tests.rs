use std::time::Duration;

use garcon_base::panic_containment::{contain_future, test_fault};
use garcon_contract::terminal::{
    TerminalAttachIntent, TerminalCreateRequest, TerminalCreateResponse, TerminalListResponse,
    TerminalRenameResponse, TerminalServerAttachmentStatus as Status, TerminalTerminateResponse,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_js::Number;
use garcon_link::message_session::SessionSocket;
use garcon_link::session_transport::SessionTransport;
use garcon_runtime::terminals::{
    runtime::TerminalRuntime, terminal_manager::TerminalManagerOptions,
};
use tokio::{task::LocalSet, time::timeout};

use super::*;

struct Socket;

impl SessionSocket for Socket {
    fn send(&self, _: String) -> Result<(), SessionError> {
        Ok(())
    }
    fn close(&self) {}
    fn can_send(&self, _: usize) -> bool {
        true
    }
}

/// Delegates to the runtime and holds each attach open once the runtime owns its peer.
struct HeldAttach(Rc<dyn ExecutionTerminalService>);

#[async_trait::async_trait(?Send)]
impl ExecutionTerminalService for HeldAttach {
    async fn list(
        &self,
        authority: TerminalAuthority,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalListResponse> {
        self.0.list(authority, options).await
    }
    async fn create(
        &self,
        authority: TerminalAuthority,
        request: TerminalCreateRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalCreateResponse> {
        self.0.create(authority, request, options).await
    }
    async fn rename(
        &self,
        authority: TerminalAuthority,
        terminal_id: String,
        title: Option<String>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalRenameResponse> {
        self.0.rename(authority, terminal_id, title, options).await
    }
    async fn terminate(
        &self,
        authority: TerminalAuthority,
        terminal_id: String,
        request_id: String,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<TerminalTerminateResponse> {
        self.0
            .terminate(authority, terminal_id, request_id, options)
            .await
    }
    async fn attach(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        request: TerminalAttachRequest,
    ) -> ExecutorResult<()> {
        self.0.attach(authority, peer, request).await?;
        std::future::pending().await
    }
    async fn input(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        terminal_id: String,
        data: String,
    ) -> ExecutorResult<()> {
        self.0.input(authority, peer, terminal_id, data).await
    }
    async fn resize(
        &self,
        authority: TerminalAuthority,
        peer: Rc<dyn TerminalPeer>,
        terminal_id: String,
        cols: Number,
        rows: Number,
    ) -> ExecutorResult<()> {
        self.0
            .resize(authority, peer, terminal_id, cols, rows)
            .await
    }
    fn detach_peer(&self, authority: TerminalAuthority, peer: Rc<dyn TerminalPeer>) {
        self.0.detach_peer(authority, peer);
    }
    fn disconnect(&self) {
        self.0.disconnect();
    }
}

#[tokio::test]
async fn an_attach_dropped_by_an_outer_boundary_after_a_sibling_panic_releases_its_attachment() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let project = tempfile::tempdir().unwrap();
            let mut options = TerminalManagerOptions::new(project.path().to_str().unwrap().into());
            options.user_shell = Some("/bin/sh".into());
            let runtime = TerminalRuntime::new(options);
            let service = Rc::new(runtime.service("local").unwrap());
            let transport = SessionTransport::new(
                "session".into(),
                "runtime".into(),
                Rc::new(|_| {}),
                Default::default(),
            )
            .unwrap();
            let _attached = transport.attach(Rc::new(Socket)).unwrap();
            let rpc = ExecutorRpc::new(transport.clone(), Default::default());
            let worker = TerminalRpcServer::new(Rc::new(HeldAttach(service.clone())), &rpc);
            let authority = TerminalAuthority {
                key: "synthetic-user".into(),
                expires_at_ms: None,
            };
            let inventory = service.list(authority.clone(), None).await.unwrap();
            let terminal = service
                .create(
                    authority.clone(),
                    TerminalCreateRequest {
                        request_id: "dddddddd-dddd-4ddd-8ddd-dddddddddddd".into(),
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
            let attach = worker.attach(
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
            );
            // The join holds the pending attach in a field, so the boundary drops it only after
            // it has caught the sibling's panic.
            let sibling = async { panic!("synthetic sibling failure") };
            let joined =
                contain_future("test.sibling", futures::future::join(attach, sibling)).await;
            assert!(joined.is_err());
            assert!(worker.attachments.borrow().is_empty());
            assert_eq!(
                service.list(authority, None).await.unwrap().terminals[0].attachment_status,
                Status::Detached
            );
            worker.disconnect();
            transport.close(None);
            service.dispose();
            runtime.shutdown();
        }))
        .await
        .expect("an attach dropped after a sibling panic left its attachment behind");
}

#[tokio::test]
async fn an_attach_that_panics_releases_its_attachment_timer_and_subscription() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let project = tempfile::tempdir().unwrap();
            let mut options = TerminalManagerOptions::new(project.path().to_str().unwrap().into());
            options.user_shell = Some("/bin/sh".into());
            let runtime = TerminalRuntime::new(options);
            let service = Rc::new(runtime.service("local").unwrap());
            let transport = SessionTransport::new(
                "session".into(),
                "runtime".into(),
                Rc::new(|_| {}),
                Default::default(),
            )
            .unwrap();
            let _attached = transport.attach(Rc::new(Socket)).unwrap();
            let rpc = ExecutorRpc::new(transport.clone(), Default::default());
            let worker = TerminalRpcServer::new(service.clone(), &rpc);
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
            let request = |attachment_epoch| TerminalAttachRequest {
                r#type: TerminalAttachKind::TerminalAttach,
                terminal_id: terminal.clone(),
                client_id: "synthetic".into(),
                after_sequence: Number(0.0),
                intent: TerminalAttachIntent::Restore,
                attachment_epoch,
                attachment_id: Some("attachment".into()),
            };
            let status = async || {
                service
                    .list(authority.clone(), None)
                    .await
                    .unwrap()
                    .terminals[0]
                    .attachment_status
            };

            // The expiring authority gives the failed attachment a timer that would detach
            // its successor under the same id.
            let expiring = TerminalAuthority {
                expires_at_ms: Some(SystemClock.now_ms() as u64 + 200),
                ..authority.clone()
            };
            {
                let _fault = test_fault::arm_once("terminals.attach");
                let attached = contain_future(
                    "test.attach",
                    worker.attach(
                        expiring,
                        "attachment".into(),
                        request(inventory.attachment_epoch.clone()),
                    ),
                )
                .await;
                assert!(attached.is_err());
            }
            assert!(worker.attachments.borrow().is_empty());
            assert_eq!(status().await, Status::Detached);

            let epoch = service
                .list(authority.clone(), None)
                .await
                .unwrap()
                .attachment_epoch;
            worker
                .attach(authority.clone(), "attachment".into(), request(epoch))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(
                worker
                    .require_attachment("attachment", &authority, &terminal)
                    .is_ok()
            );
            assert_eq!(status().await, Status::Attached);
            worker.disconnect();
            transport.close(None);
            service.dispose();
            runtime.shutdown();
        }))
        .await
        .expect("a panicking attach left its attachment or timer behind");
}
