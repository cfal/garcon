use std::{
    cell::{OnceCell, RefCell},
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

struct Publication {
    references: RefCell<ProviderReferences>,
    invalidated: OnceCell<Invalidate>,
}

impl Publication {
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
            }
        }
        fence.disarm();
    }

    fn publish(&self, commit: ReviewCommit) {
        if let Some(delta) = commit.references {
            self.install(delta);
        }
        if let Some(invalidate) = self.invalidated.get()
            && let Err(error) = invalidate(commit.revision)
        {
            create_logger("pull-request-reviews")
                .warn(&format!("Review publication failed: {error}"));
        }
    }

    fn is_ready(&self) -> bool {
        matches!(*self.references.borrow(), ProviderReferences::Ready(_))
    }
}

pub struct ReviewStorage {
    db: Rc<ReviewDb>,
    publication: Rc<Publication>,
    settlements: TaskTracker,
    uncertain_references: RefCell<Vec<ReferenceLease>>,
}

impl ReviewStorage {
    pub async fn open(workspace: &Path, now: i64) -> ExecutorResult<Rc<Self>> {
        let publication = Rc::new(Publication {
            references: RefCell::new(ProviderReferences::Unavailable),
            invalidated: OnceCell::new(),
        });
        let (db, opened) = ReviewDb::open(workspace, now, {
            let publication = publication.clone();
            move |commit| publication.publish(commit)
        })
        .await?;
        let Some(OpenedReviews { references, .. }) = opened else {
            db.close().await;
            return Err(review_storage_unavailable().into());
        };
        publication
            .references
            .replace(ProviderReferences::Ready(references));
        Ok(Rc::new(Self {
            db: Rc::new(db),
            publication,
            settlements: TaskTracker::new(),
            uncertain_references: RefCell::default(),
        }))
    }

    pub fn bind_invalidation(&self, callback: Invalidate) {
        assert!(
            self.publication.invalidated.set(callback).is_ok(),
            "review invalidation callback installed twice"
        );
    }

    pub fn db(&self) -> &Rc<ReviewDb> {
        &self.db
    }

    pub fn settlements(&self) -> &TaskTracker {
        &self.settlements
    }

    pub fn references_provider(&self, id: &str) -> bool {
        self.db.is_sealed()
            || match &*self.publication.references.borrow() {
                ProviderReferences::Ready(repos) => {
                    repos.values().flatten().any(|provider| provider == id)
                }
                ProviderReferences::Unavailable => true,
            }
    }

    pub fn retain_through_settlement<T: 'static>(
        self: &Rc<Self>,
        reply: impl Future<Output = ExecutorResult<T>> + 'static,
        leases: Vec<ReferenceLease>,
        after: impl FnOnce(&ExecutorResult<T>) + 'static,
    ) -> JoinHandle<ExecutorResult<T>> {
        let storage = self.clone();
        self.settlements.spawn_local(async move {
            let result = reply.await;
            if storage.db.is_sealed() || !storage.publication.is_ready() {
                storage.uncertain_references.borrow_mut().extend(leases);
            }
            after(&result);
            result
        })
    }

    pub async fn close(&self) {
        self.db.stop_public();
        self.settlements.close();
        self.settlements.wait().await;
        self.db.close().await;
        self.uncertain_references.borrow_mut().clear();
    }

    pub fn close_blocking(&self) {
        self.db.stop_public();
        self.db.close_blocking();
    }
}

#[cfg(test)]
mod tests;
