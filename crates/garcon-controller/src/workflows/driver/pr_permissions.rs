use std::{future::pending, time::Duration};

use garcon_base::log::Logger;
use garcon_contract::pull_request_reviews::PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES;
use garcon_execution::managed_operation::{
    ManagedStopOutcome, ManagedTurnEvent, ManagedTurnEvidence, observer::ManagedPermissionWatch,
};
use garcon_stores::workflows::{
    pr_reviews::PrReviewFailure,
    records::{AttemptRef, Settlement},
};
use tokio::time::Instant;

use super::{
    WorkflowDriver,
    observe::{Recorded, Watched, failed, unknown},
    ports::TurnEvents,
};

pub(super) const PERMISSION_TIMEOUT: Duration =
    Duration::from_secs(PULL_REQUEST_REVIEW_PERMISSION_TIMEOUT_MINUTES * 60);
const STOP_RETRY: Duration = Duration::from_secs(30);
const STOP_LIMIT: Duration = Duration::from_secs(30);
const UNCERTAIN: &str = "The pull request workflow's permission guard closed and the exact turn could not be confirmed stopped.";

pub(super) async fn wait_for_expiry(permissions: Option<&ManagedPermissionWatch>) {
    match permissions {
        Some(permissions) => permissions.wait_expired().await,
        None => pending().await,
    }
}

impl WorkflowDriver {
    pub(super) fn close_pr_dispatches(&self, run_id: &str) {
        for ((owner, _), live) in self.attempts.borrow().iter() {
            if owner == run_id {
                live.close_fence();
            }
        }
    }

    async fn fail_pr_turn(&self, attempt: &AttemptRef, failure: PrReviewFailure) -> bool {
        match self
            .deps
            .journal
            .fail_pr_review_turn(attempt.clone(), failure)
            .await
        {
            Ok(()) => true,
            Err(error) => {
                self.logger.warn(&format!(
                    "Could not fence pull request workflow {}: {}",
                    attempt.run_id, error.message,
                ));
                false
            }
        }
    }

    pub(super) async fn persist_pr_turn_failure(
        &self,
        attempt: &AttemptRef,
        failure: PrReviewFailure,
    ) -> bool {
        while !self.fail_pr_turn(attempt, failure).await {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return false,
                () = tokio::time::sleep(STOP_RETRY) => {}
            }
        }
        true
    }

    pub(super) async fn stop_permission_timeout(
        &self,
        watched: &Watched,
        attempt: &AttemptRef,
        mut events: Box<dyn TurnEvents>,
        recorded: Recorded,
    ) {
        self.close_pr_dispatches(&attempt.run_id);
        let fence = self.fence(&attempt.run_id);
        let failure = if watched
            .permissions
            .as_ref()
            .is_some_and(ManagedPermissionWatch::observation_lost)
        {
            PrReviewFailure::PermissionObservationLost
        } else {
            PrReviewFailure::PermissionTimeout
        };
        let fenced = self.fail_pr_turn(attempt, failure).await;
        let settled = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return,
            () = definite_terminal(events.as_mut(), watched.permissions.as_ref()) => true,
            settled = self.retry_review_interrupt(watched) => settled,
        };
        if !fenced && !self.persist_pr_turn_failure(attempt, failure).await {
            return;
        }
        drop(fence);
        match (recorded, settled) {
            (Recorded::Claimed, true) => {
                self.settle(watched, failed(failure.message())).await;
            }
            (Recorded::Unknown, true) => {
                self.reconcile(
                    watched,
                    Settlement::Failed {
                        reason: failure.message().into(),
                    },
                )
                .await;
            }
            (Recorded::Claimed, false) => {
                self.settle(watched, unknown(UNCERTAIN)).await;
            }
            (Recorded::Unknown, false) => {}
        }
    }

    async fn retry_review_interrupt(&self, watched: &Watched) -> bool {
        loop {
            let next = Instant::now() + STOP_RETRY;
            match tokio::time::timeout(
                STOP_LIMIT,
                self.deps.managed.interrupt_review(&watched.turn),
            )
            .await
            {
                Ok(Ok(ManagedStopOutcome::AlreadyIdle)) => return true,
                Ok(Ok(ManagedStopOutcome::NotCurrent)) => {
                    tokio::time::sleep_until(next).await;
                    return false;
                }
                Ok(Ok(ManagedStopOutcome::InterruptRequested)) => {}
                _ => self.logger.warn(&format!(
                    "Could not stop permission-fenced pull request turn {}/{}; retrying.",
                    watched.turn.chat_id, watched.turn.turn_id,
                )),
            }
            tokio::time::sleep_until(next).await;
        }
    }
}

async fn definite_terminal(
    events: &mut dyn TurnEvents,
    permissions: Option<&ManagedPermissionWatch>,
) {
    while let Some(event) = events.next().await {
        if permissions.is_some_and(ManagedPermissionWatch::terminal_committed) {
            return;
        }
        match event {
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Unknown { .. },
            } => break,
            ManagedTurnEvent::Settled { .. } => return,
            _ => {}
        }
    }
    pending().await
}
