use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use tokio::sync::oneshot;

struct Probe {
    requested: oneshot::Sender<()>,
    entered: Rc<Cell<bool>>,
}

thread_local! {
    static NEXT_LOCK: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

pub(in crate::git) fn probe_next_lock() -> (oneshot::Receiver<()>, Rc<Cell<bool>>) {
    let (requested, request) = oneshot::channel();
    let entered = Rc::new(Cell::new(false));
    assert!(
        NEXT_LOCK
            .replace(Some(Probe {
                requested,
                entered: entered.clone()
            }))
            .is_none()
    );
    (request, entered)
}

pub(in crate::git) fn reached_lock() -> Option<Rc<Cell<bool>>> {
    let probe = NEXT_LOCK.take()?;
    let _ = probe.requested.send(());
    Some(probe.entered)
}
