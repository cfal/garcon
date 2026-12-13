use std::{cell::RefCell, future::Future, rc::Rc, time::Duration};

use garcon_stores::persistence::DetachedWrites;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct DebouncedSave(RefCell<Option<CancellationToken>>);

impl DebouncedSave {
    pub(crate) fn schedule<T: 'static, F: Future<Output = ()> + 'static>(
        owner: &Rc<T>,
        timer: fn(&T) -> &Self,
        writes: &DetachedWrites,
        delay: Duration,
        save: impl FnOnce(Rc<T>) -> F + 'static,
    ) {
        let cancel = CancellationToken::new();
        if let Some(previous) = timer(owner).0.replace(Some(cancel.clone())) {
            previous.cancel();
        }
        let owner = Rc::downgrade(owner);
        writes.spawn_local(async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {},
                () = tokio::time::sleep(delay) => {
                    let Some(owner) = owner.upgrade() else { return };
                    timer(&owner).0.take();
                    save(owner).await;
                }
            }
        });
    }

    pub(crate) fn cancel(&self) {
        if let Some(timer) = self.0.take() {
            timer.cancel();
        }
    }
}
