use std::error::Error;

use garcon_contract::pull_request_reviews::{
    PullRequestReviewRunState as State, is_active_pull_request_review_run,
};
use garcon_js::clock::to_iso_string;

use super::{run_commands::unposted, store::PullRequestReviewStore};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const OVERFLOW_MESSAGE: &str = "Too many pending permission requests were active on this review, so review tracking stopped and this review cannot be published.";

impl PullRequestReviewStore {
    pub fn permission_state(&self, id: &str, chat: &str, desired: State) -> Result<()> {
        debug_assert!(matches!(desired, State::Reviewing | State::NeedsInput));
        self.update_run(
            id,
            |mut run| {
                if !matches!(run.state, State::Reviewing | State::NeedsInput)
                    || run.payload.chat_id.as_deref() != Some(chat)
                    || run.state == desired
                {
                    return None;
                }
                run.state = desired;
                Some(run)
            },
            None,
        )?;
        Ok(())
    }

    pub fn record_permission_stop_retry(&self, id: &str, chat: &str) -> Result<()> {
        self.update_run(id, |mut current| {
            if !is_active_pull_request_review_run(current.state)
                || current.payload.chat_id.as_deref() != Some(chat)
            {
                return None;
            }
            current.payload.message = Some("The review could not be stopped after a permission request timed out. Retrying.".to_owned());
            Some(current)
        }, None)?;
        Ok(())
    }

    pub fn overflow_permissions(&self, id: &str, chat: &str, now: i64) -> Result<()> {
        let at = to_iso_string(now)?;
        self.update_run(
            id,
            |mut run| {
                if !is_active_pull_request_review_run(run.state)
                    || run.payload.chat_id.as_deref() != Some(chat)
                {
                    return None;
                }
                run.state = State::Failed;
                run.payload.finished_at = Some(at);
                run.payload.message = Some(OVERFLOW_MESSAGE.to_owned());
                run.payload.reviewed_sha = None;
                run.payload.post = unposted();
                Some(run)
            },
            Some(None),
        )?;
        Ok(())
    }
}
