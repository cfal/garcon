use std::{
    cell::RefCell,
    collections::HashMap,
    error::Error,
    future::{Future, ready},
    rc::Rc,
};

use futures::future::{FutureExt, LocalBoxFuture, Shared};
#[cfg(feature = "test-support")]
use garcon_base::log::Logger;
use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use tokio::sync::oneshot;
use tokio_util::task::TaskTracker;

use crate::sqlite_operations::LedgerResult;

use super::{LedgerListenerErrorHandler, TranscriptCommitEvent};

pub type TranscriptCommitListener = dyn Fn(Rc<TranscriptCommitEvent>) -> TranscriptCommitWork;

/// The listener's synchronous prefix runs during dispatch; pending work settles separately.
pub enum TranscriptCommitWork {
    Complete(LedgerResult<()>),
    Pending(LocalBoxFuture<'static, LedgerResult<()>>),
}

pub(super) struct CommitNotifications {
    listeners: Rc<ListenerSet<TranscriptCommitListener>>,
    on_error: Rc<LedgerListenerErrorHandler>,
    pending: RefCell<HashMap<String, Rc<PendingDispatch>>>,
    tasks: TaskTracker,
}

struct PendingDispatch {
    delivered: Shared<LocalBoxFuture<'static, ()>>,
    captures: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl CommitNotifications {
    pub(super) fn new(on_error: Rc<LedgerListenerErrorHandler>) -> Self {
        Self {
            listeners: Rc::default(),
            on_error,
            pending: RefCell::default(),
            tasks: TaskTracker::new(),
        }
    }

    pub(super) fn subscribe(
        self: &Rc<Self>,
        listener: Rc<TranscriptCommitListener>,
    ) -> Subscription {
        self.listeners.subscribe_unique(listener)
    }

    pub(super) fn notify(self: &Rc<Self>, event: TranscriptCommitEvent) {
        let chat = match &event {
            TranscriptCommitEvent::Rows { chat_id, .. }
            | TranscriptCommitEvent::Session { chat_id, .. }
            | TranscriptCommitEvent::Permission { chat_id, .. }
            | TranscriptCommitEvent::RunEnded { chat_id, .. }
            | TranscriptCommitEvent::ViewReplaced { chat_id, .. } => chat_id.clone(),
        };
        let (done, delivered) = oneshot::channel();
        let dispatch = Rc::new(PendingDispatch {
            delivered: async move {
                let _ = delivered.await;
            }
            .boxed_local()
            .shared(),
            captures: RefCell::default(),
        });
        let previous = self
            .pending
            .borrow_mut()
            .insert(chat.clone(), dispatch.clone());
        #[cfg(feature = "test-support")]
        if let Ok(id) = std::env::var("GARCON_RS_TEST_CLI_ROW_OBSERVER_FAILURE")
            && contains_cli_row(&event, &id)
        {
            garcon_base::log::create_logger("ledger").info("fixture chat row registered in Q1");
        }
        let notifications = Rc::clone(self);
        self.dispatch_later(async move {
            if let Some(previous) = previous {
                previous.delivered.clone().await;
            }
            notifications.dispatch(Rc::new(event));
            let mut pending = notifications.pending.borrow_mut();
            if pending
                .get(&chat)
                .is_some_and(|tail| Rc::ptr_eq(tail, &dispatch))
            {
                pending.remove(&chat);
            }
            drop(pending);
            for capture in dispatch.captures.take() {
                capture();
            }
            let _ = done.send(());
        });
    }

    pub(super) fn capture_after_dispatch<T: Default + 'static>(
        &self,
        chat: &str,
        capture: impl FnOnce() -> T + 'static,
    ) -> LocalBoxFuture<'static, T> {
        let tail = self.pending.borrow().get(chat).cloned();
        let Some(tail) = tail else {
            return ready(capture()).boxed_local();
        };
        let (send, receive) = oneshot::channel();
        tail.captures.borrow_mut().push(Box::new(move || {
            if !send.is_closed() {
                let _ = send.send(capture());
            }
        }));
        async move { receive.await.unwrap_or_default() }.boxed_local()
    }

    pub(super) fn report_error(&self, error: Box<dyn Error>) {
        (self.on_error)(error);
    }

    pub(super) fn dispatch_later(&self, work: impl Future<Output = ()> + 'static) {
        self.tasks.spawn_local(work);
    }

    pub(super) async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub(super) fn finish_work(&self, work: TranscriptCommitWork) {
        match work {
            TranscriptCommitWork::Complete(Ok(())) => {}
            TranscriptCommitWork::Complete(Err(error)) => self.report_error(error),
            TranscriptCommitWork::Pending(work) => {
                let on_error = Rc::clone(&self.on_error);
                self.dispatch_later(async move {
                    if let Err(error) = work.await {
                        on_error(error);
                    }
                });
            }
        }
    }

    fn dispatch(&self, event: Rc<TranscriptCommitEvent>) {
        #[cfg(feature = "test-support")]
        if let Ok(fail_id) = std::env::var("GARCON_RS_TEST_CLI_ROW_OBSERVER_FAILURE")
            && contains_cli_row(&event, &fail_id)
        {
            self.finish_work(TranscriptCommitWork::Complete(Err(std::io::Error::other(
                "fixture chat row observer failed",
            )
            .into())));
        }
        for listener in self.listeners.iter_live() {
            self.finish_work(listener(Rc::clone(&event)));
        }
    }
}

#[cfg(feature = "test-support")]
fn contains_cli_row(event: &TranscriptCommitEvent, message_id: &str) -> bool {
    let TranscriptCommitEvent::Rows { rows, .. } = event else {
        return false;
    };
    rows.iter().any(|row| {
        matches!(&row.data, crate::contracts::LedgerRowData::Notice {
            detail: crate::contracts::LedgerNoticeDetail::CliRow(detail), ..
        } if detail.client_message_id == message_id)
    })
}
