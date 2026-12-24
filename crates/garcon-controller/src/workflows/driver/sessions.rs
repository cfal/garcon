use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

use garcon_base::subscription::Subscription;
use garcon_contract::chat_id::ChatId;
use garcon_ledger::service::TranscriptLedgerService;
use tokio::sync::Notify;

use super::{WorkflowDriver, attempt::LiveAttempt};

#[derive(Default)]
pub(super) struct Queue {
    pub(super) runs: VecDeque<WaitingRun>,
    pub(super) reserved: HashMap<String, usize>,
    steering: HashMap<String, Vec<Rc<Notify>>>,
}

pub(super) struct WaitingRun {
    id: String,
    pub(super) steps: VecDeque<Rc<Notify>>,
}

impl Queue {
    fn front(&self) -> Option<&Rc<Notify>> {
        self.runs.front()?.steps.front()
    }

    pub(super) fn wake(&self) {
        if let Some(next) = self.front() {
            next.notify_one();
        }
    }

    fn enqueue(&mut self, run_id: &str, step: Rc<Notify>, steer: Option<&str>) {
        if let Some(chat) = steer {
            self.steering
                .entry(chat.to_owned())
                .or_default()
                .push(step.clone());
        }
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == run_id) {
            run.steps.push_back(step);
        } else {
            if self.runs.is_empty() {
                step.notify_one();
            }
            self.runs.push_back(WaitingRun {
                id: run_id.to_owned(),
                steps: VecDeque::from([step]),
            });
        }
    }

    fn remove(&mut self, id: &str, step: &Rc<Notify>, steer: Option<&str>) {
        if let Some(chat) = steer
            && let Some(waiting) = self.steering.get_mut(chat)
        {
            waiting.retain(|queued| !Rc::ptr_eq(queued, step));
            if waiting.is_empty() {
                self.steering.remove(chat);
            }
        }
        let Some(index) = self.runs.iter().position(|run| run.id == id) else {
            return;
        };
        let run = &mut self.runs[index];
        let head = index == 0 && run.steps.front().is_some_and(|next| Rc::ptr_eq(next, step));
        if let Some(position) = run.steps.iter().position(|queued| Rc::ptr_eq(queued, step)) {
            run.steps.remove(position);
        }
        if run.steps.is_empty() {
            self.runs.remove(index);
        } else if head {
            self.runs.rotate_left(1);
        }
        if head {
            self.wake();
        }
    }
}

struct Waiter<'a> {
    queue: &'a RefCell<Queue>,
    run: &'a str,
    steer: Option<&'a str>,
    step: Rc<Notify>,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.queue
            .borrow_mut()
            .remove(self.run, &self.step, self.steer);
    }
}

pub(super) struct SessionPermit {
    queue: Rc<RefCell<Queue>>,
    chat: String,
}

impl Drop for SessionPermit {
    fn drop(&mut self) {
        let mut queue = self.queue.borrow_mut();
        if let Some(count) = queue.reserved.get_mut(&self.chat) {
            *count -= 1;
            if *count == 0 {
                queue.reserved.remove(&self.chat);
            }
        }
        queue.wake();
    }
}

#[derive(Clone, Copy)]
pub(super) enum SessionDemand<'a> {
    Child,
    Resume(&'a ChatId),
    AllowSteer(&'a ChatId),
}

pub(crate) struct SessionSlots {
    pub(super) queue: Rc<RefCell<Queue>>,
    limit: usize,
    running: Box<dyn Fn() -> Vec<String>>,
    subscriptions: Option<(Subscription, Subscription)>,
}

impl Default for SessionSlots {
    fn default() -> Self {
        Self::new(0, Vec::new)
    }
}

impl SessionSlots {
    pub(crate) fn new(limit: usize, running: impl Fn() -> Vec<String> + 'static) -> Self {
        Self {
            limit,
            running: Box::new(running),
            queue: Rc::default(),
            subscriptions: None,
        }
    }

    pub(crate) fn observe(mut self, ledger: &TranscriptLedgerService) -> Self {
        if self.limit == 0 {
            return self;
        }
        let queue = self.queue.clone();
        let started = ledger.subscribe_active_run_started(Rc::new(move |chat| {
            if let Some(waiting) = queue.borrow().steering.get(chat) {
                for step in waiting {
                    step.notify_one();
                }
            }
        }));
        let queue = self.queue.clone();
        let removed = ledger.subscribe_active_run_removed(Rc::new(move || {
            queue.borrow().wake();
        }));
        self.subscriptions = Some((started, removed));
        self
    }

    pub(super) fn active_chat_snapshot(&self) -> HashSet<String> {
        (self.running)().into_iter().collect()
    }

    fn available(&self, waiter: &Waiter<'_>) -> bool {
        let active = (self.running)();
        if waiter
            .steer
            .is_some_and(|chat| active.iter().any(|id| id == chat))
        {
            return true;
        }
        let queue = self.queue.borrow();
        if queue
            .front()
            .is_none_or(|head| !Rc::ptr_eq(head, &waiter.step))
        {
            return false;
        }
        let used = queue.reserved.len()
            + active
                .iter()
                .filter(|id| !queue.reserved.contains_key(*id))
                .count();
        used < self.limit
    }

    pub(super) fn reserve(&self, chat: &str) -> Option<SessionPermit> {
        if self.limit == 0 {
            return None;
        }
        let mut queue = self.queue.borrow_mut();
        *queue.reserved.entry(chat.to_owned()).or_default() += 1;
        Some(SessionPermit {
            queue: self.queue.clone(),
            chat: chat.to_owned(),
        })
    }
}

impl WorkflowDriver {
    pub(super) async fn wait_for_session(
        &self,
        run: &str,
        demand: SessionDemand<'_>,
        live: &LiveAttempt,
    ) -> bool {
        let slots = &self.deps.sessions;
        let steer = match demand {
            SessionDemand::AllowSteer(chat) => Some(chat.as_str()),
            _ => None,
        };
        loop {
            tokio::select! {
                biased;
                () = live.retired.cancelled() => return false,
                () = live.cancelling.cancelled() => return false,
                ready = self.wait_unfenced(run) => if !ready || self.sealed() { return false; },
            }
            if slots.limit == 0
                || steer.is_some_and(|chat| (slots.running)().iter().any(|active| active == chat))
            {
                return true;
            }
            let waiter = Waiter {
                queue: &slots.queue,
                run,
                steer,
                step: Rc::new(Notify::new()),
            };
            slots
                .queue
                .borrow_mut()
                .enqueue(run, waiter.step.clone(), steer);
            loop {
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return false,
                    () = live.retired.cancelled() => return false,
                    () = live.cancelling.cancelled() => return false,
                    () = waiter.step.notified() => {}
                }
                if self.is_fenced(run) {
                    break;
                }
                if slots.available(&waiter) {
                    return !self.sealed();
                }
            }
        }
    }
}
