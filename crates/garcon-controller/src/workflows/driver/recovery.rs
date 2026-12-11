use std::collections::{BTreeMap, HashMap};

use garcon_base::log::Logger;
use garcon_contract::workflows::WorkflowOperationKind;
use garcon_stores::workflows::{
    errors::WorkflowResult,
    records::{AttemptRef, OpenedJournal, RunFilter, RunStatus},
};

use super::{
    WorkflowDriver,
    observe::{Recorded, Watched},
    reserved_turn,
};

const MAX_RECOVERED_WATCHES: usize = 256;

impl WorkflowDriver {
    pub(crate) async fn recover(&self, opened: &OpenedJournal) {
        if !opened.recovered.is_empty() {
            self.logger.info(&format!(
                "{} workflow attempts were claimed before restart and are now unknown",
                opened.recovered.len()
            ));
        }
        match self.outstanding_unknown().await {
            Ok(unknown) => {
                for (run_id, attempts) in unknown {
                    self.watch_unknown(&run_id, attempts).await;
                }
            }
            Err(error) => self.logger.warn(&format!(
                "Workflow recovery could not list unknown attempts: {}",
                error.message
            )),
        }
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
                if run.status == RunStatus::Active {
                    self.wake(&run.id);
                }
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return,
            }
        }
    }

    async fn outstanding_unknown(&self) -> WorkflowResult<BTreeMap<String, Vec<AttemptRef>>> {
        let mut by_run: BTreeMap<String, Vec<AttemptRef>> = BTreeMap::new();
        let mut watched = 0;
        let mut cursor = None;
        loop {
            let page = self
                .deps
                .journal
                .outstanding_unknown_attempts(cursor)
                .await?;
            for attempt in page.items {
                if watched == MAX_RECOVERED_WATCHES {
                    self.logger.warn(
                        "Workflow recovery reached its watch limit; further unknown attempts remain for explicit resolution",
                    );
                    return Ok(by_run);
                }
                watched += 1;
                by_run
                    .entry(attempt.run_id.clone())
                    .or_default()
                    .push(attempt);
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(by_run),
            }
        }
    }

    async fn watch_unknown(&self, run_id: &str, attempts: Vec<AttemptRef>) {
        let kinds = match self.operation_kinds(run_id).await {
            Ok(kinds) => kinds,
            Err(error) => {
                self.logger.warn(&format!(
                    "Workflow run {run_id} operations could not be read for recovery: {}",
                    error.message
                ));
                return;
            }
        };
        for attempt in attempts {
            let (Some(turn), Some(kind)) = (
                reserved_turn(&attempt.reservation),
                kinds.get(&attempt.operation_id).copied(),
            ) else {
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
                return;
            };
            let target = Watched {
                run_id: attempt.run_id,
                operation_id: attempt.operation_id,
                number: attempt.number,
                executor_id: attempt.reservation.executor_id,
                kind,
                turn,
                intake: None,
                live: None,
            };
            self.tasks.spawn_local(async move {
                driver.observe(&target, events, Recorded::Unknown).await;
            });
        }
    }

    async fn operation_kinds(
        &self,
        run_id: &str,
    ) -> WorkflowResult<HashMap<String, WorkflowOperationKind>> {
        let mut kinds = HashMap::new();
        let mut cursor = None;
        loop {
            let page = self
                .deps
                .journal
                .operations(run_id.to_owned(), cursor)
                .await?;
            kinds.extend(
                page.items
                    .into_iter()
                    .map(|operation| (operation.id, operation.kind)),
            );
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(kinds),
            }
        }
    }
}
