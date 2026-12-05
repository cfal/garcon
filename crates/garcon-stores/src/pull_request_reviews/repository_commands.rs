use std::error::Error;

use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        PullRequestReviewRepository, PullRequestReviewRepositoryInput, PullRequestReviewScan,
    },
};
use garcon_js::{clock::to_iso_string, date_parse::date_parse};

use super::{
    database::ReferenceDelta,
    errors::{review_conflict, review_not_found},
    readback::SnapshotRows,
    store::{PullRequestReviewStore, StoredRepository},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type RepositoryReadback = (PullRequestReviewRepository, SnapshotRows);

pub struct RepositoryUpdate {
    pub id: String,
    pub expected_updated_at: String,
    pub input: PullRequestReviewRepositoryInput,
    pub viewer_login: Option<String>,
    pub posting: bool,
    pub now: i64,
}

impl PullRequestReviewStore {
    pub fn connect_repository(
        &self,
        repository: StoredRepository,
        scan: PullRequestReviewScan,
        pulls: Vec<PullRequestSummary>,
        delta: &mut Option<ReferenceDelta>,
    ) -> Result<RepositoryReadback> {
        self.insert_repository(&repository, &scan, &pulls)?;
        *delta = Some(provider_delta(&repository));
        Ok((
            self.require_repository(&repository.id)?,
            self.snapshot_rows()?,
        ))
    }

    pub fn save_repository(
        &self,
        update: RepositoryUpdate,
        delta: &mut Option<ReferenceDelta>,
    ) -> Result<RepositoryReadback> {
        let current = StoredRepository::from_repository(self.require_repository(&update.id)?);
        if current.updated_at != update.expected_updated_at {
            return Err(review_conflict(
                "The repository changed while it was being saved. Try again.",
            )
            .into());
        }
        let target = match &update.input.target {
            garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget::NewChat(
                target,
            ) => target,
        };
        if current.executor_id()
            != garcon_contract::executors::effective_executor_id(target.executor_id.as_deref())
            || current.target().project_path != target.project_path
        {
            self.require_no_unsettled_post(&update.id, update.posting)?;
        }
        let newer_than = date_parse(&current.updated_at)
            .ok_or("Invalid time value")?
            .saturating_add(1);
        let next = StoredRepository {
            input: update.input,
            viewer_login: update.viewer_login,
            updated_at: to_iso_string(update.now.max(newer_than))?,
            ..current
        };
        if !self.update_repository(&next)? {
            return Err(review_not_found("Repository").into());
        }
        *delta = Some(provider_delta(&next));
        self.interrupt_queued_automatic_runs(&next.id, &to_iso_string(update.now)?)?;
        Ok((self.require_repository(&next.id)?, self.snapshot_rows()?))
    }

    pub fn disconnect_repository(
        &self,
        id: &str,
        expected_updated_at: &str,
        posting: bool,
        delta: &mut Option<ReferenceDelta>,
    ) -> Result<SnapshotRows> {
        let current = self.require_repository(id)?;
        if current.updated_at != expected_updated_at {
            return Err(review_conflict(
                "The repository changed while it was being disconnected. Try again.",
            )
            .into());
        }
        self.require_no_unsettled_post(id, posting)?;
        if self.has_running_review(id)? {
            return Err(review_conflict(
                "Stop the running review before disconnecting this repository.",
            )
            .into());
        }
        self.delete_repository(id)?;
        *delta = Some(ReferenceDelta::Remove {
            repository: id.to_owned(),
        });
        self.snapshot_rows()
    }

    pub fn require_no_unsettled_post(&self, id: &str, posting: bool) -> Result<()> {
        if posting || self.has_unknown_post(id)? {
            return Err(review_conflict("A review is being posted or has an unconfirmed post. Reconcile it before changing the repository target or disconnecting it.").into());
        }
        Ok(())
    }
}

fn provider_delta(repository: &StoredRepository) -> ReferenceDelta {
    ReferenceDelta::Set {
        repository: repository.id.clone(),
        provider: repository.target().api_provider_id.clone(),
    }
}
