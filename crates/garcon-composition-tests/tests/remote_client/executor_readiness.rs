//! Tests executor readiness: the worker learns the controller identity and the
//! remote waits for its lifecycle.

use crate::{
    remote_fault_test,
    support::remote_faults::{AGENT, in_both_directions_from_dial},
};

use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_interface::{errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability};

remote_fault_test! {
async fn worker_receives_controller_identity_and_remote_waits_for_lifecycle() {
    in_both_directions_from_dial(async |fixture| {
        let id = fixture.client.id();
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
        let error = fixture.client.get_agent_integration(AGENT, None).await.err().unwrap();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        let mut startup = fixture.from_worker.hold("result", "lifecycle.start");
        let started = startup.recv().await.unwrap();
        assert_eq!(started.session.executor_id, id);
        assert_eq!(fixture.worker_link.executor_id().as_deref(), Some(id));
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Offline);
        started.release();
        fixture.ready_after(None).await;
        assert_eq!(fixture.integration().await.producers.scope().unwrap().executor_id, id);
    })
    .await;
}
}
