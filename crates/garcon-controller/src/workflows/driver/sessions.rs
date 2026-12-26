use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

use garcon_base::subscription::Subscription;
use garcon_contract::{chat_id::ChatId, workflows::WorkflowSettings};
use garcon_ledger::service::TranscriptLedgerService;
use tokio::sync::Notify;

use super::{WorkflowDriver, attempt::LiveAttempt};

#[derive(Default)]
pub(super) struct Queue {
    pub(super) runs: VecDeque<WaitingRun>,
    pub(super) reserved: HashMap<String, usize>,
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

    fn enqueue(&mut self, run_id: &str, step: Rc<Notify>) {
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

    fn remove(&mut self, id: &str, step: &Rc<Notify>) {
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
    _subscription: Option<Subscription>,
    step: Rc<Notify>,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.queue.borrow_mut().remove(self.run, &self.step);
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
    Child(super::ports::AdmissionGeneration),
    Resume {
        chat_id: &'a ChatId,
        allow_steer: bool,
        epoch: &'a str,
        settings: &'a WorkflowSettings,
    },
}

pub(crate) struct SessionSlots {
    pub(super) queue: Rc<RefCell<Queue>>,
    limit: usize,
    running: Box<dyn Fn() -> Vec<String>>,
    removed: Option<Subscription>,
    ledger: Option<Rc<TranscriptLedgerService>>,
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
            removed: None,
            ledger: None,
        }
    }

    pub(crate) fn observe(mut self, ledger: &Rc<TranscriptLedgerService>) -> Self {
        if self.limit == 0 {
            return self;
        }
        let queue = self.queue.clone();
        let removed = ledger.subscribe_active_run_removed(Rc::new(move || {
            queue.borrow().wake();
        }));
        self.removed = Some(removed);
        self.ledger = Some(ledger.clone());
        self
    }

    pub(super) fn active_chat_snapshot(&self) -> HashSet<String> {
        (self.running)().into_iter().collect()
    }

    fn enqueue<'a>(&'a self, run: &'a str, demand: SessionDemand<'_>) -> Waiter<'a> {
        let step = Rc::new(Notify::new());
        let subscription = match (demand, &self.ledger) {
            (
                SessionDemand::Resume {
                    chat_id,
                    allow_steer,
                    ..
                },
                Some(ledger),
            ) => {
                let target = chat_id.clone();
                let step = step.clone();
                let wake = move |id: &str| {
                    if id == target.as_str() {
                        step.notify_one();
                    }
                };
                Some(if allow_steer {
                    ledger.subscribe_active_run_started(Rc::new(wake))
                } else {
                    ledger.subscribe_run_ended_committed(Rc::new(move |turn| {
                        wake(&turn.chat_id);
                        Ok(())
                    }))
                })
            }
            _ => None,
        };
        self.queue.borrow_mut().enqueue(run, step.clone());
        Waiter {
            queue: &self.queue,
            run,
            step,
            _subscription: subscription,
        }
    }

    fn available(&self, waiter: &Waiter<'_>) -> bool {
        let queue = self.queue.borrow();
        if queue
            .front()
            .is_none_or(|head| !Rc::ptr_eq(head, &waiter.step))
        {
            return false;
        }
        let active = (self.running)();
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
    fn needs_session(&self, demand: SessionDemand<'_>) -> Option<bool> {
        match demand {
            SessionDemand::Child(generation) => {
                (self.deps.admission.generation() == generation).then_some(true)
            }
            SessionDemand::Resume {
                chat_id,
                allow_steer,
                epoch,
                settings,
            } => {
                let chat = self.deps.workspace.resume_chat(chat_id)?;
                if chat.agent_ownership_epoch != epoch
                    || super::super::launch::resume_settings(&chat) != *settings
                {
                    return None;
                }
                Some(
                    chat.agent_session_id.as_deref().is_none_or(str::is_empty)
                        && !(allow_steer
                            && (self.deps.sessions.running)()
                                .iter()
                                .any(|id| id == chat_id.as_str())),
                )
            }
        }
    }

    pub(super) async fn wait_for_session(
        &self,
        run: &str,
        rights: Option<&garcon_stores::workflows::records::WorkflowChatRights>,
        demand: SessionDemand<'_>,
        live: &LiveAttempt,
    ) -> bool {
        let slots = &self.deps.sessions;
        loop {
            tokio::select! {
                biased;
                () = live.retired.cancelled() => return false,
                () = live.cancelling.cancelled() => return false,
                ready = self.wait_unfenced(run) => if !ready || self.sealed() { return false; },
            }
            let mut waiter = None;
            loop {
                if !self.may_run(rights) {
                    self.readmit(run);
                    return false;
                }
                let Some(required) = self.needs_session(demand) else {
                    self.readmit(run);
                    return false;
                };
                if !required
                    || slots.limit == 0
                    || waiter.as_ref().is_some_and(|step| slots.available(step))
                {
                    return !self.sealed();
                }
                let waiter = waiter.get_or_insert_with(|| slots.enqueue(run, demand));
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return false,
                    () = live.retired.cancelled() => return false,
                    () = live.cancelling.cancelled() => return false,
                    () = waiter.step.notified() => {}
                    () = self.policy_changed.notified(), if rights.is_some()=>{}
                }
                if self.is_fenced(run) {
                    break;
                }
            }
        }
    }
}
