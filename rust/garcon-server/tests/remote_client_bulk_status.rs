//! Native counterpart to server/remote/__tests__/bulk-status.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{cell::RefCell, rc::Rc};

use garcon_contract::executors::{ExecutorBulkAvailability, ExecutorBulkStatus, ExecutorError};
use garcon_interface::execution_runtime::ExecutorAvailability;
use remote_faults::in_both_directions_from_dial;

remote_fault_test! {
async fn bulk_status_distinguishes_initial_setup_recovery_and_parent_loss() {
    in_both_directions_from_dial(async |fixture| {
        let mut attempts = fixture
            .from_controller
            .hold_bulk("request", "calls.reconcile");
        let initial = attempts.recv().await.unwrap();
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(
            fixture.client.bulk_status(),
            ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Connecting,
                last_error: None,
            }
        );
        let primary = fixture.controller.current().unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let recorded = changes.clone();
        let _listen = fixture
            .client
            .on_bulk_changed(Rc::new(move |status| recorded.borrow_mut().push(status)));
        initial.release();
        fixture.ready_after(None).await;
        assert_eq!(
            *changes.borrow(),
            [ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Ready,
                last_error: None,
            }]
        );

        let bulk = fixture.controller.bulk().unwrap();
        bulk.close(Some(Rc::new(std::io::Error::other("Synthetic bulk loss"))));
        let recovered = attempts.recv().await.unwrap();
        assert_ne!(recovered.session.id, bulk.id);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        assert_eq!(
            fixture.client.bulk_status(),
            ExecutorBulkStatus {
                availability: ExecutorBulkAvailability::Reconnecting,
                last_error: Some(ExecutorError {
                    code: "EXECUTOR_BULK_UNAVAILABLE".into(),
                    message: "Synthetic bulk loss".into()
                }),
            }
        );
        assert_eq!(changes.borrow().len(), 2);
        fixture.round_trip().await;
        recovered.release();
        fixture.ready_after(None).await;
        assert_eq!(changes.borrow().len(), 3);
        assert_eq!(fixture.client.bulk_status().last_error, None);
        assert_eq!(fixture.controller.current().unwrap().id, primary.id);

        primary.close(None);
        assert_eq!(
            fixture.client.bulk_status().availability,
            ExecutorBulkAvailability::Offline
        );
        assert_eq!(
            fixture.client.availability(),
            ExecutorAvailability::Reconnecting
        );
        assert_eq!(changes.borrow().len(), 4);
        fixture.client.dispose().await.unwrap();
        assert_eq!(
            fixture.client.bulk_status().availability,
            ExecutorBulkAvailability::Offline
        );
    })
    .await;
}
}
