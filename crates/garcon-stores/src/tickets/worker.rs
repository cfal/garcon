use std::{cell::OnceCell, path::Path, rc::Rc, sync::Arc};

use garcon_base::{
    errors::abort_error,
    log::{Logger, create_logger},
};
use tokio_util::sync::CancellationToken;

use crate::private_sqlite::worker::{Class, Permit, Refused, Worker};

use super::{
    errors::{Result, TicketFault, ticket_storage_unavailable},
    service::TicketInvalidation,
    store::{TicketStore, TicketStoreOptions},
};

const CAPACITY: usize = 32;

/// Thread-safe handle to the workspace's ticket database.
#[derive(Clone)]
pub struct TicketDb {
    db: Arc<Worker<TicketStore, u64>>,
    store_id: String,
}

pub(super) struct TicketPermit<'a>(Permit<'a, TicketStore, u64>);

impl TicketDb {
    pub(super) async fn open(
        path: &Path,
        options: TicketStoreOptions,
        listener: Rc<OnceCell<TicketInvalidation>>,
    ) -> Result<Self> {
        let path = path.to_owned();
        let (db, store_id) = Worker::open(
            "garcon-tickets-db",
            (CAPACITY, 0),
            move || {
                let store = TicketStore::open(&path, options).ok()?;
                let store_id = store.store_id().to_owned();
                Some((store, store_id))
            },
            TicketStore::available,
            move |revision| {
                if let Some(listener) = listener.get()
                    && listener(revision).is_err()
                {
                    create_logger("tickets")
                        .warn("Ticket invalidation listener failed after commit.");
                }
            },
        )
        .await?;
        match store_id {
            Some(store_id) => Ok(Self {
                db: Arc::new(db),
                store_id,
            }),
            None => {
                db.close().await;
                Err(ticket_storage_unavailable())
            }
        }
    }

    pub(super) async fn close(&self) {
        self.db.close().await;
    }

    pub(super) fn close_blocking(&self) {
        self.db.close_blocking();
    }

    #[cfg(feature = "test-support")]
    pub(super) fn seal_observer_for_test(&self) -> impl Future<Output = ()> + Send + 'static {
        let quota = self.db.normal_quota_for_test();
        // A held command makes acquiring the entire quota impossible before seal.
        async move { assert!(quota.acquire_many_owned(CAPACITY as u32).await.is_err()) }
    }

    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub(super) async fn reserve<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> Result<TicketPermit<'a>> {
        self.db
            .reserve(Class::Normal, cancel)
            .await
            .map(TicketPermit)
            .map_err(refusal)
    }
}

impl TicketPermit<'_> {
    pub(super) async fn read<T: Send + 'static>(
        self,
        read: impl FnOnce(&TicketStore) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.run((), move |store| (read(store), None)).await
    }

    pub(super) async fn run<T: Send + 'static, Guard: Send + 'static>(
        self,
        guard: Guard,
        work: impl FnOnce(&TicketStore) -> (Result<T>, Option<u64>) + Send + 'static,
    ) -> Result<T> {
        // A dropped request cannot release a tracked write before its publication.
        let (result, _guard) = self
            .0
            .call(move |store| {
                let (result, revision) = work(store);
                let result = result.map_err(TicketFault::capture);
                ((result, guard), revision)
            })
            .await
            .map_err(refusal)?;
        result.map_err(TicketFault::into_error)
    }
}

fn refusal(error: Refused) -> Box<dyn std::error::Error> {
    match error {
        Refused::Cancelled => abort_error(),
        Refused::Closed => ticket_storage_unavailable(),
    }
}
