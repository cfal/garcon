//! Native counterparts to server/legacy/server/remote/transport/__tests__/rpc-admission.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::agent_execution::{AgentAttachment, AgentAttachmentKind};
use garcon_interface::{
    errors::AgentDeliveryOutcome, execution_runtime::ExecutorAvailability,
    execution_v5::AgentStartRequestV5,
};
use garcon_link::session_socket::SESSION_MESSAGE_BYTES;
use remote_faults::{context, in_both_directions, start};

remote_fault_test! {
async fn oversized_attachments_reject_before_dispatch_without_retiring_the_executor() {
    oversized_start(|request| {
        let data = format!(
            "data:image/png;base64,{}",
            "AAAA".repeat(7 * 1024 * 1024 / 3)
        );
        request.attachments = ["first.png", "second.png"]
            .into_iter()
            .map(|name| AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data: data.clone(),
                name: Some(name.into()),
                mime_type: "image/png".into(),
            })
            .collect();
    })
    .await;
}
}

remote_fault_test! {
async fn rpc_frame_admission_counts_the_bytes_added_by_json_escaping() {
    oversized_start(|request| {
        request.prompt = "\u{001f}".repeat(3 * 1024 * 1024);
        assert!(request.prompt.len() < SESSION_MESSAGE_BYTES);
    })
    .await;
}
}

async fn oversized_start(change: impl Fn(&mut AgentStartRequestV5)) {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "synthetic-size-check").await;
        let valid = start(ctx);
        let mut oversized = valid.clone();
        change(&mut oversized);
        assert!(serde_json::to_vec(&oversized).unwrap().len() > SESSION_MESSAGE_BYTES);
        let before = fixture.controller.current().unwrap();
        let mut sent = fixture
            .from_controller
            .observe("request", "execution.start");
        let failure = integration
            .execution
            .start(oversized, None)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(failure.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert_eq!(fixture.provider.launches.get(), 0);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(fixture.controller.current().unwrap().id, before.id);
        assert!(sent.try_recv().is_err());
        integration.execution.start(valid, None).await.unwrap();
        assert_eq!(sent.recv().await.unwrap().session.id, before.id);
        assert_eq!(fixture.provider.launches.get(), 1);
    })
    .await;
}
