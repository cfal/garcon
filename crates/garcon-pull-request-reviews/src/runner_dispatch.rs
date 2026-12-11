use std::{cell::Cell, sync::Arc};

use garcon_base::errors::abort_error;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_stores::pull_request_reviews::{
    database::{NormalPayload, ReviewDb, ReviewPermit},
    errors::review_storage_unavailable,
    run_commands::ClaimedReview,
    store::PullRequestReviewStore,
};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct RunDispatch {
    gate: Arc<Mutex<()>>,
    pending: Cell<bool>,
}

impl RunDispatch {
    pub(crate) async fn enter(
        &self,
        db: &ReviewDb,
        signal: &CancellationToken,
    ) -> ExecutorResult<OwnedMutexGuard<()>> {
        tokio::select! {
            biased;
            () = db.public_shutdown().cancelled() => Err(review_storage_unavailable().into()),
            () = signal.cancelled() => Err(abort_error()),
            guard = self.gate.clone().lock_owned() => Ok(guard),
        }
    }

    pub(crate) fn request(&self) -> bool {
        !self.pending.replace(true)
    }

    pub(crate) fn take_request(&self) -> bool {
        self.pending.replace(false)
    }

    pub(crate) async fn reserve_manual(
        &self,
        db: &ReviewDb,
        signal: &CancellationToken,
        assert_authority: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<(OwnedMutexGuard<()>, ReviewPermit)> {
        let gate = self.enter(db, signal).await?;
        let slot = db.reserve_public(NormalPayload::Snapshot, signal).await?;
        if signal.is_cancelled() {
            return Err(abort_error());
        }
        assert_authority()?;
        Ok((gate, slot))
    }

    pub(crate) async fn fill(
        &self,
        db: &ReviewDb,
        _gate: &OwnedMutexGuard<()>,
        stop: &CancellationToken,
        clock: &dyn Clock,
        allocate: impl Fn() -> ExecutorResult<String>,
        mut launch: impl FnMut(ClaimedReview),
    ) -> ExecutorResult<()> {
        while !stop.is_cancelled() && !db.public_shutdown().is_cancelled() {
            let Some(candidate) = db
                .reserve_public(NormalPayload::Small, stop)
                .await?
                .read(PullRequestReviewStore::next_runnable)?
                .await?
            else {
                break;
            };
            let id = candidate.id;
            let chat = match allocate() {
                Ok(chat) => chat,
                Err(error) => {
                    self.pending.set(true);
                    return Err(error);
                }
            };
            let permit = db.reserve_public(NormalPayload::Small, stop).await?;
            let now = clock.now_ms();
            let claimed = permit
                .write(move |store| store.claim_review(&id, &chat, now))?
                .await?;
            if stop.is_cancelled() || db.public_shutdown().is_cancelled() {
                break;
            }
            if let Some(claimed) = claimed {
                launch(claimed);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
