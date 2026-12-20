use super::*;
use tokio_util::sync::CancellationToken;

pub struct ManagedScript {
    watch: Weak<Watch>,
    ordinal: u64,
    origin_run: String,
    lifetime: CancellationToken,
}

impl ManagedScript {
    pub fn lifetime(&self) -> CancellationToken {
        self.lifetime.clone()
    }

    pub fn complete(&self) {
        self.release(false);
    }

    fn release(&self, lost: bool) {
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
        let aborted = garcon_base::keyed_lock::LockAborted;
        let Some(watch) = self.watch.upgrade() else {
            return Err(aborted);
        };
        let mut state = watch.state.borrow_mut();
        if state.settled
            || self.lifetime.is_cancelled()
            || !state.scripts.contains_key(&self.ordinal)
        {
            return Err(aborted);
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
        self.release(true);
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
        self.cancel_scripts();
    }
}

impl ManagedTurnObserver {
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
            ordinal,
            origin_run: run.into(),
            lifetime: lifetime.child_token(),
        });
        watch
            .state
            .borrow_mut()
            .scripts
            .insert(ordinal, Rc::downgrade(&script));
        Some(script)
    }

    pub fn script(&self, chat: &str, run: &str, ordinal: u64) -> Option<Rc<ManagedScript>> {
        self.pending(chat)?
            .state
            .borrow()
            .scripts
            .get(&ordinal)?
            .upgrade()
            .filter(|script| script.origin_run == run)
    }

    pub fn stop_target(&self, key: &ManagedTurnKey) -> ManagedTurnKey {
        let Some(watch) = self
            .pending(key.chat_id.as_str())
            .filter(|watch| watch.key == *key)
        else {
            return key.clone();
        };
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
