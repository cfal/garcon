use std::path::PathBuf;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
};

use crate::persistence::{DetachedWrites, Persistence, WriteGuard};
use garcon_base::{
    json_file_store::{AtomicBytesWriter, AtomicWriteFailure, WriteFileError},
    reference_retention::ReferenceLease,
};
use serde::Serialize;
use tokio::sync::Mutex;

use crate::error::{StoreError, StoreResult};

pub(crate) const MAX_REVISION: u64 = (1 << 53) - 1;

type Result<T> = StoreResult<T>;
type CatalogByteLimit = (usize, fn() -> StoreError);

pub(crate) fn serialize_pretty_json_bytes(
    value: &(impl Serialize + ?Sized),
) -> std::result::Result<Vec<u8>, serde_json::Error> {
    let mut payload = serde_json::to_vec_pretty(value)?;
    payload.push(b'\n');
    Ok(payload)
}

pub(crate) fn map_catalog_write_error<P: CatalogPolicy>(failure: AtomicWriteFailure) -> StoreError {
    if failure.renamed {
        P::committed_unknown_error(match failure.cause.downcast::<WriteFileError>() {
            Ok(error) => match *error {
                WriteFileError::Atomic(error) => error.into(),
                error => error.into(),
            },
            Err(cause) => cause,
        })
    } else {
        failure.cause.into()
    }
}

pub(crate) fn reordered_by_id<T: Clone, Id: Eq + std::hash::Hash + ?Sized>(
    items: &[T],
    ordered_ids: &[impl std::borrow::Borrow<Id> + Eq + std::hash::Hash],
    id_of: impl Fn(&T) -> &Id,
) -> Option<Vec<T>> {
    if ordered_ids.len() != items.len()
        || ordered_ids.iter().collect::<HashSet<_>>().len() != ordered_ids.len()
    {
        return None;
    }
    let by_id: HashMap<&Id, &T> = items.iter().map(|item| (id_of(item), item)).collect();
    if by_id.len() != items.len() {
        return None;
    }
    ordered_ids
        .iter()
        .map(|id| by_id.get(id.borrow()).copied().cloned())
        .collect()
}

pub(crate) trait CatalogPolicy: 'static {
    type State: Clone + 'static;

    fn revision(state: &Self::State) -> u64;
    fn set_revision(state: &mut Self::State, revision: u64);
    fn serialize(state: &Self::State) -> Result<Vec<u8>>;
    async fn write(
        writer: &dyn AtomicBytesWriter,
        path: &std::path::Path,
        payload: &[u8],
        _before: &Self::State,
        _after: &Self::State,
    ) -> std::result::Result<(), AtomicWriteFailure> {
        writer.write_bytes(path, payload).await
    }
    fn byte_limit() -> Option<CatalogByteLimit> {
        None
    }
    fn unknown_durability_error() -> StoreError;
    fn revision_conflict_error(current: &Self::State) -> StoreError;
    fn revision_exhausted_error() -> StoreError;
    fn committed_unknown_error(cause: Box<dyn Error>) -> StoreError;
}

pub(crate) struct CatalogCommit<S, T> {
    pub(crate) output: T,
    pub(crate) state: Rc<S>,
}

pub(crate) struct RevisionedCatalog<P: CatalogPolicy>(Rc<Inner<P>>);

struct Inner<P: CatalogPolicy> {
    path: PathBuf,
    lock: Mutex<()>,
    persistence: Persistence,
    state: RefCell<Rc<P::State>>,
    unknown_durability: Cell<bool>,
    tasks: DetachedWrites,
    writer: Rc<dyn AtomicBytesWriter>,
}

impl<P: CatalogPolicy> Clone for RevisionedCatalog<P> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<P: CatalogPolicy> RevisionedCatalog<P> {
    pub(crate) fn new(path: PathBuf, initial: P::State, writer: Rc<dyn AtomicBytesWriter>) -> Self {
        Self(Rc::new(Inner {
            path,
            lock: Mutex::new(()),
            persistence: Persistence::default(),
            state: RefCell::new(Rc::new(initial)),
            unknown_durability: Cell::new(false),
            tasks: DetachedWrites::new(),
            writer,
        }))
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0.path
    }

    pub(crate) fn persistence(&self) -> Persistence {
        self.0.persistence.clone()
    }

    pub(crate) async fn drain(&self) {
        self.0.tasks.drain().await;
    }

    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&P::State) -> R) -> R {
        f(&self.0.state.borrow())
    }

    pub(crate) fn draft(&self) -> Result<P::State> {
        self.0.persistence.check()?;
        Ok((*self.0.readable()?).clone())
    }

    pub(crate) async fn acquire_revision(
        &self,
        expected_revision: u64,
    ) -> Result<(WriteGuard<'_, ()>, P::State)> {
        let guard = self.0.persistence.lock(&self.0.lock).await?;
        let state = self.0.check_readable(expected_revision)?;
        Ok((guard, (*state).clone()))
    }

    pub(crate) async fn mutate<T: 'static>(
        &self,
        expected_revision: u64,
        change: impl FnOnce(&mut P::State) -> Result<T> + 'static,
    ) -> Result<CatalogCommit<P::State, T>> {
        self.mutate_with_retention(expected_revision, change, |_, _| Ok(None), |_| {})
            .await
    }

    pub(crate) async fn mutate_with_retention<T: 'static>(
        &self,
        expected_revision: u64,
        change: impl FnOnce(&mut P::State) -> Result<T> + 'static,
        retain: impl FnOnce(&P::State, &P::State) -> Result<Option<ReferenceLease>> + 'static,
        published: impl FnOnce(u64) + 'static,
    ) -> Result<CatalogCommit<P::State, T>> {
        let inner = Rc::clone(&self.0);
        self.0
            .tasks
            .run(async move {
                let _guard = inner.persistence.lock(&inner.lock).await?;
                let revision = expected_revision;
                let before = inner.check_readable(expected_revision)?;
                if revision == MAX_REVISION {
                    return Err(P::revision_exhausted_error());
                }
                let mut draft = (*before).clone();
                let output = change(&mut draft)?;
                P::set_revision(&mut draft, revision + 1);
                let payload = P::serialize(&draft)?;
                if let Some((limit, over_limit)) = P::byte_limit()
                    && payload.len() > limit
                {
                    return Err(over_limit());
                }
                let lease = retain(&draft, &before)?;
                let write = P::write(
                    inner.writer.as_ref(),
                    &inner.path,
                    &payload,
                    &before,
                    &draft,
                )
                .await;
                let durability = match write {
                    Ok(()) => Ok(()),
                    Err(failure) if failure.renamed => {
                        inner.unknown_durability.set(true);
                        Err(map_catalog_write_error::<P>(failure))
                    }
                    Err(failure) => return Err(map_catalog_write_error::<P>(failure)),
                };
                let draft = Rc::new(draft);
                *inner.state.borrow_mut() = Rc::clone(&draft);
                published(P::revision(&draft));
                drop(lease);
                durability.map(|()| CatalogCommit {
                    output,
                    state: draft,
                })
            })
            .await
    }
}

impl<P: CatalogPolicy> Inner<P> {
    fn readable(&self) -> Result<Rc<P::State>> {
        if self.unknown_durability.get() {
            return Err(P::unknown_durability_error());
        }
        Ok(self.state.borrow().clone())
    }

    fn check_readable(&self, expected_revision: u64) -> Result<Rc<P::State>> {
        let current = self.readable()?;
        if P::revision(&current) != expected_revision {
            return Err(P::revision_conflict_error(&current));
        }
        Ok(current)
    }
}
