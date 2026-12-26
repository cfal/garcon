use super::*;
use tokio_util::sync::CancellationToken;

pub struct ManagedScript {
    watch: Weak<Watch>,
    passive: bool,
    detached: Cell<Option<Subscription>>,
    ordinal: u64,
    origin_run: String,
    lifetime: CancellationToken,
    complete_on_drop: Cell<bool>,
}

impl ManagedScript {
    pub fn lifetime(&self) -> CancellationToken {
        self.lifetime.clone()
    }

    pub fn complete(&self) {
        self.release(false);
    }

    pub fn complete_when_dropped(&self) {
        self.complete_on_drop.set(true);
    }

    fn release(&self, lost: bool) {
        self.detached.take();
        let Some(watch) = self.watch.upgrade() else {
            return;
        };
        let mut state = watch.state.borrow_mut();
        if state.scripts.remove(&self.ordinal).is_none() || state.settled {
            return;
        }
        if lost {
            state
                .gap
                .get_or_insert(ManagedUnknownReason::PublicationGap);
        }
        if state.scripts.is_empty()
            && let Some(evidence) = state.terminal.take()
        {
            let evidence = state
                .gap
                .map_or(evidence, |reason| ManagedTurnEvidence::Unknown { reason });
            drop(state);
            watch.settle(evidence);
        }
    }

    pub(crate) fn launch(&self, run: &str) -> Result<(), garcon_base::keyed_lock::LockAborted> {
        self.detached.take();
        let aborted = garcon_base::keyed_lock::LockAborted;
        if self.lifetime.is_cancelled() {
            return Err(aborted);
        }
        let Some(watch) = self.watch.upgrade() else {
            return if self.passive { Ok(()) } else { Err(aborted) };
        };
        let mut state = watch.state.borrow_mut();
        if state.settled || !state.scripts.contains_key(&self.ordinal) {
            return if self.passive { Ok(()) } else { Err(aborted) };
        }
        state.scripts.remove(&self.ordinal);
        state.terminal = None;
        state.anchor_ordinal = None;
        state.run = run.into();
        Ok(())
    }

    pub(crate) fn dispatch_failed(&self, run: &str) {
        if let Some(watch) = self.watch.upgrade()
            && watch.owns(run)
        {
            watch.settle(ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::DispatchUncertain,
            });
        }
    }
}

impl Drop for ManagedScript {
    fn drop(&mut self) {
        self.release(!self.complete_on_drop.get());
    }
}

impl Watch {
    pub(super) fn owns(&self, run: &str) -> bool {
        let state = self.state.borrow();
        !state.settled && state.terminal.is_none() && state.run == run
    }

    pub(super) fn cancel_scripts(&self) {
        for script in self
            .state
            .borrow_mut()
            .scripts
            .drain()
            .filter_map(|(_, script)| script.upgrade())
        {
            script.lifetime.cancel();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if matches!(self.observation, Observation::Managed(_)) {
            self.cancel_scripts();
        } else if let Some(observer) = self.observer.upgrade() {
            let state = self.state.get_mut();
            for script in state.scripts.values().filter_map(Weak::upgrade) {
                script
                    .detached
                    .set(Some(observer.untracked_script(ManagedTurnKey {
                        chat_id: self.key.chat_id.clone(),
                        turn_id: state.run.clone(),
                    })));
            }
        }
    }
}

impl ManagedTurnObserver {
    pub fn track_script(
        self: &Rc<Self>,
        chat: &str,
        run: &str,
        ordinal: u64,
        lifetime: &mut CancellationToken,
    ) -> Option<Subscription> {
        if let Some(pending) = self.begin_script(chat, run, ordinal, lifetime) {
            *lifetime = pending.lifetime();
            return Some(Subscription::new(move || drop(pending)));
        }
        let key = ManagedTurnKey {
            chat_id: garcon_contract::chat_id::ChatId::parse_str(chat).ok()?,
            turn_id: run.into(),
        };
        Some(self.untracked_script(key))
    }

    fn untracked_script(self: &Rc<Self>, key: ManagedTurnKey) -> Subscription {
        *self
            .untracked_scripts
            .borrow_mut()
            .entry(key.clone())
            .or_default() += 1;
        let observer = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(observer) = observer.upgrade() {
                let mut pending = observer.untracked_scripts.borrow_mut();
                if let Some(count) = pending.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        pending.remove(&key);
                    }
                }
            }
        })
    }

    pub fn begin_script(
        &self,
        chat: &str,
        run: &str,
        ordinal: u64,
        lifetime: &CancellationToken,
    ) -> Option<Rc<ManagedScript>> {
        let watch = self.exact(chat, run)?;
        let script = Rc::new(ManagedScript {
            watch: Rc::downgrade(&watch),
            passive: !matches!(watch.observation, Observation::Managed(_)),
            detached: Cell::default(),
            ordinal,
            origin_run: run.into(),
            lifetime: lifetime.child_token(),
            complete_on_drop: Cell::default(),
        });
        watch
            .state
            .borrow_mut()
            .scripts
            .insert(ordinal, Rc::downgrade(&script));
        Some(script)
    }

    pub fn script(&self, chat: &str, run: &str, ordinal: u64) -> Option<Rc<ManagedScript>> {
        self.for_chat(chat).into_iter().find_map(|watch| {
            watch
                .state
                .borrow()
                .scripts
                .get(&ordinal)?
                .upgrade()
                .filter(|script| script.origin_run == run)
        })
    }

    pub fn stop_target(&self, key: &ManagedTurnKey) -> ManagedTurnKey {
        let Some(watch) = self.find_watch(&key.chat_id, |watch| watch.key == *key) else {
            return key.clone();
        };
        if watch.observation == Observation::Steering {
            return key.clone();
        }
        if !watch.state.borrow().scripts.is_empty() {
            watch.state.borrow_mut().scripts_cancelled = true;
            watch.cancel_scripts();
        }
        if watch.state.borrow().terminal.is_some() {
            watch.settle(ManagedTurnEvidence::Interrupted);
        }
        ManagedTurnKey {
            chat_id: key.chat_id.clone(),
            turn_id: watch.state.borrow().run.clone(),
        }
    }
}
