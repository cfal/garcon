use std::{collections::HashMap, error::Error, path::Path, sync::Arc};

use garcon_base::{
    domain_error::{DomainError, DomainErrorKind, as_domain_error},
    errors::abort_error,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::clock::to_iso_string;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::private_sqlite::worker::{Class, Permit, Refused, Worker};

use super::{errors::review_storage_unavailable, store::PullRequestReviewStore};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const LARGE_KIB: u32 = 32 * 1024;
const KIB: usize = 1024;

pub struct ReviewCommit {
    pub revision: u64,
    pub references: Option<ReferenceDelta>,
    pub defer_scan_invalidation: bool,
}

pub enum ReferenceDelta {
    Set {
        repository: String,
        provider: Option<String>,
    },
    Remove {
        repository: String,
    },
}

pub struct OpenedReviews {
    pub revision: u64,
    pub references: HashMap<String, Option<String>>,
}

#[derive(Clone, Copy)]
pub enum NormalPayload {
    Small,
    Large(usize),
    Snapshot,
}

impl NormalPayload {
    fn kib(self) -> Option<u32> {
        match self {
            Self::Small => None,
            Self::Large(bytes) => Some(bytes.div_ceil(KIB).clamp(1, LARGE_KIB as usize) as u32),
            Self::Snapshot => Some(LARGE_KIB),
        }
    }
}

pub struct ReviewDb {
    worker: Worker<PullRequestReviewStore, ReviewCommit>,
    large: Arc<Semaphore>,
    run_lifecycle: Arc<Semaphore>,
    public_shutdown: CancellationToken,
}

pub struct ReviewPermit {
    slot: Permit<PullRequestReviewStore, ReviewCommit>,
    delivery_credit: Option<OwnedSemaphorePermit>,
    run_credit: Option<OwnedSemaphorePermit>,
    public_shutdown: Option<CancellationToken>,
}

impl ReviewDb {
    pub async fn open(
        workspace: &Path,
        now_ms: i64,
        publish: impl FnMut(ReviewCommit) + 'static,
    ) -> Result<(Self, Option<OpenedReviews>)> {
        Self::open_with_options(
            workspace,
            now_ms,
            publish,
            #[cfg(any(test, feature = "test-support"))]
            Default::default(),
        )
        .await
    }

    /// Opens through the production path with hooks around the database open and commits.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_with_test_options(
        workspace: &Path,
        now_ms: i64,
        publish: impl FnMut(ReviewCommit) + 'static,
        options: super::store::ReviewStoreTestOptions,
    ) -> Result<(Self, Option<OpenedReviews>)> {
        Self::open_with_options(workspace, now_ms, publish, options).await
    }

    async fn open_with_options(
        workspace: &Path,
        now_ms: i64,
        publish: impl FnMut(ReviewCommit) + 'static,
        #[cfg(any(test, feature = "test-support"))] options: super::store::ReviewStoreTestOptions,
    ) -> Result<(Self, Option<OpenedReviews>)> {
        let workspace = workspace.to_owned();
        let (worker, ready) = Worker::open(
            "garcon-reviews-db",
            (28, 4),
            move || {
                let store = PullRequestReviewStore::open_database(
                    &workspace,
                    #[cfg(any(test, feature = "test-support"))]
                    options,
                )
                .ok()?;
                store
                    .interrupt_active_runs(&to_iso_string(now_ms).ok()?)
                    .ok()?;
                let revision = store.revision().ok()?;
                let references = store
                    .list_repositories()
                    .ok()?
                    .into_iter()
                    .map(super::store::StoredRepository::from_repository)
                    .map(|repo| {
                        let provider = repo.target().api_provider_id.clone();
                        (repo.id, provider)
                    })
                    .collect();
                Some((
                    store,
                    OpenedReviews {
                        revision,
                        references,
                    },
                ))
            },
            PullRequestReviewStore::available,
            publish,
        )
        .await?;
        Ok((
            Self {
                worker,
                large: Arc::new(Semaphore::new(LARGE_KIB as usize)),
                run_lifecycle: Arc::new(Semaphore::new(2)),
                public_shutdown: CancellationToken::new(),
            },
            ready,
        ))
    }

    pub fn is_sealed(&self) -> bool {
        self.worker.is_sealed()
    }

    #[cfg(feature = "test-support")]
    pub fn seal_observer_for_test(&self) -> CancellationToken {
        self.worker.sealed().clone()
    }

    pub fn stop_public(&self) {
        self.public_shutdown.cancel();
    }

    pub fn public_shutdown(&self) -> &CancellationToken {
        &self.public_shutdown
    }

    pub async fn close(&self) {
        self.worker.close().await;
    }

    pub fn close_blocking(&self) {
        self.worker.close_blocking();
    }

    pub async fn reserve_public(
        &self,
        payload: NormalPayload,
        cancel: &CancellationToken,
    ) -> Result<ReviewPermit> {
        tokio::select! {
            biased;
            () = self.public_shutdown.cancelled() => Err(review_storage_unavailable().into()),
            permit = self.reserve_normal(payload, cancel) => permit.map(|mut permit| {
                permit.public_shutdown = Some(self.public_shutdown.clone());
                permit
            }),
        }
    }

    pub async fn reserve_settlement(&self, payload: NormalPayload) -> Result<ReviewPermit> {
        self.reserve_normal(payload, &CancellationToken::new())
            .await
    }

    async fn reserve_normal(
        &self,
        payload: NormalPayload,
        cancel: &CancellationToken,
    ) -> Result<ReviewPermit> {
        let guard = match payload.kib() {
            Some(units) => Some(tokio::select! {
                biased;
                () = self.worker.sealed().cancelled() => return Err(review_storage_unavailable().into()),
                () = cancel.cancelled() => return Err(abort_error()),
                result = self.large.clone().acquire_many_owned(units) => result.map_err(|_| review_storage_unavailable())?,
            }),
            None => None,
        };
        let mut permit = self.reserve(Class::Normal, cancel).await?;
        permit.delivery_credit = guard;
        Ok(permit)
    }

    pub async fn reserve_run_lifecycle(&self) -> Result<ReviewPermit> {
        let guard = tokio::select! {
            biased;
            () = self.worker.sealed().cancelled() => return Err(review_storage_unavailable().into()),
            result = self.run_lifecycle.clone().acquire_owned() => result.map_err(|_| review_storage_unavailable())?,
        };
        let mut permit = self
            .reserve(Class::Lifecycle, &CancellationToken::new())
            .await?;
        permit.run_credit = Some(guard);
        Ok(permit)
    }

    pub async fn reserve_removal(&self) -> Result<Option<ReviewPermit>> {
        let cancel = CancellationToken::new();
        tokio::select! {
            biased;
            () = self.public_shutdown.cancelled() => Ok(None),
            result = self.reserve(Class::Lifecycle, &cancel) => result.map(Some),
        }
    }

    async fn reserve(&self, class: Class, cancel: &CancellationToken) -> Result<ReviewPermit> {
        let slot = self.worker.reserve(class, cancel).await.map_err(refusal)?;
        Ok(ReviewPermit {
            slot,
            delivery_credit: None,
            run_credit: None,
            public_shutdown: None,
        })
    }
}

impl ReviewPermit {
    pub fn read<T: Send + 'static>(
        self,
        read: impl FnOnce(&PullRequestReviewStore) -> Result<T> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        self.submit(move |store| (read(store), None))
    }

    pub fn write<T: Send + 'static>(
        self,
        write: impl FnOnce(&PullRequestReviewStore) -> Result<T> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        self.write_references(move |store, _| write(store))
    }

    pub fn write_references<T: Send + 'static>(
        self,
        write: impl FnOnce(&PullRequestReviewStore, &mut Option<ReferenceDelta>) -> Result<T>
        + Send
        + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        self.write_with_publication(false, write)
    }

    pub fn write_scan<T: Send + 'static>(
        self,
        write: impl FnOnce(&PullRequestReviewStore) -> Result<T> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        self.write_with_publication(true, move |store, _| write(store))
    }

    fn write_with_publication<T: Send + 'static>(
        self,
        defer_scan_invalidation: bool,
        write: impl FnOnce(&PullRequestReviewStore, &mut Option<ReferenceDelta>) -> Result<T>
        + Send
        + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        self.submit(move |store| {
            let before = match store.revision() {
                Ok(revision) => revision,
                Err(error) => return (Err(error), None),
            };
            let mut references = None;
            let result = write(store, &mut references);
            // Some commands preserve multiple commits. An error in a later
            // logical step does not undo an earlier revision.
            let committed = store
                .revision()
                .ok()
                .filter(|&revision| revision != before)
                .map(|revision| ReviewCommit {
                    revision,
                    references,
                    defer_scan_invalidation,
                });
            (result, committed)
        })
    }

    fn submit<T: Send + 'static>(
        self,
        command: impl FnOnce(&PullRequestReviewStore) -> (Result<T>, Option<ReviewCommit>)
        + Send
        + 'static,
    ) -> Result<impl Future<Output = Result<T>>> {
        if self.public_shutdown.is_some_and(|stop| stop.is_cancelled()) {
            return Err(review_storage_unavailable().into());
        }
        let result = self
            .slot
            .submit(
                move |store| {
                    let (result, committed) = command(store);
                    // Run credit covers the lifecycle slot even after local publication.
                    (
                        (result.map_err(ReplyError::capture), self.run_credit),
                        committed,
                    )
                },
                self.delivery_credit,
            )
            .map_err(refusal)?;
        Ok(async move {
            let (result, _run_credit) = result.await.map_err(refusal)?;
            result.map_err(ReplyError::into_error)
        })
    }
}

fn refusal(error: Refused) -> Box<dyn Error> {
    match error {
        Refused::Cancelled => abort_error(),
        Refused::Closed => review_storage_unavailable().into(),
    }
}

enum ReplyError {
    Domain(ErrorCode, String, u16, bool, DomainErrorKind),
    Other(String),
}

impl ReplyError {
    fn capture(error: Box<dyn Error>) -> Self {
        match as_domain_error(error.as_ref()) {
            Some(error) => Self::Domain(
                error.code,
                error.message.clone(),
                error.status,
                error.retryable,
                error.kind.clone(),
            ),
            None => Self::Other(error.to_string()),
        }
    }

    fn into_error(self) -> Box<dyn Error> {
        match self {
            Self::Domain(code, message, status, retryable, kind) => Box::new(DomainError {
                code,
                message,
                status,
                retryable,
                kind,
                cause: None,
            }),
            Self::Other(message) => message.into(),
        }
    }
}

#[cfg(test)]
mod tests;
