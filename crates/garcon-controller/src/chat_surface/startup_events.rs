use std::rc::Rc;

use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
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
pub(super) struct ChatSurfaceEvents(ListenerSet<Observe>);

impl ChatSurfaceEvents {
    pub(super) fn observe(
        &self,
        listener: impl for<'a> Fn(&ChatSurfaceEvent<'a>) -> ExecutorResult<()> + 'static,
    ) -> Subscription {
        self.0.subscribe(Rc::new(listener))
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
        for observer in self.0.snapshot() {
            observer(&event)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn releasing_an_observer_keeps_the_other_registrations_in_order() {
        let events = ChatSurfaceEvents::default();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let [first, second, third] = [1, 2, 3].map(|id| {
            let calls = calls.clone();
            events.observe(move |_| {
                calls.borrow_mut().push(id);
                Ok(())
            })
        });
        drop(second);
        events
            .publish(ChatSurfaceEvent::CatalogChanged("chat"))
            .unwrap();
        assert_eq!(*calls.borrow(), [1, 3]);
        drop((first, third));
        events
            .publish(ChatSurfaceEvent::CatalogChanged("chat"))
            .unwrap();
        assert_eq!(*calls.borrow(), [1, 3]);
    }
}
