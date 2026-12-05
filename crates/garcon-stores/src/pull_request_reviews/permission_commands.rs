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
                // A started run is never rebound. Removal can clear its link
                // before the already-admitted overflow reaches this row.
                let owns_attempt = match run.payload.chat_id.as_deref() {
                    Some(current) => current == chat,
                    None => run.payload.chat_archived && run.payload.started_at.is_some(),
                };
                if !matches!(run.state, State::Reviewing | State::NeedsInput) || !owns_attempt {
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

#[cfg(test)]
mod tests {
    use garcon_js::Number;

    use super::*;
    use crate::pull_request_reviews::test_fixtures::{NOW, pending_scan, pull, repository};

    #[test]
    fn overflow_cannot_settle_a_different_binding_or_a_queued_attempt() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        for id in ["original", "replacement"] {
            store
                .insert_repository(
                    &repository(id),
                    &pending_scan(),
                    &[pull(7, "head"), pull(8, "head")],
                )
                .unwrap();
        }
        let run = store.queue_review("original", Number(7.0), NOW).unwrap();
        let queued = store.queue_review("original", Number(8.0), NOW).unwrap();
        store.claim_review(&run.id, "chat", NOW).unwrap().unwrap();
        let baseline = store.revision().unwrap();
        store
            .overflow_permissions(&run.id, "other-chat", NOW)
            .unwrap();
        store.overflow_permissions(&queued.id, "chat", NOW).unwrap();
        assert_eq!(store.revision().unwrap(), baseline);

        assert!(store.mark_chat_removed("chat").unwrap());
        let replacement = store.queue_review("replacement", Number(7.0), NOW).unwrap();
        store
            .claim_review(&replacement.id, "chat", NOW)
            .unwrap()
            .unwrap();
        store.overflow_permissions(&run.id, "chat", NOW).unwrap();
        let settled = store.run(&run.id).unwrap().unwrap();
        assert_eq!(settled.state, State::Failed);
        assert!(settled.payload.chat_id.is_none());
        let replacement = store.run(&replacement.id).unwrap().unwrap();
        assert_eq!(replacement.state, State::Reviewing);
        assert_eq!(replacement.payload.chat_id.as_deref(), Some("chat"));
        assert_eq!(store.run(&queued.id).unwrap().unwrap().state, State::Queued);
    }
}
