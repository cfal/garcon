use std::collections::HashMap;

use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{PULL_REQUEST_REVIEW_RECENT_RUN_LIMIT, PullRequestReviewRepository},
};
use garcon_js::Number;

use super::{
    errors::review_not_found,
    store::{PullRequestReviewStore, StoredRun},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct SnapshotRows {
    pub revision: u64,
    pub repositories: Vec<PullRequestReviewRepository>,
    pub inbox: Vec<InboxRow>,
    pub recent_runs: Vec<StoredRun>,
}

pub struct InboxRow {
    pub repository_id: String,
    pub pull: PullRequestSummary,
    pub history_revision: u64,
    pub latest_run: Option<StoredRun>,
    pub auto_review_enabled: bool,
}

impl PullRequestReviewStore {
    pub fn require_repository(&self, id: &str) -> Result<PullRequestReviewRepository> {
        self.get_repository(id)?
            .ok_or_else(|| review_not_found("Repository").into())
    }

    pub fn require_pull(&self, repository: &str, number: Number) -> Result<PullRequestSummary> {
        self.pull(repository, number)?
            .ok_or_else(|| review_not_found("Pull request").into())
    }

    pub fn snapshot_rows(&self) -> Result<SnapshotRows> {
        let repositories = self.list_repositories()?;
        let mut inbox = Vec::new();
        for repository in &repositories {
            let id = &repository.id;
            let mut latest: HashMap<_, _> = self
                .latest_runs_for_open_pulls(id)?
                .into_iter()
                .map(|run| (run.number.to_js_string(), run))
                .collect();
            for pull in self.pulls(id)? {
                inbox.push(InboxRow {
                    repository_id: id.clone(),
                    history_revision: self.pull_runs_revision(id, pull.number)?,
                    latest_run: latest.remove(&pull.number.to_js_string()),
                    auto_review_enabled: repository.input.settings.auto_review,
                    pull,
                });
            }
        }
        Ok(SnapshotRows {
            revision: self.revision()?,
            repositories,
            inbox,
            recent_runs: self.recent_runs(PULL_REQUEST_REVIEW_RECENT_RUN_LIMIT)?,
        })
    }
}
