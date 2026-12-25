use std::{collections::BTreeSet, time::Duration};

use garcon_base::log::Logger;
use garcon_stores::workflows::{
    errors::{WorkflowResult, WorkflowStoreErrorKind},
    records::{PendingTimer, TimerFireOutcome},
};

use super::{DriverPhase, WorkflowDriver};

const CLOCK_RECHECK: Duration = Duration::from_secs(1);
const STORE_FAILURE_BACKOFF: Duration = Duration::from_secs(5);

impl WorkflowDriver {
    pub(super) fn start_timers(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.phase != DriverPhase::TimersNotStarted {
                return;
            }
            state.phase = DriverPhase::TimersStarted;
        }
        let Some(driver) = self.this.upgrade() else {
            return;
        };
        self.tasks.spawn_local(async move {
            driver.drive_timers().await;
        });
    }

    async fn drive_timers(&self) {
        let mut cursor = None;
        let mut unreadable = BTreeSet::new();
        while !self.sealed() {
            match self.timer_step(&mut cursor, &mut unreadable).await {
                Ok(Some(Duration::ZERO)) => continue,
                Ok(delay) => self.wait_for_timer_change(delay).await,
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow timers could not advance: {}",
                        error.message
                    ));
                    self.wait_for_timer_change(Some(STORE_FAILURE_BACKOFF))
                        .await;
                }
            }
        }
    }

    async fn wait_for_timer_change(&self, delay: Option<Duration>) {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => {}
            () = self.timer_changed.notified() => {}
            () = async {
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                } else {
                    std::future::pending().await
                }
            } => {}
        }
    }

    async fn timer_step(
        &self,
        cursor: &mut Option<PendingTimer>,
        unreadable: &mut BTreeSet<String>,
    ) -> WorkflowResult<Option<Duration>> {
        let Some(due) = self.deps.journal.next_timer_due().await? else {
            *cursor = None;
            return Ok(None);
        };
        let now = self.deps.clock.now_ms();
        if due > now {
            *cursor = None;
            return Ok(Some(
                Duration::from_millis(due.abs_diff(now)).min(CLOCK_RECHECK),
            ));
        }
        let page = self.deps.journal.due_timers(now, cursor.take()).await?;
        *cursor = page.next_cursor;
        let mut progressed = false;
        let mut wake = BTreeSet::new();
        let mut failure = None;
        for timer in page.items {
            if self.sealed() {
                break;
            }
            if self.is_fenced(&timer.run_id) || unreadable.contains(&timer.run_id) {
                continue;
            }
            let result = self
                .deps
                .journal
                .fire_timer(
                    timer.run_id.clone(),
                    timer.operation_id,
                    timer.due_at_ms,
                    self.deps.clock.now_ms(),
                )
                .await;
            match result {
                Ok(TimerFireOutcome::Fired { .. }) => {
                    progressed = true;
                    wake.insert(timer.run_id);
                }
                Ok(TimerFireOutcome::NotPending) => {}
                Ok(TimerFireOutcome::NotDue) => break,
                Err(error)
                    if matches!(
                        error.kind,
                        WorkflowStoreErrorKind::UnreadableRun
                            | WorkflowStoreErrorKind::IncompatibleSchema
                    ) =>
                {
                    self.logger.warn(&format!(
                        "The timers of workflow run {} are skipped: {}",
                        timer.run_id, error.message
                    ));
                    unreadable.insert(timer.run_id);
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        for run in wake {
            self.wake(&run);
        }
        match failure {
            Some(error) => Err(error),
            None if cursor.is_some() || progressed => Ok(Some(Duration::ZERO)),
            None => Ok(Some(CLOCK_RECHECK)),
        }
    }
}
