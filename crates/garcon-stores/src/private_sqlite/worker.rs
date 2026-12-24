use std::io;

use garcon_base::owned_worker::OwnedWorker;
pub(crate) use garcon_base::owned_worker::{Permit, Refused};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub(crate) enum Class {
    Normal,
    Lifecycle,
}

impl Class {
    const fn pool(self) -> usize {
        match self {
            Self::Normal => 0,
            Self::Lifecycle => 1,
        }
    }
}

pub(crate) struct Worker<D, C>(OwnedWorker<D, C>);

impl<D: 'static, C: Send + 'static> Worker<D, C> {
    pub(crate) async fn open<M: Send + 'static>(
        name: &'static str,
        capacity: (usize, usize),
        open: impl FnOnce() -> Option<(D, M)> + Send + 'static,
        available: impl Fn(&D) -> bool + Send + 'static,
        publish: impl FnMut(C) + 'static,
    ) -> io::Result<(Self, Option<M>)> {
        let (normal, lifecycle) = capacity;
        let (worker, metadata) = OwnedWorker::open(
            name,
            &[normal, lifecycle],
            open,
            available,
            close_store,
            publish,
        )
        .await?;
        Ok((Self(worker), metadata))
    }

    pub(crate) async fn reserve(
        &self,
        class: Class,
        cancel: &CancellationToken,
    ) -> Result<Permit<D, C>, Refused> {
        self.0.reserve(class.pool(), cancel).await
    }

    pub(crate) async fn close(&self) {
        let _ = self.0.close().await;
    }
}

impl<D, C> Worker<D, C> {
    pub(crate) fn sealed(&self) -> &CancellationToken {
        self.0.sealed()
    }

    pub(crate) fn is_sealed(&self) -> bool {
        self.sealed().is_cancelled()
    }

    pub(crate) fn close_blocking(&self) {
        self.0.close_blocking();
    }
}

fn close_store<D>(store: D) -> io::Result<()> {
    drop(store);
    Ok(())
}

#[cfg(test)]
mod tests;
