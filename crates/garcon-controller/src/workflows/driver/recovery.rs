use std::collections::HashMap;

use garcon_base::log::Logger;
use garcon_contract::workflows::{WorkflowOperationKind, WorkflowOperationStatus};
use garcon_stores::workflows::{
    errors::WorkflowResult,
    records::{AttemptRecord, AttemptStatus, OpenedJournal, OperationRecord, RunFilter, RunStatus},
};

use super::{
    WorkflowDriver,
    observe::{Recorded, Watched},
    reserved_turn,
};

const MAX_RECOVERED_WATCHES: usize = 256;

struct UnknownAttempt {
    operation_id: String,
    kind: WorkflowOperationKind,
    attempt: AttemptRecord,
}

impl WorkflowDriver {
    pub(crate) async fn recover(&self, opened: &OpenedJournal) {
        if !opened.recovered.is_empty() {
            self.logger.info(&format!(
                "{} workflow attempts were claimed before restart and are now unknown",
                opened.recovered.len()
            ));
        }
        let mut watched = 0;
        let mut cursor = None;
        loop {
            let page = match self.deps.journal.runs(RunFilter::Unarchived, cursor).await {
                Ok(page) => page,
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow recovery could not list runs: {}",
                        error.message
                    ));
                    return;
                }
            };
            for run in page.items {
                if run.attention.unknown > 0 && watched < MAX_RECOVERED_WATCHES {
                    watched += self
                        .watch_unknown(&run.id, MAX_RECOVERED_WATCHES - watched)
                        .await;
                }
                if run.status == RunStatus::Active {
                    self.wake(&run.id);
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        if watched == MAX_RECOVERED_WATCHES {
            self.logger.warn(
                "Workflow recovery reached its watch limit; further unknown attempts remain for explicit resolution",
            );
        }
    }

    async fn watch_unknown(&self, run_id: &str, limit: usize) -> usize {
        let unknown = match self.unknown_attempts(run_id).await {
            Ok(unknown) => unknown,
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {run_id} unknown attempts could not be read: {}",
                    error.message
                ));
                return 0;
            }
        };
        let mut watched = 0;
        for unknown in unknown.into_iter().take(limit) {
            let Some(turn) = reserved_turn(&unknown.attempt.reservation) else {
                continue;
            };
            let events = match self.deps.managed.watch(turn.clone()) {
                Ok(events) => events,
                Err(error) => {
                    self.logger.warn(&format!(
                        "Workflow run {run_id} could not watch an unknown attempt: {error}"
                    ));
                    continue;
                }
            };
            let Some(driver) = self.this.upgrade() else {
                return watched;
            };
            let target = Watched {
                run_id: run_id.to_owned(),
                operation_id: unknown.operation_id,
                number: unknown.attempt.number,
                executor_id: unknown.attempt.reservation.executor_id,
                kind: unknown.kind,
                turn,
                intake: None,
                live: None,
            };
            self.tasks.spawn_local(async move {
                driver.observe(&target, events, Recorded::Unknown).await;
            });
            watched += 1;
        }
        watched
    }

    async fn unknown_attempts(&self, run_id: &str) -> WorkflowResult<Vec<UnknownAttempt>> {
        let mut operations: HashMap<String, OperationRecord> = HashMap::new();
        let mut cursor = None;
        loop {
            let page = self
                .deps
                .journal
                .operations(run_id.to_owned(), cursor)
                .await?;
            operations.extend(
                page.items
                    .into_iter()
                    .filter(|operation| operation.status == WorkflowOperationStatus::Unknown)
                    .map(|operation| (operation.id.clone(), operation)),
            );
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        let mut unknown = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .deps
                .journal
                .attempts(run_id.to_owned(), cursor)
                .await?;
            for attempt in page.items {
                let Some(operation) = operations.get(&attempt.operation_id) else {
                    continue;
                };
                if attempt.status == AttemptStatus::Unknown
                    && attempt.number == operation.attempts
                    && attempt.late_outcome.is_none()
                {
                    unknown.push(UnknownAttempt {
                        operation_id: operation.id.clone(),
                        kind: operation.kind,
                        attempt,
                    });
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(unknown)
    }
}
