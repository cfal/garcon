//! Native counterparts to server/legacy/server/remote/transport/__tests__/rpc-disconnect.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, rc::Rc};

use futures::poll;
use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    resources::{AgentProducerBindingKind, AgentResourceRef},
};
use garcon_js::json::Opaque;
use garcon_link::{rpc::ExecutorRpc, rpc_lane::RpcLane, websocket_link::LinkClosureCause};
use remote_faults::{
    assert_unknown, context, in_both_directions, in_both_directions_with_reverse_requests, start,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

remote_fault_test! {
async fn a_malformed_frame_retires_its_named_session_without_echoing_the_payload() {
    in_both_directions(async |fixture| {
        let old = fixture.controller.current().unwrap();
        let (send, mut closures) = mpsc::unbounded_channel();
        let _subscription = fixture.controller.on_closure(Rc::new(move |closure| {
            if closure.lane == RpcLane::Primary {
                send.send(closure.clone()).unwrap();
            }
        }));
        fixture
            .worker_link
            .current()
            .unwrap()
            .channel
            .send_test_held(r#"{"type": SYNTHETIC_SENTINEL}"#.into())
            .unwrap();
        let closure = closures.recv().await.unwrap();
        assert_eq!(closure.session_id, old.id);
        assert_eq!(closure.primary_session_id, old.id);
        assert_eq!(closure.cause, LinkClosureCause::SessionRetired);
        assert_eq!(closure.count, 1);
        assert_eq!(
            closure.reason.as_deref(),
            Some("Malformed executor RPC frame")
        );
        assert!(
            !serde_json::to_string(&closure)
                .unwrap()
                .contains("SYNTHETIC_SENTINEL")
        );
        fixture.ready_after(Some(&old.id)).await;
        assert!(closures.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn a_lost_start_reply_fails_once_without_redispatch() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "lost-start-result").await;
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut lost = fixture
            .from_worker
            .disconnect_once("result", "execution.start");
        let error = integration
            .execution
            .start(start(ctx), None)
            .await
            .unwrap_err();
        assert_unknown(error.as_ref());
        assert_eq!(
            error.to_string(),
            "The connection to the executor dropped before it replied."
        );
        let original = sent.recv().await.unwrap();
        assert_eq!(lost.recv().await.unwrap().session.id, original.session.id);
        fixture.ready_after(Some(&original.session.id)).await;
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert_eq!(fixture.provider.aborts.get(), 0);
        assert!(sent.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn a_malformed_error_retires_the_rpc_and_settles_its_pending_start() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "invalid-start-error").await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        entry.await.unwrap();
        let request = sent.recv().await.unwrap();
        fixture
            .worker_link
            .current()
            .unwrap()
            .send(
                json!({
                    "type":"error", "id":request.body["id"], "error":{"outcome":"unknown"}
                })
                .to_string(),
            )
            .unwrap();
        assert_unknown(launch.await.unwrap_err().as_ref());
        assert!(!request.session.connected());
        release.send(()).unwrap();
        fixture.ready_after(Some(&request.session.id)).await;
        fixture.round_trip().await;
        assert_eq!(fixture.provider.launches.get(), 1);
        assert!(sent.try_recv().is_err());
    })
    .await;
}
}

// Mirrors server/legacy/server/remote/server/__tests__/executor-rpc-server.test.ts.
remote_fault_test! {
async fn producer_resume_requires_a_nonnegative_integer_acknowledgement() {
    let rpc = Rc::new(RefCell::new(None));
    let latest = rpc.clone();
    in_both_directions_with_reverse_requests(
        Rc::new(move |endpoint: Rc<ExecutorRpc>| {
            if endpoint.transport.lane == RpcLane::Primary {
                latest.replace(Some(endpoint));
            }
        }),
        async |fixture| {
            let integration = fixture.integration().await;
            let binding = AgentResourceRef {
                scope: integration.producers.scope().unwrap(),
                kind: AgentProducerBindingKind::Producer,
                id: "synthetic-absent-binding".into(),
            };
            let rpc = rpc.borrow().as_ref().unwrap().clone();
            let resume = |request| {
                rpc.call(
                    &binding.scope.integration_id,
                    "producers.resume",
                    Opaque::from_value(json!({"bindings":[request]})),
                    Default::default(),
                )
            };
            for request in [
                json!({"binding":binding}),
                json!({"binding":binding,"acknowledgedSeq":-1}),
                json!({"binding":binding,"acknowledgedSeq":1.5}),
                json!({"binding":binding,"acknowledgedSeq":"3"}),
            ] {
                let error = resume(request).await.unwrap_err();
                let error = as_agent_call_error(error.as_ref()).unwrap();
                assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
                assert_eq!(error.message, "Invalid producer resume request");
                assert!(rpc.transport.connected());
            }
            assert_eq!(
                resume(json!({"binding":binding,"acknowledgedSeq":0}))
                    .await
                    .unwrap()
                    .unwrap()
                    .as_value(),
                &json!({"resumed":[]})
            );
        },
    )
    .await;
}
}
