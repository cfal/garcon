use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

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

pub(crate) struct RunPermissions {
    run: String,
    chat: String,
    owner: Rc<PermissionSettlements>,
    reschedule: Reschedule,
    updates: RefCell<PermissionUpdates>,
    drained: RefCell<Option<CancellationToken>>,
    serial: Mutex<()>,
    detached: Cell<bool>,
    overflowed: Cell<bool>,
    timed_out: Cell<bool>,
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
            updates: RefCell::default(),
            drained: RefCell::default(),
            serial: Mutex::new(()),
            detached: Cell::new(false),
            overflowed: Cell::new(false),
            timed_out: Cell::new(false),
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
        let observed = self.updates.borrow_mut().observe(delta);
        if observed.overflowed {
            self.overflowed.set(true);
            self.detach();
            create_logger("pull-request-review-runner").warn(&format!(
                "Review permission tracking exceeded the unresolved occurrence limit: run={} chat={}",
                self.run, self.chat,
            ));
        } else if !self.timed_out.get() {
            (self.reschedule)(None);
        }
        if let Some(head) = observed.head {
            self.start_driver(head);
        }
        observed.overflowed
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.detached.get() && !self.owner.stop.is_cancelled()
    }

    pub(crate) fn detach(&self) {
        if !self.detached.replace(true) {
            (self.reschedule)(None);
        }
    }

    pub(crate) fn take_overflow(&self) -> bool {
        self.overflowed.replace(false)
    }

    pub(crate) fn mark_timed_out(&self) {
        self.timed_out.set(true);
    }

    pub(crate) fn timed_out(&self) -> bool {
        self.timed_out.get()
    }

    pub(crate) async fn drain(&self) {
        let drained = self.drained.borrow().clone();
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
        self.drained.replace(Some(done.clone()));
        let run = self.clone();
        let settled = defer({
            let run = run.clone();
            move || {
                run.updates.borrow_mut().discard_head();
                run.drained.take();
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
            let next = self.updates.borrow_mut().settle_head();
            if let Some(next) = next {
                head = next;
                continue;
            }
            if settled
                && self.is_live()
                && !self.timed_out.get()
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
