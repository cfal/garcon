use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    path::Path,
    rc::Rc,
};

use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::defer,
    reference_retention::ReferenceLease,
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::error::StoreResult;
use garcon_stores::pull_request_reviews::{
    database::{OpenedReviews, ReferenceDelta, ReviewCommit, ReviewDb},
    errors::review_storage_unavailable,
};
use tokio::task::JoinHandle;
use tokio_util::task::TaskTracker;

enum ProviderReferences {
    Ready(HashMap<String, Option<String>>),
    Unavailable,
}

type Invalidate = Rc<dyn Fn(u64) -> ExecutorResult<()>>;
type RepositoryChanged = Rc<dyn Fn(&str, bool)>;

struct Publication {
    references: RefCell<ProviderReferences>,
    browser_executors: RefCell<HashMap<String, String>>,
    invalidated: OnceCell<Invalidate>,
    repository_changed: OnceCell<RepositoryChanged>,
    committed_revision: Cell<u64>,
    projection_epoch: Cell<u64>,
    last_served: Cell<u64>,
}

impl Publication {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            references: RefCell::new(ProviderReferences::Unavailable),
            browser_executors: RefCell::default(),
            invalidated: OnceCell::new(),
            repository_changed: OnceCell::new(),
            committed_revision: Cell::new(0),
            projection_epoch: Cell::new(0),
            last_served: Cell::new(0),
        })
    }

    fn publisher(publication: &Rc<Self>) -> impl FnMut(ReviewCommit) + 'static {
        let publication = publication.clone();
        move |commit| publication.publish(commit)
    }

    fn install(&self, delta: ReferenceDelta) {
        let fence = defer(|| {
            self.references.replace(ProviderReferences::Unavailable);
        });
        if let ProviderReferences::Ready(repositories) = &mut *self.references.borrow_mut() {
            #[cfg(test)]
            garcon_base::panic_containment::test_fault::maybe_panic("review_references.install");
            match delta {
                ReferenceDelta::Set {
                    repository,
                    provider,
                } => {
                    repositories.insert(repository, provider);
                }
                ReferenceDelta::Remove { repository } => {
                    repositories.remove(&repository);
                }
                ReferenceDelta::BrowserConnection {
                    repository,
                    executor,
                } => {
                    self.browser_executors
                        .borrow_mut()
                        .insert(repository, executor);
                }
            }
        }
        fence.disarm();
    }

    fn publish(&self, commit: ReviewCommit) {
        self.committed_revision.set(commit.revision);
        if let Some(delta) = commit.references {
            let changed_repository = match &delta {
                ReferenceDelta::Set { repository, .. } => Some((repository.clone(), false)),
                ReferenceDelta::BrowserConnection { .. } => None,
                ReferenceDelta::Remove { repository } => Some((repository.clone(), true)),
            };
            self.install(delta);
            if let Some(((repository, removed), changed)) =
                changed_repository.zip(self.repository_changed.get())
            {
                changed(&repository, removed);
            }
        }
        if !commit.defer_scan_invalidation {
            self.invalidate();
        }
    }

    fn invalidate(&self) {
        if let Some(invalidate) = self.invalidated.get() {
            let revision = self.serve_revision(self.committed_revision.get());
            if let Err(error) = invalidate(revision) {
                create_logger("pull-request-reviews")
                    .warn(&format!("Review publication failed: {error}"));
            }
        }
    }

    fn serve_revision(&self, db_revision: u64) -> u64 {
        let revision = db_revision + self.projection_epoch.get();
        self.last_served.set(self.last_served.get().max(revision));
        revision
    }

    fn scan_projection_installed(&self) {
        let epoch = self.projection_epoch.get();
        let committed = self.committed_revision.get();
        if committed + epoch <= self.last_served.get() {
            self.projection_epoch
                .set(self.last_served.get() - committed + 1);
        }
        self.invalidate();
    }

    fn is_ready(&self) -> bool {
        matches!(*self.references.borrow(), ProviderReferences::Ready(_))
    }
}

pub(crate) struct ReviewStorage {
    db: Rc<ReviewDb>,
    publication: Rc<Publication>,
    settlements: TaskTracker,
    uncertain_references: RefCell<Vec<ReferenceLease>>,
}

impl ReviewStorage {
    pub(crate) async fn open(workspace: &Path, now: i64) -> ExecutorResult<Rc<Self>> {
        let publication = Publication::new();
        let opened = ReviewDb::open(workspace, now, Publication::publisher(&publication)).await;
        Self::from_opened(publication, opened).await
    }

    #[cfg(any(test, feature = "test-support"))]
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

    async fn from_opened(
        publication: Rc<Publication>,
        opened: StoreResult<(ReviewDb, Option<OpenedReviews>)>,
    ) -> ExecutorResult<Rc<Self>> {
        let (db, opened) = opened?;
        let Some(OpenedReviews {
            references,
            revision,
            browser_executors,
        }) = opened
        else {
            db.close().await;
            return Err(review_storage_unavailable().into());
        };
        publication
            .references
            .replace(ProviderReferences::Ready(references));
        publication.committed_revision.set(revision);
        publication.browser_executors.replace(browser_executors);
        Ok(Rc::new(Self {
            db: Rc::new(db),
            publication,
            settlements: TaskTracker::new(),
            uncertain_references: RefCell::default(),
        }))
    }

    pub(crate) fn bind_invalidation(&self, callback: Invalidate) {
        assert!(
            self.publication.invalidated.set(callback).is_ok(),
            "review invalidation callback installed twice"
        );
    }

    pub(crate) fn bind_repository_changes(&self, callback: RepositoryChanged) {
        assert!(self.publication.repository_changed.set(callback).is_ok());
    }

    pub(crate) fn db(&self) -> &Rc<ReviewDb> {
        &self.db
    }

    pub(crate) fn scan_projection_installed(&self) {
        self.publication.scan_projection_installed();
    }

    pub(crate) fn scan_validation_is_current(&self, revision: u64) -> bool {
        self.publication.committed_revision.get() == revision
    }

    pub(crate) fn serve_snapshot_revision(&self, db_revision: u64) -> u64 {
        self.publication.serve_revision(db_revision)
    }

    pub(crate) fn settlements(&self) -> &TaskTracker {
        &self.settlements
    }

    pub(crate) fn references_provider(&self, id: &str) -> bool {
        self.db.is_sealed()
            || match &*self.publication.references.borrow() {
                ProviderReferences::Ready(repos) => {
                    repos.values().flatten().any(|provider| provider == id)
                }
                ProviderReferences::Unavailable => true,
            }
    }

    pub(crate) fn references_browser_executor(&self, id: &str) -> bool {
        self.db.is_sealed()
            || !self.publication.is_ready()
            || self
                .publication
                .browser_executors
                .borrow()
                .values()
                .any(|executor| executor == id)
    }

    pub(crate) fn retain_through_settlement<T: 'static>(
        self: &Rc<Self>,
        reply: impl Future<Output = StoreResult<T>> + 'static,
        leases: Vec<ReferenceLease>,
        after: impl FnOnce(&ExecutorResult<T>) + 'static,
    ) -> JoinHandle<ExecutorResult<T>> {
        let storage = self.clone();
        self.settlements.spawn_local(async move {
            let result = reply.await.map_err(Into::into);
            if storage.db.is_sealed() || !storage.publication.is_ready() {
                storage.uncertain_references.borrow_mut().extend(leases);
            }
            after(&result);
            result
        })
    }

    pub(crate) async fn close(&self) {
        self.db.stop_public();
        self.settlements.close();
        self.settlements.wait().await;
        self.db.close().await;
        self.uncertain_references.borrow_mut().clear();
    }

    pub(crate) fn close_blocking(&self) {
        self.db.stop_public();
        self.db.close_blocking();
    }
}

#[cfg(test)]
mod tests;
