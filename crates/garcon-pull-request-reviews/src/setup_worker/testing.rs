use super::*;

pub async fn prepare_reviews_with_test_options(
    workspace: &Path,
    now_ms: i64,
    options: garcon_stores::pull_request_reviews::store::ReviewStoreTestOptions,
) -> PreparedPullRequestReviews {
    prepared_reviews(ReviewStorage::open_with_test_options(workspace, now_ms, options).await)
}

impl PullRequestReviewsRuntime {
    pub fn check_database(&self) -> ExecutorResult<()> {
        if self.service()?.store.db().is_sealed() {
            return Err(review_storage_unavailable().into());
        }
        Ok(())
    }

    pub fn seal_observer_for_test(&self) -> tokio_util::sync::CancellationToken {
        self.service().unwrap().store.db().seal_observer_for_test()
    }

    pub fn stop_observer_for_test(&self) -> tokio_util::sync::CancellationToken {
        self.service().unwrap().store.db().public_shutdown().clone()
    }

    pub fn db_for_test(&self) -> &Rc<garcon_stores::pull_request_reviews::database::ReviewDb> {
        self.service().unwrap().store.db()
    }
}
