use std::{collections::BTreeSet, time::Duration};

use garcon_base::log::Logger;
use garcon_stores::workflows::{
    errors::WorkflowResult,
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
        while !self.sealed() {
            match self.timer_step(&mut cursor).await {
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
        for timer in page.items {
            if self.sealed() {
                break;
            }
            if self.is_fenced(&timer.run_id) {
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
                Err(error) if self.deps.journal.is_available() => self.logger.warn(&format!(
                    "The timer of workflow run {} could not fire: {}",
                    timer.run_id, error.message
                )),
                Err(error) => return Err(error),
            }
        }
        for run in wake {
            self.wake(&run);
        }
        if cursor.is_some() || progressed {
            Ok(Some(Duration::ZERO))
        } else {
            Ok(Some(CLOCK_RECHECK))
        }
    }
}
