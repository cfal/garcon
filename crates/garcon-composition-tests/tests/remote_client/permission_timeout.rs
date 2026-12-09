//! Tests that permission replies cap caller timeouts and reject invalid values
//! before the RPC.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, rc::Rc};

use garcon_base::{executor_disconnect::as_agent_call_error, subscription::Subscription};
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::ExecutorAvailability,
    producer::AgentPermissionRespondRequest,
    resources::{AgentPermissionResponseKind, AgentResourceRef, ExecutorCallOptions},
};
use garcon_link::rpc::{ExecutorRpc, RpcTimeout};
use remote_faults::in_both_directions_with_reverse_requests;
use tokio::sync::mpsc;

remote_fault_test! {
async fn permission_replies_cap_caller_timeouts_and_reject_invalid_values_before_rpc() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let observed = calls.clone();
    let bind = Rc::new(move |rpc: Rc<ExecutorRpc>| {
        let observed = observed.clone();
        rpc.set_test_before_call(Rc::new(move |method, options| {
            if method == "permissions.respond" {
                let RpcTimeout::Milliseconds(timeout) = options.timeout else {
                    panic!("expected a bounded permission call");
                };
                observed.borrow_mut().push(timeout);
            }
        }));
    });
    in_both_directions_with_reverse_requests(bind, async |fixture| {
        let integration = fixture.integration().await;
        let request = AgentPermissionRespondRequest {
            response: AgentResourceRef {
                scope: integration.producers.scope().unwrap(),
                kind: AgentPermissionResponseKind::PermissionResponse,
                id: "synthetic-response".into(),
            },
            decision: PermissionDecisionPayload {
                allow: true,
                always_allow: None,
                response: None,
            },
        };
        let respond = |timeout_ms| {
            integration.permissions.respond(
                request.clone(),
                Some(ExecutorCallOptions {
                    timeout_ms,
                    ..Default::default()
                }),
            )
        };
        calls.borrow_mut().clear();
        for timeout in [None, Some(60_000.0), Some(25.0)] {
            respond(timeout).await.unwrap_err();
        }
        assert_eq!(*calls.borrow(), [20_000, 20_000, 25]);
        for timeout in [0.0, -1.0, f64::INFINITY, f64::NAN, 1.5] {
            let error = respond(Some(timeout)).await.unwrap_err();
            assert!(error.to_string().contains("positive safe integer"));
        }
        let (send, mut changed) = mpsc::unbounded_channel();
        let _availability = Subscription::new(fixture.client.on_availability_changed(Rc::new(
            move |state| {
                send.send(state).unwrap();
            },
        )));
        fixture.worker_link.dispose().await;
        assert_eq!(
            changed.recv().await.unwrap(),
            ExecutorAvailability::Reconnecting
        );
        let error = respond(Some(25.0)).await.unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert_eq!(*calls.borrow(), [20_000, 20_000, 25]);
    })
    .await;
}
}
