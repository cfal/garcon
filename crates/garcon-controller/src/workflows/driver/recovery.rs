use garcon_base::{event_loop::EventLoopSteps, log::Logger};
use garcon_stores::workflows::records::OpenedJournal;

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
        let mut steps = EventLoopSteps::new("workflow recovery wakes");
        for run_id in &opened.active_run_ids {
            if self.sealed.get() {
                return;
            }
            self.wake(run_id);
            if steps.due() {
                steps.next().await;
            }
        }
    }
}
