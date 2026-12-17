use super::*;

impl ReviewStorage {
    pub(crate) async fn open_with_test_options(
        workspace: &Path,
        now: i64,
        options: garcon_stores::pull_request_reviews::store::ReviewStoreTestOptions,
    ) -> ExecutorResult<Rc<Self>> {
        let publication = Publication::new();
        let opened = ReviewDb::open_with_test_options(
            workspace,
            now,
            Publication::publisher(&publication),
            options,
        )
        .await;
        Self::from_opened(publication, opened).await
    }
}
