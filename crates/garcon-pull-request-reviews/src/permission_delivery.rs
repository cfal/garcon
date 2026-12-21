use std::{cell::RefCell, rc::Rc};

use garcon_base::{
    log::{Logger, create_logger},
    panic_containment::{contain_future, defer},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::contracts::LedgerPermissionLifecycle;
use garcon_stores::pull_request_reviews::database::ReviewDb;
use tokio::sync::Mutex;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod coalescer;
use coalescer::{Delta, PermissionUpdates, Update};

type Reschedule = Rc<dyn Fn(Option<i64>)>;

pub(crate) struct PermissionSettlements {
    pub(crate) db: Rc<ReviewDb>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) stop: CancellationToken,
    pub(crate) tasks: TaskTracker,
}

#[derive(Default, PartialEq, Eq)]
enum Attachment {
    #[default]
    Attached,
    Detached,
    Overflowed,
}

#[derive(Default)]
struct DeliveryState {
    updates: PermissionUpdates,
    drained: Option<CancellationToken>,
    attachment: Attachment,
    timed_out: bool,
}

impl DeliveryState {
    fn detach(&mut self) -> bool {
        if self.attachment != Attachment::Attached {
            return false;
        }
        self.attachment = Attachment::Detached;
        true
    }

    fn take_overflow(&mut self) -> bool {
        if self.attachment != Attachment::Overflowed {
            return false;
        }
        self.attachment = Attachment::Detached;
        true
    }
}

pub(crate) struct RunPermissions {
    run: String,
    chat: String,
    owner: Rc<PermissionSettlements>,
    reschedule: Reschedule,
    state: RefCell<DeliveryState>,
    serial: Mutex<()>,
}

impl RunPermissions {
    pub(crate) fn new(
        run: String,
        chat: String,
        owner: Rc<PermissionSettlements>,
        reschedule: Reschedule,
    ) -> Rc<Self> {
        Rc::new(Self {
            run,
            chat,
            owner,
            reschedule,
            state: RefCell::default(),
            serial: Mutex::new(()),
        })
    }

    pub(crate) fn observe(
        self: &Rc<Self>,
        event: &LedgerPermissionLifecycle,
        deadline: i64,
    ) -> bool {
        if !self.is_live() {
            return false;
        }
        let delta = match event {
            LedgerPermissionLifecycle::Requested {
                permission_occurrence_id,
                ..
            } => Delta::Requested {
                id: permission_occurrence_id,
                deadline,
            },
            LedgerPermissionLifecycle::Resolved {
                permission_occurrence_id,
                ..
            }
            | LedgerPermissionLifecycle::Cancelled {
                permission_occurrence_id,
                ..
            }
            | LedgerPermissionLifecycle::Expired {
                permission_occurrence_id,
                ..
            } => Delta::Ended(permission_occurrence_id),
        };
        let observed = {
            let mut state = self.state.borrow_mut();
            let observed = state.updates.observe(delta);
            if observed.overflowed {
                state.attachment = Attachment::Overflowed;
            }
            observed
        };
        if observed.overflowed {
            (self.reschedule)(None);
            create_logger("pull-request-review-runner").warn(&format!(
                "Review permission tracking exceeded the unresolved occurrence limit: run={} chat={}",
                self.run, self.chat,
            ));
        } else if !self.timed_out() {
            (self.reschedule)(None);
        }
        if let Some(head) = observed.head {
            self.start_driver(head);
        }
        observed.overflowed
    }

    pub(crate) fn is_live(&self) -> bool {
        self.state.borrow().attachment == Attachment::Attached && !self.owner.stop.is_cancelled()
    }

    pub(crate) fn detach(&self) {
        if self.state.borrow_mut().detach() {
            (self.reschedule)(None);
        }
    }

    pub(crate) fn take_overflow(&self) -> bool {
        self.state.borrow_mut().take_overflow()
    }

    pub(crate) fn mark_timed_out(&self) {
        self.state.borrow_mut().timed_out = true;
    }

    pub(crate) fn timed_out(&self) -> bool {
        self.state.borrow().timed_out
    }

    pub(crate) async fn drain(&self) {
        let drained = self.state.borrow().drained.clone();
        if let Some(drained) = drained {
            drained.cancelled().await;
        }
        drop(self.serial.lock().await);
    }

    pub(crate) async fn record_stop_retry(&self) -> ExecutorResult<()> {
        let _serial = self.serial.lock().await;
        if !self.is_live() {
            return Ok(());
        }
        let (run, chat) = (self.run.clone(), self.chat.clone());
        Ok(self
            .owner
            .db
            .reserve_run_lifecycle()
            .await?
            .write(move |store| store.record_permission_stop_retry(&run, &chat))?
            .await?)
    }

    fn start_driver(self: &Rc<Self>, head: Update) {
        let done = CancellationToken::new();
        self.state.borrow_mut().drained = Some(done.clone());
        let run = self.clone();
        let settled = defer({
            let run = run.clone();
            move || {
                {
                    let mut state = run.state.borrow_mut();
                    state.updates.discard_head();
                    state.drained = None;
                }
                done.cancel();
            }
        });
        self.owner.tasks.spawn_local(async move {
            let _settled = settled;
            if let Err(report) =
                contain_future("pull_request_reviews.permissions", run.drive(head)).await
            {
                report.log(
                    &create_logger("pull-request-review-runner"),
                    "Review permission tracking failed.",
                );
            }
        });
    }

    async fn drive(&self, mut head: Update) {
        let _serial = self.serial.lock().await;
        loop {
            let result = self.write(head).await;
            let settled = result.is_ok();
            if let Err(error) = result {
                create_logger("pull-request-review-runner").warn(&format!(
                    "Could not settle review permission state: {error}"
                ));
            }
            let next = self.state.borrow_mut().updates.settle_head();
            if let Some(next) = next {
                head = next;
                continue;
            }
            if settled
                && self.is_live()
                && !self.timed_out()
                && let Update::State {
                    earliest_deadline, ..
                } = head
            {
                (self.reschedule)(earliest_deadline);
            }
            break;
        }
    }

    async fn write(&self, head: Update) -> ExecutorResult<()> {
        let (run, chat) = (self.run.clone(), self.chat.clone());
        let permit = self.owner.db.reserve_run_lifecycle().await?;
        let now = self.owner.clock.now_ms();
        Ok(permit
            .write(move |store| match head {
                Update::State { desired, .. } => store.permission_state(&run, &chat, desired),
                Update::Overflow => store.overflow_permissions(&run, &chat, now),
            })?
            .await?)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lifecycle_tests {
    use std::cell::Cell;

    use garcon_js::clock::ManualClock;
    use tokio::task::LocalSet;

    use super::*;
    use crate::test_support::NOW;

    #[tokio::test]
    async fn detach_closes_admission_before_rescheduling_and_preserves_the_drain() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (db, _) = ReviewDb::open(root.path(), NOW, |_| {}).await.unwrap();
                let owner = Rc::new(PermissionSettlements {
                    db: Rc::new(db),
                    clock: Rc::new(ManualClock::new(NOW)),
                    stop: CancellationToken::new(),
                    tasks: TaskTracker::new(),
                });
                let target = Rc::new(RefCell::new(std::rc::Weak::<RunPermissions>::new()));
                let calls = Rc::new(Cell::new(0));
                let run = RunPermissions::new(
                    "run".into(),
                    "chat".into(),
                    owner.clone(),
                    Rc::new({
                        let target = target.clone();
                        let calls = calls.clone();
                        move |deadline| {
                            assert_eq!(deadline, None);
                            assert_eq!(calls.replace(1), 0);
                            let run = target.borrow().upgrade().unwrap();
                            assert!(!run.is_live());
                            run.mark_timed_out();
                            run.detach();
                        }
                    }),
                );
                target.replace(Rc::downgrade(&run));
                let done = CancellationToken::new();
                run.state.borrow_mut().drained = Some(done.clone());
                run.detach();
                assert_eq!(calls.get(), 1);
                assert!(run.timed_out());
                let drain = run.drain();
                tokio::pin!(drain);
                assert!(futures::poll!(&mut drain).is_pending());
                done.cancel();
                drain.await;
                owner.db.close().await;
            })
            .await;
    }
}
