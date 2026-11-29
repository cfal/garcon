use std::{cell::RefCell, rc::Rc};

use garcon_contract::ws_events::{ChatOperationalNoticeDetail, ChatOperationalNoticeType};
use garcon_interface::resources::ExecutorResult;

pub(super) enum ChatSurfaceEvent<'a> {
    CatalogChanged(&'a str),
    SettingsCommitted(&'a str),
    ExecutorProcessingChanged(&'a str),
    Notice(
        &'a str,
        ChatOperationalNoticeType,
        &'a str,
        ChatOperationalNoticeDetail,
    ),
}

type Observe = dyn for<'a> Fn(&ChatSurfaceEvent<'a>) -> ExecutorResult<()>;

/// Isolates effect producers from browser and search observers, which are
/// installed once their services exist and before the listener starts.
#[derive(Default)]
pub(super) struct ChatSurfaceEvents(RefCell<Vec<Rc<Observe>>>);

impl ChatSurfaceEvents {
    pub(super) fn observe(
        &self,
        listener: impl for<'a> Fn(&ChatSurfaceEvent<'a>) -> ExecutorResult<()> + 'static,
    ) {
        self.0.borrow_mut().push(Rc::new(listener));
    }

    pub(super) fn catalog_invalidator(self: &Rc<Self>) -> Rc<dyn Fn(&str)> {
        let events = Rc::downgrade(self);
        Rc::new(move |chat| {
            if let Some(events) = events.upgrade() {
                let _ = events.publish(ChatSurfaceEvent::CatalogChanged(chat));
            }
        })
    }

    pub(super) fn publish(&self, event: ChatSurfaceEvent<'_>) -> ExecutorResult<()> {
        let observers = self.0.borrow().clone();
        for observer in observers {
            observer(&event)?;
        }
        Ok(())
    }
}
