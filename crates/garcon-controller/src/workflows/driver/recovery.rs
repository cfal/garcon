use garcon_base::log::Logger;
use garcon_stores::workflows::records::{OpenedJournal, RunFilter, RunStatus};

use super::WorkflowDriver;

impl WorkflowDriver {
    pub(crate) async fn recover(&self, opened: &OpenedJournal) {
        self.start_timers();
        if !opened.recovered.is_empty() {
            self.logger.info(&format!(
                "{} workflow attempts were claimed before restart and are now unknown",
                opened.recovered.len()
            ));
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
}
