use std::{cell::Cell, rc::Rc};

use garcon_contract::chat_id::{ChatId, InvalidChatIdError, chat_id_from_epoch_microseconds};
use garcon_js::Clock;

#[derive(Debug, thiserror::Error)]
pub enum AllocationError {
    #[error(transparent)]
    Invalid(#[from] InvalidChatIdError),
    #[error("Could not allocate a unique chat ID")]
    Exhausted,
}

pub struct ChatIdAllocator {
    clock: Rc<dyn Clock>,
    last: Cell<u64>,
    registry: Option<Rc<crate::store::ChatRegistry>>,
}

impl ChatIdAllocator {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        Self {
            clock,
            last: Cell::new(0),
            registry: None,
        }
    }

    pub fn for_registry(clock: Rc<dyn Clock>, registry: Rc<crate::store::ChatRegistry>) -> Self {
        Self {
            registry: Some(registry),
            ..Self::new(clock)
        }
    }

    pub fn observe_committed_run(&self, highest_run_id: u64) {
        self.last.set(self.last.get().max(highest_run_id));
    }

    pub fn allocate(
        &self,
        standalone_collision: impl Fn(&str) -> bool,
    ) -> Result<ChatId, AllocationError> {
        if let Some(registry) = &self.registry
            && let Some(highest) = &registry.snapshot().highest_id
        {
            self.last.set(
                self.last.get().max(
                    highest
                        .as_str()
                        .parse()
                        .map_err(|_| AllocationError::Exhausted)?,
                ),
            );
        }
        let observed = i128::from(self.clock.now_ms()) * 1_000;
        let observed = u64::try_from(observed.max(0)).unwrap_or(u64::MAX);
        loop {
            let next = self
                .last
                .get()
                .checked_add(1)
                .ok_or(AllocationError::Exhausted)?;
            let candidate = observed.max(next);
            let id = chat_id_from_epoch_microseconds(candidate)?;
            self.last.set(candidate);
            if let Some(registry) = &self.registry {
                if registry.id_in_use(&id) {
                    continue;
                }
                registry.record_allocation(&id);
            } else if standalone_collision(&id) {
                continue;
            }
            return Ok(id);
        }
    }
}
