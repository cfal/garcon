use garcon_interface::execution_runtime::ExecutorServices;
use garcon_link::{
    message_session::{SessionError, SessionSocket},
    session_transport::SessionTransport,
};
use serde_json::json;

use super::*;

#[test]
fn reconnect_wait_respects_lane_deadline_and_fractional_budget() {
    assert_eq!(reconnect_wait(RpcLane::Primary, None, f64::INFINITY), None);
    assert_eq!(
        reconnect_wait(RpcLane::Bulk, None, f64::INFINITY),
        Some(Duration::from_millis(BULK_ACQUIRE_TIMEOUT_MS))
    );
    assert_eq!(
        reconnect_wait(RpcLane::Bulk, Some(9.0), 1.25),
        Some(Duration::from_micros(1250))
    );
    assert_eq!(
        reconnect_wait(RpcLane::Primary, Some(0.5), 8.0),
        Some(Duration::from_micros(500))
    );
    assert_eq!(
        reconnect_wait(RpcLane::Primary, Some(-1.0), 8.0),
        Some(Duration::ZERO)
    );
    assert_eq!(
        reconnect_wait(RpcLane::Primary, Some(f64::MAX), f64::INFINITY),
        Some(Duration::MAX)
    );
}

#[derive(Default)]
struct Peer(Cell<usize>);

impl SessionSocket for Peer {
    fn send(&self, _: String) -> Result<(), SessionError> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }

    fn close(&self) {}
    fn can_send(&self, _: usize) -> bool {
        true
    }
}

#[tokio::test]
async fn a_call_pinned_to_another_worker_instance_fails_as_not_dispatched_without_being_sent() {
    let sessions = RemoteSessions::default();
    let channel = SessionTransport::new(
        "session".into(),
        "worker".into(),
        Rc::new(|_| {}),
        Default::default(),
    )
    .unwrap();
    let peer = Rc::new(Peer::default());
    let _attachment = channel.attach(peer.clone()).unwrap();
    let rpc = ExecutorRpc::new(channel, Default::default());
    rpc.activate();
    sessions.set_backing(
        RpcLane::Primary,
        Some(Rc::new(RemoteSessionBacking {
            info: Rc::new(ExecutorInfo {
                executor_id: "executor".into(),
                instance_id: "worker".into(),
                project_base_path: "/synthetic".into(),
                integration_ids: Vec::new(),
                services: ExecutorServices {
                    files: false,
                    git: false,
                    gh: false,
                    terminals: false,
                    directory_creation: false,
                    browser: false,
                    script_evaluation: false,
                },
            }),
            rpc,
        })),
    );
    sessions.set_availability(ExecutorAvailability::Ready);
    let error = sessions
        .call(
            "",
            RpcMethod::ProjectsInspect,
            Opaque::from_value(json!({"projectPath":"/synthetic"})),
            HeldCallOptions {
                timeout_ms: Some(5_000.0),
                instance_id: Some("retired-worker".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    let error = error.downcast_ref::<AgentCallError>().unwrap();
    assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
    assert_eq!(
        error.message,
        "The executor restarted before the request was sent."
    );
    assert_eq!(peer.0.get(), 0);
}
