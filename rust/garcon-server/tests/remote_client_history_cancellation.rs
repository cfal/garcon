//! Native counterpart to integration-tests/tests/server/executor-history-cancellation.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use futures::{StreamExt, poll};
use garcon_interface::{
    execution_runtime::ExecutorAvailability, native_history::AgentHistoryImportRequest,
};
use remote_faults::{assert_unknown, chat, in_both_directions};
use tokio_util::sync::CancellationToken;

remote_fault_test! {
async fn cancelled_history_opens_release_late_readers_on_their_original_session() {
    in_both_directions(async |fixture| {
        let integration = fixture.integration().await;
        let history = integration.native_history_import.as_ref().unwrap();
        let mut held = fixture.from_worker.hold("result", "history.open");
        let mut closed = fixture.from_worker.observe("result", "history.close");
        let mut closing = fixture.from_controller.observe("request", "history.close");
        for _ in 0..17 {
            let signal = CancellationToken::new();
            let mut stream = history.load(
                AgentHistoryImportRequest {
                    chat: chat(&fixture.project),
                    signal: signal.clone(),
                },
                None,
            );
            let mut next = Box::pin(stream.next());
            assert!(poll!(&mut next).is_pending());
            let reply = held.recv().await.unwrap();
            let session = reply.session.id.clone();
            let reference = reply.body["value"].clone();
            fixture.round_trip().await;
            signal.cancel();
            assert_unknown(next.await.unwrap().unwrap_err().as_ref());
            reply.release();
            let close = closing.recv().await.unwrap();
            assert_eq!(close.session.id, session);
            assert_eq!(close.body["request"], reference);
            assert_eq!(closed.recv().await.unwrap().session.id, session);
            assert!(closed.try_recv().is_err());
        }
        fixture.round_trip().await;
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(fixture.provider.imports.get(), 0);
    })
    .await;
}
}
