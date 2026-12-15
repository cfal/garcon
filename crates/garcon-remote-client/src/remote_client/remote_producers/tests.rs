use garcon_base::log::create_logger;
use garcon_interface::{
    execution_runtime::{ExecutorAvailability, ExecutorInfo, ExecutorServices},
    resources::AgentProducerBindingKind,
};
use garcon_link::{
    message_session::{MessageSessionAttachment, SessionSocket},
    rpc::ExecutorRpc,
    session_transport::{SessionTransport, SessionTransportOptions},
};
use tokio::sync::Notify;

use super::*;

#[derive(Default)]
struct Peer {
    frames: RefCell<Vec<Value>>,
    sent: Notify,
}

impl SessionSocket for Peer {
    fn send(&self, frame: String) -> Result<(), SessionError> {
        self.frames
            .borrow_mut()
            .push(garcon_js::json::from_str(&frame).unwrap());
        self.sent.notify_one();
        Ok(())
    }

    fn close(&self) {}
}

struct Connected {
    backing: Rc<RemoteSessionBacking>,
    transport: Rc<SessionTransport>,
    peer: Rc<Peer>,
    _attachment: MessageSessionAttachment,
}

impl Connected {
    fn new(id: &str) -> Self {
        let info = Rc::new(ExecutorInfo {
            executor_id: "executor".into(),
            instance_id: "worker".into(),
            project_base_path: "/synthetic".into(),
            integration_ids: vec!["fixture".into()],
            services: ExecutorServices {
                files: false,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                browser: false,
                script_evaluation: false,
            },
        });
        let transport = SessionTransport::new(
            id.into(),
            info.instance_id.clone(),
            Rc::new(|_| {}),
            SessionTransportOptions {
                executor_id: info.executor_id.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        let peer = Rc::new(Peer::default());
        let attachment = transport.attach(peer.clone()).unwrap();
        let rpc = ExecutorRpc::new(transport.clone(), Default::default());
        rpc.activate();
        Self {
            backing: Rc::new(RemoteSessionBacking { info, rpc }),
            transport,
            peer,
            _attachment: attachment,
        }
    }

    fn binding(&self) -> Binding {
        Binding::new(
            AgentProducerBinding {
                scope: self.backing.scope("fixture"),
                kind: AgentProducerBindingKind::Producer,
                id: "binding".into(),
            },
            self.backing.clone(),
        )
    }

    async fn cancellation(&self, run_id: &str) {
        tokio::time::timeout(Duration::from_secs(5), self.peer.sent.notified())
            .await
            .unwrap();
        let frames = self.peer.frames.borrow();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0]["method"],
            RpcMethod::ProducersCancelLaunch.as_str()
        );
        assert_eq!(frames[0]["request"]["binding"]["id"], "binding");
        assert_eq!(frames[0]["request"]["runId"], run_id);
    }
}

#[tokio::test]
async fn the_next_owner_can_install_a_consumer_after_the_first_guard_drops() {
    let producers = RemoteProducers::new(
        "fixture".into(),
        Rc::new(RemoteSessions::default()),
        Rc::new(create_logger("fixture")),
    );
    let consumer = || Rc::new(fixture::FixtureConsumer(Rc::new(create_logger("fixture"))));
    let first = producers.install_remote_consumer(consumer()).unwrap();
    assert!(producers.consumer.current().is_some());
    drop(first);
    assert!(producers.consumer.current().is_none());
    let second = producers.install_remote_consumer(consumer()).unwrap();
    assert!(producers.consumer.current().is_some());
    drop(second);
    assert!(producers.consumer.current().is_none());
}

#[tokio::test]
async fn lost_launch_stop_claims_a_reconnect_waiter_before_the_replacement_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let sessions = Rc::new(RemoteSessions::default());
            let current = Connected::new("original");
            let producers = RemoteProducers::new(
                "fixture".into(),
                sessions.clone(),
                Rc::new(create_logger("fixture")),
            );
            let binding = current.binding();
            sessions.set_backing(RpcLane::Primary, Some(current.backing.clone()));
            sessions.set_availability(ExecutorAvailability::Ready);
            producers.cancel_launch(&binding, "ready-run");
            current.cancellation("ready-run").await;

            sessions.set_availability(ExecutorAvailability::Reconnecting);
            sessions.set_backing(RpcLane::Primary, None);
            current.transport.close(None);
            producers.cancel_launch(&binding, "lost-run");
            assert_eq!(
                sessions.admission.outgoing.snapshot().primary,
                1,
                "Stop must reserve a reconnect waiter before the caller continues",
            );
            let replacement = Connected::new("replacement");
            sessions.set_backing(RpcLane::Primary, Some(replacement.backing.clone()));
            sessions.set_availability(ExecutorAvailability::Ready);
            replacement.cancellation("lost-run").await;
            assert_eq!(sessions.admission.outgoing.snapshot().primary, 0);
            replacement.transport.close(None);
        })
        .await;
}

#[tokio::test]
async fn retiring_ingress_allows_launch_cleanup_to_reenter_the_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let current = Connected::new("original");
            let binding = Rc::new(current.binding());
            let weak = Rc::downgrade(&binding);
            let settled = CancellationToken::new();
            let observed = settled.clone();
            let cleanup = Subscription::new(move || {
                let binding = weak.upgrade().unwrap();
                assert!(
                    binding.inner.try_borrow_mut().is_ok(),
                    "launch cleanup retained the binding borrow"
                );
                assert!(observed.is_cancelled());
                assert!(binding.inner.borrow().unsettled.is_empty());
                assert!(!binding.can_acknowledge());
                binding.fence();
            });
            let send: Rc<LaunchSend> = Rc::new(move |_| {
                let _guard = &cleanup;
                panic!("retired launch was replayed")
            });
            binding.inner.borrow_mut().unsettled.insert(
                "run".into(),
                Rc::new(UnsettledLaunch {
                    send: RefCell::new(Some(send)),
                    settled,
                }),
            );
            assert!(binding.retire_ingress(BindingIngress::Failed));
            assert!(binding.lifetime.is_cancelled());
            assert!(binding.inner.borrow().ingress == BindingIngress::Failed);
        })
        .await;
}
